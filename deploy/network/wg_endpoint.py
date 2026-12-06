#!/usr/bin/env python3
"""Point the wg-easy client templates at the DDNS hostname, not a literal WAN IP.

wg-easy stores the address it bakes into every generated client config in its
SQLite state. That value was pinned to whatever the uplink address happened to
be at install time, so a regenerated client config dialled a stale address.
This tool rewrites the stored endpoint to the DDNS hostname and enables a
keepalive so client NAT mappings and dead-tunnel detection stay short.

Only ``--apply`` mutates the database. The default is a read-only report. Every
run backs up the database before writing and verifies the read-back afterwards,
because a wrong value here silently breaks every client that downloads a config.
"""

from __future__ import annotations

import argparse
import datetime
import os
import shutil
import sqlite3
import subprocess
import sys
from pathlib import Path

DB = Path("/var/lib/huou07-wg-easy/wg-easy.db")
BACKUP_DIR = Path("/var/lib/huou07-wg-easy/backups")
# No default on purpose. A missing environment used to fall back to the
# documentation placeholder, and `--apply` then wrote that placeholder into the
# live database: every client config regenerated afterwards dialled a hostname
# that does not resolve, and the read-back check still reported success because
# it only compares the database with the value it just wrote.
ENDPOINT = os.environ.get("WG_ENDPOINT_HOST") or None
KEEPALIVE = 25
UNIT = "huou07-wg-easy.service"


class EndpointError(RuntimeError):
    """A condition that must stop the run without touching the database."""


def validate_endpoint(value: str) -> str:
    """An endpoint is a DNS name clients can re-resolve, never an address."""
    value = value.strip()
    if not value or len(value) > 253:
        raise EndpointError(f"invalid endpoint {value!r}")
    labels = value.rstrip(".").split(".")
    if len(labels) < 2 or any(not label or len(label) > 63 for label in labels):
        raise EndpointError(f"endpoint {value!r} is not a usable DNS name")
    for label in labels:
        if not all(character.isalnum() or character == "-" for character in label):
            raise EndpointError(f"endpoint {value!r} is not a usable DNS name")
        if label.startswith("-") or label.endswith("-"):
            raise EndpointError(f"endpoint {value!r} is not a usable DNS name")
    if labels[-1].isdigit():
        raise EndpointError("endpoint must be a hostname; a literal IP defeats DDNS")
    return value


def validate_keepalive(value: int) -> int:
    if type(value) is not int or not 0 <= value <= 65535:
        raise EndpointError(f"invalid keepalive {value!r}")
    return value


def plan(connection: sqlite3.Connection, endpoint: str, keepalive: int) -> dict:
    """Return what would change, without changing it."""
    interface = connection.execute(
        "select id, host, port from user_configs_table"
    ).fetchall()
    if not interface:
        raise EndpointError("user_configs_table has no interface row")
    host_changes = [
        {"id": row[0], "from": row[1], "to": endpoint}
        for row in interface
        if row[1] != endpoint
    ]
    defaults = connection.execute(
        "select id, default_persistent_keepalive from user_configs_table"
    ).fetchall()
    keepalive_defaults = [
        {"id": row[0], "from": row[1], "to": keepalive}
        for row in defaults
        if row[1] != keepalive
    ]
    peers = connection.execute(
        "select id, name, persistent_keepalive from clients_table order by id"
    ).fetchall()
    peer_changes = [
        {"id": row[0], "name": row[1], "from": row[2], "to": keepalive}
        for row in peers
        if row[2] != keepalive
    ]
    return {
        "endpoint": endpoint,
        "keepalive": keepalive,
        "host_changes": host_changes,
        "keepalive_defaults": keepalive_defaults,
        "peer_changes": peer_changes,
    }


def backup(db: Path, directory: Path | None = None) -> Path:
    """Copy the database aside before any write; cheap and always recoverable."""
    if not db.is_file():
        raise EndpointError(f"wg-easy database {db} does not exist")
    directory = BACKUP_DIR if directory is None else directory
    directory.mkdir(parents=True, exist_ok=True)
    stamp = datetime.datetime.now().strftime("%Y%m%d-%H%M%S")
    target = directory / f"wg-easy-{stamp}.db"
    shutil.copy2(db, target)
    return target


def apply(connection: sqlite3.Connection, changes: dict) -> None:
    for change in changes["host_changes"]:
        connection.execute(
            "update user_configs_table set host = ? where id = ?",
            (change["to"], change["id"]),
        )
    for change in changes["keepalive_defaults"]:
        connection.execute(
            "update user_configs_table set default_persistent_keepalive = ? where id = ?",
            (change["to"], change["id"]),
        )
    for change in changes["peer_changes"]:
        connection.execute(
            "update clients_table set persistent_keepalive = ? where id = ?",
            (change["to"], change["id"]),
        )


def verify(connection: sqlite3.Connection, endpoint: str, keepalive: int) -> None:
    hosts = {row[0] for row in connection.execute("select host from user_configs_table")}
    if hosts != {endpoint}:
        raise EndpointError(f"endpoint did not read back: {sorted(hosts)}")
    peers = connection.execute(
        "select name, persistent_keepalive from clients_table"
    ).fetchall()
    stale = [name for name, value in peers if value != keepalive]
    if stale:
        raise EndpointError(f"keepalive did not read back for {stale}")


def restart(runner, unit: str = UNIT, timeout: int = 60) -> None:
    """Restart wg-easy so the rewritten database reaches the live config."""
    result = runner(["systemctl", "restart", unit])
    if result.returncode != 0:
        raise EndpointError(f"restarting {unit} failed")
    state = runner(["systemctl", "is-active", unit])
    if state.stdout.strip() != "active":
        raise EndpointError(f"{unit} is not active after restart")


def run(args) -> int:
    if not args.endpoint:
        raise EndpointError(
            "WG_ENDPOINT_HOST is not set; refusing to write a placeholder endpoint"
        )
    endpoint = validate_endpoint(args.endpoint)
    keepalive = validate_keepalive(args.keepalive)
    connection = sqlite3.connect(f"file:{args.db}?mode=rwc", uri=True)
    try:
        changes = plan(connection, endpoint, keepalive)
        pending = (
            len(changes["host_changes"])
            + len(changes["keepalive_defaults"])
            + len(changes["peer_changes"])
        )
        print(f"endpoint={endpoint} keepalive={keepalive} pending={pending}")
        for change in changes["host_changes"]:
            print(f"  endpoint {change['id']}: {change['from']} -> {change['to']}")
        for change in changes["peer_changes"]:
            print(
                f"  peer {change['name']}: keepalive {change['from']} -> {change['to']}"
            )
        if pending == 0:
            print("result=unchanged")
            return 0
        if not args.apply:
            print("would update")
            return 0

        saved = backup(Path(args.db))
        print(f"backup={saved}")
        with connection:
            apply(connection, changes)
        changes["pending"] = pending
    finally:
        connection.close()

    # Re-read from a fresh connection so a silent no-op cannot pass.
    connection = sqlite3.connect(f"file:{args.db}?mode=ro", uri=True)
    try:
        verify(connection, endpoint, keepalive)
    finally:
        connection.close()

    if args.restart:
        restart(subprocess.run)
        print("restarted=1")
    print("result=updated")
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--endpoint",
        default=ENDPOINT,
        help="DDNS name clients dial; required unless WG_ENDPOINT_HOST is set",
    )
    parser.add_argument("--keepalive", type=int, default=KEEPALIVE)
    parser.add_argument("--db", type=Path, default=DB)
    parser.add_argument(
        "--apply", action="store_true", help="write changes; without it only report"
    )
    parser.add_argument(
        "--restart",
        action="store_true",
        help="restart wg-easy after writing so the live config is regenerated",
    )
    args = parser.parse_args(argv)
    try:
        return run(args)
    except EndpointError as error:
        print(f"error: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())

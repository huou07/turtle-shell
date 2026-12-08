#!/usr/bin/env python3
"""Verify a published Turtle Shell release is internally consistent.

Releases are built on the owner's host by tools/release-local.sh; this checker is
the independent second opinion, run by the release-guard workflow and usable by
hand against a local `dist/release`:

    python3 tools/verify-release.py dist/release v0.3.21

It proves the attached set is complete, the audit passed and is bound to the
repository's Cargo.lock, the package version matches the tag, the dashboard UI is
inside the package, and SOURCE.txt names a full commit plus the local build path.
It does NOT rebuild anything and makes no claim about runtime behavior.
"""
import argparse
import hashlib
import json
import pathlib
import re
import subprocess
import sys

REQUIRED = (
    'report.json',
    'sbom.cdx.json',
    'licenses.json',
    'THIRD_PARTY_LICENSES.txt',
    'SOURCE.txt',
    'RELEASE_NOTES.md',
    'ts-install.sh',
)
UI_ASSETS = ('index.html', 'app.js', 'product.js', 'terminal.js', 'style.css', 'sw.js')


def fail(message):
    print('FAIL: ' + message, file=sys.stderr)
    return 1


def filesystem_listing(deb):
    """Names of every member in the package, read through the tar stream.

    The archive holds binary payloads, so the pipe is fed and drained as bytes;
    decoding it as text fails on the first non-UTF-8 file (the binary itself).
    """
    listing = subprocess.run(
        ['dpkg-deb', '--fsys-tarfile', str(deb)],
        check=True, capture_output=True,
    ).stdout
    names = subprocess.run(
        ['tar', '-tf', '-'], input=listing, check=True, capture_output=True,
    ).stdout
    return names.decode('utf-8', 'replace').splitlines()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('directory', type=pathlib.Path, help='directory holding the release assets')
    parser.add_argument('tag', help='release tag under verification, e.g. v0.3.21')
    parser.add_argument('--lockfile', type=pathlib.Path, default=pathlib.Path('Cargo.lock'))
    arguments = parser.parse_args()
    directory = arguments.directory

    missing = [name for name in REQUIRED if not (directory / name).is_file()]
    debs = sorted(directory.glob('turtle-shell_*_amd64.deb'))
    if not debs:
        missing.append('turtle-shell_<version>_amd64.deb')
    if not list(directory.glob('turtle-shell_*_amd64.deb.sha256')):
        missing.append('turtle-shell_<version>_amd64.deb.sha256')
    if missing:
        return fail('missing assets: ' + ', '.join(missing))
    if len(debs) != 1:
        return fail(f'expected exactly one .deb, found {len(debs)}')
    deb = debs[0]

    report = json.loads((directory / 'report.json').read_text())
    if report.get('status') != 'pass':
        return fail('published audit status is not pass')
    digest = hashlib.sha256(arguments.lockfile.read_bytes()).hexdigest()
    if report.get('lockfile_sha256') != digest:
        return fail('published audit does not match this Cargo.lock')

    version = subprocess.run(
        ['dpkg-deb', '-f', str(deb), 'Version'],
        check=True, capture_output=True, text=True,
    ).stdout.strip()
    if f'v{version}' != arguments.tag:
        return fail(f'package version {version} does not match tag {arguments.tag}')

    listing = set(filesystem_listing(deb))
    for asset in UI_ASSETS:
        entry = f'./opt/turtle-shell/releases/{version}/web/static/{asset}'
        if entry not in listing:
            return fail(f'package is missing {entry}')

    source = (directory / 'SOURCE.txt').read_text()
    commit = re.search(r'^source=([0-9a-f]{40})$', source, re.MULTILINE)
    if not commit:
        return fail('SOURCE.txt does not name a full 40-character commit')
    if not re.search(r'^built_by=release-local\.sh on \S', source, re.MULTILINE):
        return fail('SOURCE.txt does not name the local build path')

    print(f'version: {version}')
    print(f'commit:  {commit.group(1)}')
    print(f'package: {deb.name} ({deb.stat().st_size} bytes)')
    print(f'UI:      {len(UI_ASSETS)} assets present')
    print('audit:   pass and bound to this lockfile')
    print('OK')
    return 0


if __name__ == '__main__':
    sys.exit(main())

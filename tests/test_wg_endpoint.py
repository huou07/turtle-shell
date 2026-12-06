import importlib.util
import sqlite3
import unittest
from pathlib import Path

SOURCE = Path(__file__).resolve().parents[1] / 'deploy/network/wg_endpoint.py'
spec = importlib.util.spec_from_file_location('wg_endpoint', SOURCE)
wge = importlib.util.module_from_spec(spec)
spec.loader.exec_module(wge)


def database():
    """A database with the two columns this tool reads."""
    connection = sqlite3.connect(':memory:')
    connection.execute(
        'create table user_configs_table (id integer primary key, host text, port integer, default_persistent_keepalive integer)'
    )
    connection.execute(
        'insert into user_configs_table (id, host, port, default_persistent_keepalive)'
        " values (1, '113.177.116.132', 3478, 0)"
    )
    connection.execute(
        'create table clients_table (id integer primary key, name text, persistent_keepalive integer)'
    )
    connection.execute("insert into clients_table (id, name, persistent_keepalive) values (1, 'huou07 mac', 0)")
    connection.execute("insert into clients_table (id, name, persistent_keepalive) values (2, 'huou09 android', 25)")
    return connection


class EndpointValidationTests(unittest.TestCase):
    def test_a_hostname_is_accepted_and_a_literal_address_is_not(self):
        self.assertEqual(wge.validate_endpoint(' vpn.example.com '), 'vpn.example.com')
        # A literal address defeats the whole point: it cannot be re-resolved.
        with self.assertRaises(wge.EndpointError):
            wge.validate_endpoint('113.177.116.132')
        with self.assertRaises(wge.EndpointError):
            wge.validate_endpoint('2001:ee0:50f1::1')

    def test_unusable_names_are_refused(self):
        for value in ('', 'localhost', '-bad.example.com', 'bad-.example.com', 'a..b.com', 'x' * 64 + '.com'):
            with self.assertRaises(wge.EndpointError):
                wge.validate_endpoint(value)

    def test_keepalive_must_be_an_integer_in_range(self):
        self.assertEqual(wge.validate_keepalive(25), 25)
        for value in (-1, 70000, '25', None):
            with self.assertRaises(wge.EndpointError):
                wge.validate_keepalive(value)


class PlanTests(unittest.TestCase):
    def test_plan_reports_both_changes_without_writing(self):
        connection = database()
        changes = wge.plan(connection, 'vpn.example.com', 25)
        self.assertEqual(changes['host_changes'][0]['from'], '113.177.116.132')
        self.assertEqual(changes['host_changes'][0]['to'], 'vpn.example.com')
        self.assertEqual(changes['keepalive_defaults'][0]['to'], 25)
        # Only the peer with the stale keepalive is listed.
        self.assertEqual([peer['name'] for peer in changes['peer_changes']], ['huou07 mac'])
        row = connection.execute('select host, default_persistent_keepalive from user_configs_table').fetchone()
        self.assertEqual(row, ('113.177.116.132', 0))

    def test_plan_is_empty_when_the_database_already_matches(self):
        connection = database()
        connection.execute(
            "update user_configs_table set host = 'vpn.example.com', default_persistent_keepalive = 25"
        )
        connection.execute("update clients_table set persistent_keepalive = 25")
        changes = wge.plan(connection, 'vpn.example.com', 25)
        self.assertEqual(changes['host_changes'], [])
        self.assertEqual(changes['keepalive_defaults'], [])
        self.assertEqual(changes['peer_changes'], [])

    def test_an_empty_table_is_an_error_not_a_silent_noop(self):
        connection = sqlite3.connect(':memory:')
        connection.execute(
            'create table user_configs_table (id integer primary key, host text, port integer, default_persistent_keepalive integer)'
        )
        connection.execute(
            'create table clients_table (id integer primary key, name text, persistent_keepalive integer)'
        )
        with self.assertRaises(wge.EndpointError):
            wge.plan(connection, 'vpn.example.com', 25)


class MissingEndpointTests(unittest.TestCase):
    def test_an_unset_endpoint_is_refused_instead_of_writing_a_placeholder(self):
        # A missing WG_ENDPOINT_HOST used to fall back to the documentation
        # placeholder, and `--apply` then wrote it into the live database where
        # the read-back check could not tell it apart from a real record. Every
        # client config regenerated afterwards dialled a name that does not
        # resolve. Refusing is the only safe answer, and it must refuse before
        # touching the file, so the path here does not exist.
        import argparse

        args = argparse.Namespace(
            endpoint=None,
            keepalive=25,
            db=Path('/nonexistent/wg-easy.db'),
            apply=True,
            restart=False,
        )
        with self.assertRaises(wge.EndpointError):
            wge.run(args)

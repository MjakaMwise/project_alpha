#!/usr/bin/env python3
"""Back up and import a stopped Customize SQLite database into empty PostgreSQL tables."""
import argparse
import datetime
import ipaddress
import os
from pathlib import Path
import re
import sqlite3
import subprocess
import sys
from urllib.parse import urlsplit, parse_qsl, unquote

TABLES = ('meta', 'users', 'sessions', 'password_resets', 'shops', 'products', 'shoppers', 'orders', 'order_items', 'order_events')

# Errors that say what to do and never hold customer data.
PLAIN_ERRORS = re.compile(r'Destination \w+ must be empty|Row count mismatch: \w+|(?:schema|relation|column) "\w+".* does not exist|permission denied for .*')

def setting(name):
    """A setting from the environment or, like the server does, from the file .env."""
    if os.environ.get(name):
        return os.environ[name]
    try:
        lines = Path('.env').read_text().splitlines()
    except FileNotFoundError:
        return None
    values = dict(line.split('=', 1) for line in lines if '=' in line and not line.lstrip().startswith('#'))
    return values.get(name, '').strip().strip('"\'') or None

def is_local(host):
    try:
        return ipaddress.ip_address(host).is_loopback
    except ValueError:
        return host == 'localhost'

def connection(url):
    """The address as the settings psql reads from its environment, so nothing shows in the process list."""
    parts = urlsplit(url)
    if parts.scheme not in ('postgres', 'postgresql') or not parts.hostname:
        sys.exit('CUSTOMIZE_DATABASE_URL must look like postgresql://user:password@host:5432/database')
    options = dict(parse_qsl(parts.query))
    settings = {
        'PGHOST': parts.hostname,
        'PGPORT': str(parts.port or 5432),
        'PGUSER': unquote(parts.username or 'postgres'),
        'PGPASSWORD': unquote(parts.password or ''),
        'PGDATABASE': unquote(parts.path.lstrip('/')) or 'postgres',
        'PGCONNECT_TIMEOUT': '15',
    }
    if is_local(parts.hostname):
        settings['PGSSLMODE'] = options.get('sslmode', 'prefer')
    else:
        # The same rule as in the server: another machine has to prove who it is.
        settings['PGSSLMODE'] = 'verify-full'
        if not (Path.home() / '.postgresql/root.crt').exists():
            settings['PGSSLROOTCERT'] = 'system'
    if 'sslrootcert' in options:
        settings['PGSSLROOTCERT'] = options['sslrootcert']
    return settings

def literal(value):
    if value is None:
        return 'NULL'
    if isinstance(value, (int, float)):
        return str(value)
    if '\x00' in value:
        raise ValueError('PostgreSQL text cannot contain NUL bytes')
    return "'" + value.replace("'", "''") + "'"

def export_sql(db):
    if not db.execute("SELECT 1 FROM sqlite_master WHERE name = 'meta'").fetchone() or \
            not db.execute("SELECT 1 FROM meta WHERE key = 'shop_orders'").fetchone():
        raise ValueError('This file is from an earlier version. Start this version of Customize once with it, stop it, and import again.')
    emails = [r[0].lower() for r in db.execute('SELECT email FROM users')]
    if len(emails) != len(set(emails)):
        raise ValueError('Duplicate emails after normalization; resolve them before import')
    lines = ['BEGIN;', 'SET LOCAL search_path TO customize;', 'SET LOCAL standard_conforming_strings TO on;',
             "SELECT pg_advisory_xact_lock(176161, 1);",
             'LOCK TABLE ' + ', '.join(TABLES) + ' IN ACCESS EXCLUSIVE MODE;']
    for table in TABLES:
        lines.append(f"DO $$ BEGIN IF EXISTS (SELECT 1 FROM {table}) THEN RAISE EXCEPTION 'Destination {table} must be empty'; END IF; END $$;")
    counts = {}
    for table in TABLES:
        cols = [r[1] for r in db.execute(f'PRAGMA table_info({table})')]
        counts[table] = 0
        quoted = ', '.join('"' + c + '"' for c in cols)
        for row in db.execute(f'SELECT {quoted} FROM {table} ORDER BY rowid'):
            values = list(row)
            if table == 'users':
                values[cols.index('email')] = values[cols.index('email')].lower()
            lines.append(f'INSERT INTO {table} ({quoted}) VALUES ({", ".join(map(literal, values))});')
            counts[table] += 1
    for table in ('users', 'shops', 'orders', 'order_items', 'order_events'):
        lines.append(f"SELECT setval(pg_get_serial_sequence('customize.{table}', 'id'), COALESCE(MAX(id), 1), MAX(id) IS NOT NULL) FROM {table};")
    for table, count in counts.items():
        lines.append(f"DO $$ BEGIN IF (SELECT COUNT(*) FROM {table}) <> {count} THEN RAISE EXCEPTION 'Row count mismatch: {table}'; END IF; END $$;")
    lines.append('COMMIT;')
    return '\n'.join(lines), counts

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--source', type=Path, default=Path('data/customize.db'))
    args = parser.parse_args()
    url = setting('CUSTOMIZE_DATABASE_URL')
    if not url:
        sys.exit('Set CUSTOMIZE_DATABASE_URL first, in the environment or in the file .env.')
    settings = connection(url)
    if not args.source.is_file():
        sys.exit(f'There is no file {args.source}.')
    # SQLite backup API makes a consistent snapshot, including WAL contents.
    source = sqlite3.connect(args.source.resolve().as_uri() + '?mode=ro', uri=True)
    stamp = datetime.datetime.now(datetime.timezone.utc).strftime('%Y%m%dT%H%M%S%fZ')
    backup = args.source.with_name(args.source.name + '.' + stamp + '.backup')
    fd = os.open(backup, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    os.close(fd)
    snapshot = sqlite3.connect(backup)
    source.backup(snapshot)
    source.close()
    try:
        sql, counts = export_sql(snapshot)
    except ValueError as cause:
        backup.unlink()
        sys.exit(str(cause))
    finally:
        snapshot.close()
    # SQL and credentials go through stdin/environment; never print rows or connection strings.
    result = subprocess.run(['psql', '-X', '-q', '--set', 'ON_ERROR_STOP=1', '--set', 'VERBOSITY=terse'], input=sql, text=True,
                            env={**os.environ, **settings}, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    print(f'Consistent SQLite backup: {backup}')
    if result.returncode == 2:
        # psql could not connect, so there is nothing about customers in its message.
        sys.exit('Nothing was imported. ' + result.stderr.strip())
    if result.returncode:
        # Other messages may contain customer fields. Keep those out of terminal output.
        known = PLAIN_ERRORS.search(result.stderr)
        sys.exit('Nothing was imported. ' + (known.group() if known else 'The database refused the data.') +
                 '\nApply the files in supabase/migrations to an empty database and import before the first start of the server.')
    print('Verified imported row counts: ' + ', '.join(f'{k}={v}' for k, v in counts.items()))

if __name__ == '__main__':
    main()

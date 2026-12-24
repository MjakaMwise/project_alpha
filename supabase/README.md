# PostgreSQL instead of the data file

One server with its data file is the simplest way to run the shop. Use PostgreSQL when several servers share one shop, or when the records should live in Supabase.

1. **Create the tables.** Run the files in `migrations/`, in order, in the SQL editor of Supabase, or with `psql` as the owner of an empty database:

   ```sh
   for file in supabase/migrations/*.sql; do psql "$ADDRESS" -v ON_ERROR_STOP=1 -f "$file"; done
   ```

2. **Tell the server the address.** Put it into `.env`, in single quotes. Special characters in the password are written as in web addresses (`@` is `%40`).

   ```sh
   CUSTOMIZE_DATABASE_URL='postgresql://postgres:PASSWORD@HOST:5432/postgres?sslmode=verify-full&sslrootcert=/absolute/path/ca.crt'
   ```

   In Supabase, the dialog **Connect** shows the address; use the session pooler (port 5432) when your server has no IPv6. The database settings offer the certificate for `sslrootcert`; leave that part out when the database has a certificate of a public authority. Connections to another machine are always encrypted and verified.

3. **Move an existing shop** before the first start with PostgreSQL. Stop the server first, then:

   ```sh
   python3 scripts/import_sqlite.py --source data/customize.db
   ```

   This needs `psql` 16 or newer. It makes a copy of the data file, moves everything in one step and checks the number of rows. If something is wrong, nothing is imported and the tool says why. Everybody stays logged in, and order numbers go on.

   With `docker compose`, stop the web part with `docker compose stop web`, run `scripts/backup.sh`, and unpack `customize.db` from the new file in `backups/`.

4. **Start the server.** When `CUSTOMIZE_DATABASE_URL` is set, the server never falls back to the data file: without a connection it does not start. If the connection breaks later, it comes back by itself. In a container, `sslrootcert` has to be a path inside the container; add the file as a volume in `compose.yaml`.

Later versions can bring new files in `migrations/`. Run them before you start the new version; the server tells you when one is missing.

**Backup:** copy the records with `pg_dump`. Uploaded pictures stay on the server, in the data folder; `scripts/backup.sh` copies them.

The tables are in the schema `customize`, with row level security and without rights for the browser roles of Supabase. Only the server reads and writes them.

## Tests

The tests create and delete databases, so give them a PostgreSQL server that holds nothing else:

```sh
docker run -d --rm --name customize-test -e POSTGRES_PASSWORD=test -p 127.0.0.1:5433:5432 postgres:17
CUSTOMIZE_TEST_DATABASE_URL=postgres://postgres:test@127.0.0.1:5433/postgres cargo test -- --include-ignored
docker stop customize-test
```

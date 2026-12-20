# Database connections

[Documentation home](../README.md)

## Your first query

Open Connection Manager, create a profile and connect. Harbor stores profiles locally. Release builds can save server passwords in the system keyring. On macOS, debug builds save opted-in passwords in an unencrypted `development-passwords.json` file beside the profiles instead. The Connection Manager displays which storage is in use.

Open a SQL console and run `SELECT sqlite_version()` for SQLite or `SELECT version()` for PostgreSQL. For MySQL or MariaDB, try the following query:

```sql
SELECT VERSION() AS server_version,
       CURRENT_USER() AS account,
       DATABASE() AS current_database;
```

If `current_database` is `NULL`, choose a database in the console and run the query again.

## Connect to PostgreSQL

In **Connection Manager**, choose **New connection** and **PostgreSQL**.
Enter your host, port (usually `5432`), username and database. A blank database
uses the username. Verified TLS is on by default. For a private certificate
authority, enter its PEM file under **CA certificate path**. For a local Unix
socket, enter its directory on the **Advanced** tab.

The explorer shows the current schema. To browse a different schema, run
`SET search_path TO my_schema` and choose **Refresh database objects**.
Open grids stay on their original schema. Reconnect to change databases.

**Structure** shows columns, indexes, foreign keys and checks. Table
definitions preview columns and constraints. Grid edits and CSV imports
use separate connections. Commit newly created tables before editing them.

For backups and restores, install matching PostgreSQL client tools
(`pg_dump` and `psql`) on PATH. Selecting all tables backs up the entire
database across schemas. A partial selection targets the displayed schema.
The plain SQL dump excludes ownership and grants. Restore only trusted dumps
because `psql` can execute local commands.


## Open a SQLite database

In **Connection Manager**, create a profile, select **SQLite** and enter a
name. Choose **Browse…** to open an existing file, enter an absolute path
to create a file when you connect, or enter `:memory:` for a temporary
database. A temporary database disappears when you disconnect. SQLite is
bundled with Harbor and needs no server or password.

The explorer shows tables and views in `main`. You can filter, sort and
page through rows, follow foreign keys and inspect definitions. Use
**Explain** to see the query plan for a read query.
Finish any open console transaction before applying grid edits, importing
CSV or backing up the database. **Back up database…** saves a complete
SQLite file, including for an in-memory connection. **Restore SQLite
backup…** checks the source and replaces the contents of the open database.

**Read-only** opens an existing file with SQLite write access disabled.
Startup skips missing files. Deleting a profile leaves its database intact.

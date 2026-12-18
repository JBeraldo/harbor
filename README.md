# Harbor

[![CI](https://github.com/JBeraldo/harbor/actions/workflows/ci.yml/badge.svg)](https://github.com/JBeraldo/harbor/actions/workflows/ci.yml)
[![License](https://img.shields.io/badge/license-GPLv3-blue)](LICENSE)

Harbor is a native desktop client for **MySQL, MariaDB, PostgreSQL and SQLite**,
written in Rust with GPUI. Explore a schema and run SQL in one workspace.

Double-click a table or view in **Database Explorer** to open its data grid.
Filter, sort and page through rows, inspect structure and definitions, or
follow foreign keys. Right-click a table or view and choose **Open SELECT in
SQL console** to work with the query instead. Views open read-only.

On a writable connection, click **✓** in the table toolbar to apply pending
changes or **×** to discard them. The trash icon marks rows for deletion until you
apply. Press **Enter** to stage an inline edit or new row, or **Esc** to
cancel just the active edit. To inspect the SQL first, choose **⋯ → Review
changes** after staging. Existing rows need a primary key to edit, duplicate
or delete them. If another writer has changed a row, refresh the grid and
reapply the edit. SQL you run in the console executes immediately.

## Connect to PostgreSQL

In **Connection Manager**, choose **New connection** and **PostgreSQL**.
Enter your host, port (usually `5432`), username and database. A blank database
uses the username. Verified TLS is on by default. For a private certificate
authority, enter its PEM file under **CA certificate path**. For a local Unix
socket, enter its directory under **Advanced connection options**.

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

## What you can do

| Workspace | Features |
| --- | --- |
| Database explorer | Browse tables and inspect columns, indexes, and foreign keys. |
| SQL console | Write SQL offline, complete table names and alias-qualified columns, format a selection, and inspect execution plans with **Explain**. |
| SQL files and history | Save and open SQL files, and revisit query history. |
| Data grid | Filter, sort, and page through rows. Inspect JSON values and stage edits. |
| Transfer | Import CSV. Export filtered tables or run a SELECT directly to CSV, JSON or SQL. |
| Session controls | Check transaction status, begin, commit, roll back or restore a database. |
| Connection safeguards | Mark a profile as production, read-only or both. |

Use **Save SQL** or the Save shortcut to save the active console to a file;
**Open SQL file** opens it again. Query history remains available separately.

Queries saved with older versions remain in `saved-queries.json` in Harbor’s
configuration directory (`~/.config/com.example.harbor` on Linux). They are
not converted automatically; copy each entry’s `query` text into an SQL file
if you want to keep using it in Harbor.

## Recover unsaved work

The primary window’s **More actions** menu has separate options for unsaved
SQL and staged table values. Both are off by default. **Recover Staged Table
Values Locally** saves row keys and changes in the unencrypted
`workspace-gpui.json` file in Harbor’s configuration directory. It covers
regular table tabs. Related-row tabs and text still in a cell editor are
excluded. A crash before the next autosave can lose the latest change.

To recover changes, reconnect to the same profile, endpoint and account and
open the original table. Choose **Review changes** or **Discard**. Harbor
never applies a recovered draft automatically. Verify whether an earlier
commit succeeded, especially for inserts, before choosing **Apply**.
Turning off table recovery clears stored table drafts, including those from
other profiles.

## Session controls

With a SQL console active, hover the transaction icons in the top toolbar
to see the session state and actions. Use the play icon to begin, the undo
arrow to roll back and the checkmark to commit. An amber clock means a
transaction is open. An amber alert means Harbor cannot verify its state.
All consoles in a workspace share one transaction.
Refresh open grids after a commit or rollback. Grid **Apply** and CSV
imports commit independently. A console rollback cannot undo them.
Harbor blocks connection changes while it detects an active transaction.
On MySQL, missing Performance Schema privileges or disabled transaction
instrumentation may leave the state unknown. Harbor then disables Begin
to avoid implicitly committing earlier work. Harbor asks for confirmation
before disconnecting or switching connections when the state is unknown.
You can still use SQL directly.

In Connection Manager, **Production** labels the workspace and asks for
confirmation before console statements outside the read-query allowlist.
**Read-only** also requests read-only transactions from the server and
blocks grid writes, CSV imports, restore, explorer mutations and unapproved
SQL. Both settings disallow startup SQL and take effect on connection.
Use a database account with restricted grants for enforcement. Client
checks cannot establish what a stored function does.

If the connection drops, reconnect through Connection Manager. Harbor does
not replay statements. Check for changes that may have committed before the
connection failed. Cancelling an import also leaves completed batches intact.

## Export and backup

**Settings → SQL preview memory** selects an estimated 8, 32 or 64 MiB
budget per new console batch. The default is 32 MiB. Each result shows
up to 500 rows and can stop sooner if the batch runs out of preview space.
**Clear results and cached exports** releases the batch from the console.

**Export CSV** on a console result saves the cached result, including rows
beyond the preview, when available. The temporary cache is limited
to 64 MiB per batch. For larger data, choose **Console actions → Run SELECT
to…** to execute the selection or document once and stream it directly to
disk. This runs a new query and can see newer data. The query timeout still
applies. The table actions menu exports all matching rows with full values.

JSON exports preserve SQL NULL as null and other values as strings, including
exact decimals and hexadecimal binary data. Use unique column aliases.
SQL exports generate INSERT statements for the original table or, for
console queries, a table named `query_result`. They do not create the table.

Right-click a database in the explorer and choose **Back up database…**.
To restore, open a SQL console on the target database and choose the
restore action from the transaction indicator.

For MySQL and MariaDB, choose tables and views, structure and data, and
optional dump settings. Routines and events apply to the whole database
even when individual tables are selected. Install matching vendor tools, either `mysqldump` and `mysql` or
`mariadb-dump` and `mariadb`. Harbor searches PATH and common Homebrew
locations on macOS. Homebrew users can install the MySQL client with
`brew install mysql-client` or the MariaDB client with `brew install mariadb`.
By default, backups include routines, triggers and events, and use a separate
connection with a single-transaction snapshot.
Avoid concurrent DDL and writes to nontransactional tables during backup.
Restore only trusted SQL into a verified target. A dump can select other
databases or leave partial changes if it fails. Refresh the explorer and
tables afterward. To exercise the vendor round trip in integration tests,
set `HARBOR_TEST_DUMP=1` with both tool pairs installed. Use
`HARBOR_TEST_PG_TOOLS=1` for the PostgreSQL round trip.

## Run from source

Install [Rust and Cargo](https://rustup.rs/) using stable Rust 1.100 or later.
On macOS, install the Xcode Command Line Tools.

On Linux, Harbor requires a Wayland session. Install a C compiler, `pkg-config`,
and the development packages for FreeType, Fontconfig, Wayland, and xkbcommon.
Blur depends on compositor support. For example:

```sh
# Debian / Ubuntu
sudo apt install build-essential pkg-config libfreetype6-dev libfontconfig1-dev libwayland-dev libxkbcommon-dev

# Fedora
sudo dnf install gcc gcc-c++ pkgconf-pkg-config freetype-devel fontconfig-devel wayland-devel libxkbcommon-devel
```

```sh
git clone https://github.com/JBeraldo/harbor.git
cd harbor
cargo run --locked
```

For an optimized build, run `cargo build --release --locked`. The executable
is `target/release/harbor-gpui`; release builds strip symbols. The `fast`
profile uses the same optimizations without stripping symbols. Build it with
`cargo build --profile fast --locked`; its executable is
`target/fast/harbor-gpui`.

To create a macOS application bundle and DMG, run `./scripts/package-macos.sh`.
The bundle and versioned disk image are written to `target/`. The build is
unsigned and is not notarized.

On Linux, install [linuxdeploy](https://github.com/linuxdeploy/linuxdeploy) and
run `./scripts/package-linux.sh` to create a versioned AppImage in `target/`.
Set `LINUXDEPLOY` to its executable path if it is not on your `PATH`. The
AppImage is built for the current architecture and requires a Wayland session.
Build on an older supported Linux distribution for broader compatibility.

The **Build desktop packages** GitHub Actions workflow can also be run manually
to download macOS ARM64 and Linux x86-64 packages as workflow artifacts.

On Linux, install the desktop entry and its scalable icon for the current user:

```sh
install -Dm644 packaging/icons/harbor.svg ~/.local/share/icons/hicolor/scalable/apps/com.example.harbor.svg
install -Dm644 packaging/com.example.harbor.desktop ~/.local/share/applications/com.example.harbor.desktop
install -Dm755 target/release/harbor-gpui ~/.local/bin/harbor-gpui
```

Make sure `~/.local/bin` is on your desktop session's `PATH`.

## Try your first query

Open **Connection Manager**, create a profile and connect. Harbor stores
profiles locally and can save server passwords in the system keyring.

Open a SQL console and select **Run** after entering `SELECT sqlite_version()`
for SQLite or `SELECT version()` for PostgreSQL. For MySQL or MariaDB, try
the following query without a sample database.

```sql
SELECT VERSION() AS server_version,
       CURRENT_USER() AS account,
       DATABASE() AS current_database;
```

If `current_database` is `NULL`, choose a database in the console and run
the query again.

## Development

- [harbor-core](crates/harbor-core/) manages sessions, queries, table changes,
  CSV transfers, and local storage.
- [harbor-gpui](crates/harbor-gpui/) implements the native desktop interface.
- [UI development guides](docs/gpui/) cover GPUI fundamentals and how Harbor uses GPUI Kit.
- [Application architecture guidelines](docs/architecture/application.md) describe
  the responsibilities and boundaries for changes across the workspace.

GPUI schedules database work on its background executor through
[DatabaseSession](crates/harbor-core/src/session.rs). Console queries,
table reads, and table exports share the interactive connection so they
see the same transaction and session variables. The internal
[driver interface](crates/harbor-core/src/driver.rs) dispatches to
[MySQL and MariaDB](crates/harbor-core/src/driver/mysql.rs),
[PostgreSQL](crates/harbor-core/src/driver/postgres.rs) or
[SQLite](crates/harbor-core/src/driver/sqlite.rs). Network drivers isolate grid writes
and CSV imports on separate connections. SQLite uses the session connection
and starts an immediate transaction only when the console is idle.

[Catalog reads](crates/harbor-core/src/session/catalog.rs) can use one
additional connection per session. Profiles with startup SQL use the
interactive connection for these reads, as do servers that refuse another
connection. Consoles share a completion snapshot for up to 30 seconds.
Successful single SELECT, SHOW, DESCRIBE and DESC queries can reuse it.
Batches, errors and unrecognized statements invalidate it for the next request.

See [Database runtime decisions](docs/architecture/database-runtime.md)
for grid and contention benchmarks, cache limits, cancellation and recovery.
[Workspace events](crates/harbor-gpui/src/workspace/events.rs) route commands
from the native menus and child views. [Shared controls](crates/harbor-gpui/src/components.rs)
provide buttons, dialogs and confirmation prompts.

Set `HARBOR_DIAGNOSTICS=1` before launching Harbor to emit JSON events to
standard error. They include query timings, preview counts, connection and
cancellation outcomes, and interactive lock waits of at least 10 ms. These
events omit SQL text, credentials, row contents and server error messages.

Run the workspace tests without a database server. These include SQLite tests
against temporary files and private in-memory databases.

```sh
cargo test --locked --workspace
```

With Docker running, test against disposable MySQL 8.0, MariaDB 11.4 and PostgreSQL 17
containers. The script isolates application settings in a temporary home
directory and removes the containers afterward.

```sh
bash scripts/test-gpui-databases.sh
```

These tests modify data. Use disposable databases for `MYSQL_TEST_URL` and
`POSTGRES_TEST_URL`. To run just the PostgreSQL tests, set `POSTGRES_TEST_URL`
to a loopback connection URL and run
`cargo test --locked --workspace postgres -- --include-ignored`. For verified TLS with a private test
CA, also set `POSTGRES_TEST_CA` to its PEM file.

## License

Harbor is licensed under the [GNU General Public License v3.0 only](LICENSE).
Commercial use is welcome. You can sell copies, support, or custom builds.
If you distribute modified versions, you must license them under GPLv3.
If you distribute binaries, you must also make the corresponding source
available to recipients under the terms of the license.

# Harbor

[![CI](https://github.com/JBeraldo/harbor/actions/workflows/ci.yml/badge.svg)](https://github.com/JBeraldo/harbor/actions/workflows/ci.yml)
[![License](https://img.shields.io/badge/license-GPLv3-blue)](LICENSE)

Harbor is a native desktop client for **MySQL and MariaDB**, written in Rust
with GPUI. Explore a schema, run SQL, and edit rows in one workspace.

When you edit a table in the grid, Harbor stages your inserts, updates, and
deletes. Open **Review changes** to check the pending edits before applying
them, or choose **Discard** to start over. SQL you run in the console goes
directly to the server.

## What you can do

| Workspace | Features |
| --- | --- |
| Database explorer | Browse tables and inspect columns, indexes, and foreign keys. |
| SQL console | Write SQL offline, complete table names, format a selection, and inspect execution plans with **Explain**. |
| SQL files and history | Save and open SQL files, and revisit query history. |
| Data grid | Filter, sort, and page through rows. Inspect JSON values and stage edits. |
| CSV transfer | Import rows into a table or export table data and query results. |

Use **Save SQL** or the Save shortcut to save the active console to a file;
**Open SQL file** opens it again. Query history remains available separately.

Queries saved with older versions remain in `saved-queries.json` in Harbor’s
configuration directory (`~/.config/com.example.harbor` on Linux). They are
not converted automatically; copy each entry’s `query` text into an SQL file
if you want to keep using it in Harbor.

## Run from source

Install [Rust and Cargo](https://rustup.rs/) using stable Rust 1.95 or later.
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

## Try your first query

Open **Connection Manager**, create a profile for your server, and connect.
Harbor stores profiles locally and can save passwords in the system keyring.

Open a SQL console, paste the following query, and select **Run**. It works
without a sample database.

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

GPUI schedules database work on its background executor through
[DatabaseSession](crates/harbor-core/src/session.rs). Console queries,
table reads, and table exports share the interactive connection so they
see the same transaction and session variables. Grid writes and CSV imports
use isolated connections. Cancellation uses a separate control connection.

[Catalog reads](crates/harbor-core/src/session/catalog.rs) can use one
additional connection per session. Profiles with startup SQL use the
interactive connection for these reads, as do servers that refuse another
connection. Consoles share a completion snapshot for up to 30 seconds.
Running a SQL batch invalidates it for the next request.

Run the workspace tests without a database server.

```sh
cargo test --locked --workspace
```

With Docker running, test against disposable MySQL 8.0 and MariaDB 11.4
containers. The script isolates application settings in a temporary home
directory and removes the containers afterward.

```sh
bash scripts/test-gpui-databases.sh
```

These tests modify data. If you set `MYSQL_TEST_URL` manually, use a
disposable database.

## License

Harbor is licensed under the [GNU General Public License v3.0 only](LICENSE).
Commercial use is welcome. You can sell copies, support, or custom builds.
If you distribute modified versions, you must license them under GPLv3.
If you distribute binaries, you must also make the corresponding source
available to recipients under the terms of the license.

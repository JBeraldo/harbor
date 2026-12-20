# Development and testing

[Documentation home](../README.md)

## Development

- [harbor-core](../../crates/harbor-core) manages sessions, queries, table changes,
  CSV transfers, and local storage.
- [harbor-gpui](../../crates/harbor-gpui) implements the native desktop interface.
- [UI development guides](../gpui) cover GPUI fundamentals and how Harbor uses GPUI Kit.
- [Application architecture guidelines](../architecture/application.md) describe
  the responsibilities and boundaries for changes across the workspace.

GPUI schedules database work on its background executor through
[DatabaseSession](../../crates/harbor-core/src/session.rs). Console queries,
table reads, and table exports share the interactive connection so they
see the same transaction and session variables. The internal
[driver interface](../../crates/harbor-core/src/driver.rs) dispatches to
[MySQL and MariaDB](../../crates/harbor-core/src/driver/mysql.rs),
[PostgreSQL](../../crates/harbor-core/src/driver/postgres.rs) or
[SQLite](../../crates/harbor-core/src/driver/sqlite.rs). Network drivers isolate grid writes
and CSV imports on separate connections. SQLite uses the session connection
and starts an immediate transaction only when the console is idle.

[Catalog reads](../../crates/harbor-core/src/session/catalog.rs) can use one
additional connection per session. Profiles with startup SQL use the
interactive connection for these reads, as do servers that refuse another
connection. Consoles share a completion snapshot for up to 30 seconds.
Successful single SELECT, SHOW, DESCRIBE and DESC queries can reuse it.
Batches, errors and unrecognized statements invalidate it for the next request.

See [Database runtime decisions](../architecture/database-runtime.md)
for grid and contention benchmarks, cache limits, cancellation and recovery.
[Workspace events](../../crates/harbor-gpui/src/workspace/events.rs) route commands
from the native menus and child views. [Shared controls](../../crates/harbor-gpui/src/components.rs)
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

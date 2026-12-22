# Database runtime decisions

## Driver boundary

[DatabaseSession](../../crates/harbor-core/src/session.rs) coordinates the
interactive lock, query deadlines, transaction policy, cache invalidation
and recovery. It delegates database operations through
[internal driver traits](../../crates/harbor-core/src/driver.rs). Dispatch
happens at operation boundaries. Protocol row iteration stays in the adapter.

- `Driver` owns the configuration, dialect rules, connection failure
  classification and any isolated work. It supplies a stable recovery
  identity without secrets.
- `Connection` owns live state. Its interrupt callback must run independently
  of the interactive lock and tolerate repeated calls until a query finishes.
- `CatalogReader` receives a `Namespace` with separate optional database and
  schema names. Both names participate in completion cache identity. A
  driver can use the interactive connection for every catalog read.
- `Tables` handles page reads, definitions and change previews.
  `Writer` keeps CSV imports and grid writes separate from console transactions.
  Optional operations return `DatabaseError::Unsupported` by default.

Profiles without a `backend` field default to `mysql`. The
[MySQL and MariaDB adapter](../../crates/harbor-core/src/driver/mysql.rs)
chooses backup tools from the server family detected at login. The
[PostgreSQL adapter](../../crates/harbor-core/src/driver/postgres.rs) connects
to a fixed database and resolves schema names separately. The UI uses
`session.transaction_sql(command)` for dialect-specific transaction commands.

### PostgreSQL

Profiles use `backend: "postgres"`. The adapter runs a Tokio network worker
for the session and sends cancellation through the live client's cancel token.
Login and cancellation use the same TLS settings. If the transport stops
responding past the cancellation grace period, Harbor retires the connection.

The console consumes one simple-query stream per batch. This keeps the server
responsible for statement boundaries and preserves completed results if a
later statement fails. The client exposes column names and text values on
this path, so binary and JSON types have no special rendering. Catalog queries
bind schema names separately and use the interactive connection to see the
current search path and uncommitted objects.

The [table browser](../../crates/harbor-core/src/driver/postgres/tables.rs)
stores the explorer schema separately from the connected database in each
tab. Page reads, structure, definitions and diagrams use that schema even
after a search path change. Pages use a single prepared SELECT with bounded
text previews, an extra row for pagination and bound foreign key values.
The catalog supplies JSON and binary type information. For primary-key
rows, the grid records the table OID, transaction ID (`xmin`) and tuple
location (`ctid`). An isolated writer locks each source row and checks
that identity before updating, deleting or copying it. Each CSV batch
runs in its own transaction. Table and console exports stream full values
to a temporary file. PostgreSQL backups use `pg_dump` and restores use
`psql` with a temporary password file and the profile's TLS settings.
Table DDL previews reconstruct columns and constraints from the catalogs.
View definitions use `pg_get_viewdef`.

The transaction probe compares the server's transaction and statement start
times in a separate simple query. SQLSTATE `25P02` marks a transaction as
active and failed. PostgreSQL accepts COMMIT in that state but rolls back.
The session therefore blocks Commit under the interactive lock, keeps
Rollback available and refreshes the state after savepoint recovery.
Interactive reads and exports also refresh state during a transaction
because a failed read can abort it. Read-only profiles request
`default_transaction_read_only` at login and restrict console input to one
recognized read. Unknown functions and ambiguous quoting fail that check.

### SQLite

The [SQLite adapter](../../crates/harbor-core/src/driver/sqlite.rs) uses
bundled SQLite. Profiles use `backend: "sqlite"` and `sqlitePath` for an
absolute file path or `:memory:`. Dispatch skips credential lookup. File
recovery identity uses the canonical path. Each in-memory session has its
own identity. The explorer and generated table queries target `main` even
when temporary or attached databases contain identically named objects.

The console, catalog and table browser share a connection so they see
uncommitted schema and data. SQLite parses batches one statement at a time,
including triggers. The session probes autocommit after execution and uses
the connection's interrupt handle for cancellation. Read-only profiles
combine read-only open flags, SQLite's `query_only` setting and a single-read
SQL policy. Writable connections enable foreign keys by default.

The table browser uses quoted identifiers, bound values and keyset or offset pagination.
The grid binds primary keys with their original storage classes and checks
a digest of each complete row inside an immediate transaction. Grid writes
and CSV batches refuse to start while the console has an open transaction.
Table and query exports stream through the shared writer. Native SQLite
backup and restore operate on the complete main database, including
private in-memory connections. Run `cargo test --locked --workspace sqlite`
to exercise the driver and UI without a database server.

### Required behavior for every backend

| Area | Driver contract |
| --- | --- |
| Profile and identity | Report production and read-only flags, a query timeout and a stable recovery target. Distinguish different accounts or files and exclude credentials. |
| SQL policy | Classify the entire input. Reject ambiguous reads and mixed read/write batches for read-only execution and streaming. Return false from `streamable_query` if streaming is unavailable. Only claim schema preservation when certain. |
| Execution | Honor the preview byte budget and retain earlier results if a later statement fails. Report the current database even after a statement error. Use `None` when there is no selected database. |
| Transactions | Supply the dialect's begin, commit and rollback commands. Probe the live connection for transaction and autocommit state. Report unknown values as `None` so the session can guard transitions. |
| Cancellation and errors | Interrupt only the current connection. Distinguish a lost connection from a failed statement so a recoverable error leaves the console usable. |
| Metadata | Clear adapter caches on `invalidate_metadata` if present. The session invalidates both cache layers after a failed batch or a possible schema change. |

### Optional capabilities

| Capability | How to enable it | Default |
| --- | --- | --- |
| Catalog and completions | Implement `Connection::catalog` or supply a separate reader through `Driver::open_catalog` when it sees equivalent state. | Try the live connection, then report unsupported if it has no reader. |
| Table browsing and previews | Implement `Connection::tables` with a `Tables` reader. | Unsupported |
| Database switching | Implement `Connection::select_database` when switching in place is safe. | Unsupported |
| Exports | Implement `Connection::export` for tables and `Connection::stream` for eligible SQL. | Unsupported |
| Isolated writes | Supply a `Writer` via `Driver::open_writer` or implement `Connection::writer` with an idle transaction check. | Unsupported |
| Backup and restore | Use `Driver::database_file` for external tools or `Connection::database_file` for native backup APIs. | Unsupported |

### Adding another backend

Run `cargo test --locked -p harbor-core driver::` for the offline
[contract tests](../../crates/harbor-core/src/driver/tests.rs). Call
`check_query_policy` from each adapter's tests with a simple read, a schema
change and a mixed batch in its dialect. The adapters and the local test
driver share these checks. The local driver also exercises session guards,
preview budgets, cache reuse and invalidation, optional operation failures,
cancellation and connection loss. Live protocol behavior needs separate tests.

1. Extend saved profiles and the connection manager with a backend choice.
   Preserve the existing default for older files. Dispatch before resolving
   a password.
2. Carry namespace information through table requests, tab identity and
   saved drafts. For PostgreSQL, keep database selection separate from
   schema selection. Never restore a draft against a matching table name
   in a different schema or file.
3. Implement the adapter's transaction probes, interrupt handle, query
   results and error classification. Keep the current MySQL-specific value,
   pagination and SQL helpers inside their supported paths. Add driver-specific
   quoting, parameter binding and generated SQL before enabling writes.
4. Gate the connection manager, explorer actions, DDL editor, backup commands
   and exports by backend capabilities. Exercise each enabled path against
   a real disposable database, including cancellation and stale drafts.

## Share one interactive connection per session

A window may host several database sessions. Each Explorer instance owns
a distinct source identity shared by its tabs and event subscriptions.
The workspace uses that identity to route background completions, scope
activity locks and distinguish tables with identical names. Window close
checks every session. Profile IDs can repeat across live connections.

A console, a table read and a table export must see the same uncommitted rows,
current database and session variables. Harbor serializes these operations on
one connection. GPUI schedules blocking work on its background executor.
Grid writes and CSV imports on network servers use separate connections so
their commits cannot commit the console transaction. SQLite uses the locked
session connection to preserve in-memory databases and rejects nested writes.

The runtime benchmark compares two persistent connections running `SELECT 1`.
One caller takes a mutex directly. The other sends a request through a bounded
channel and waits for the worker's reply. These are local Criterion point
estimates from disposable containers, in microseconds per round trip.

| Engine | Mutex | Worker |
| --- | ---: | ---: |
| MySQL 8.0.46 | 61.3 | 66.9 |
| MariaDB 11.4.14 | 76.0 | 65.3 |

Run `cargo bench --locked -p harbor-core --bench runtime` with
`MYSQL_TEST_URL` set to a disposable database to repeat the comparison.
Without that variable the benchmark measures SQL classification only.

### Four callers sharing one connection

With the same environment variable, run
`cargo bench --locked -p harbor-core --bench contention`.
Each round warms up the connection, starts four callers together and
times 250 sequential requests per caller. Five rounds alternate the order
of the two strategies. Times include queueing, execution and reply delivery.
These are local observations from 5,000 requests per strategy per engine.

| Engine | Strategy | Median (µs) | p95 (µs) | p99 (µs) | Longest wait (ms) |
| --- | --- | ---: | ---: | ---: | ---: |
| MySQL 8 | Mutex | 65.2 | 130.9 | 220.2 | 80.7 |
| MySQL 8 | Worker | 257.9 | 355.8 | 478.4 | 2.4 |
| MariaDB 11.4 | Mutex | 67.1 | 106.6 | 173.2 | 55.1 |
| MariaDB 11.4 | Worker | 270.8 | 502.7 | 659.3 | 4.5 |

The mutex had lower latency through p99 on both engines. Its longest
waits were much higher. A caller can reacquire the lock repeatedly while
others wait. Results vary with system load and these maxima are sample
observations. Keep the mutex for now. Check interactive lock waits in
Harbor diagnostics before changing scheduling for mixed workloads such
as tab restores, long queries and cancellation.

## Limit reloadable caches

The explorer estimates catalog payloads on its background reader. Above
16 MiB per explorer it evicts the oldest collapsed or hidden catalogs
first. The current database, open visible databases and in-flight loads
remain resident, so this is a soft limit. Search temporarily suspends
eviction. Object search covers loaded catalogs. Expanding an evicted
database reloads its objects.

## Restore and page through large tables

On reconnect, the workspace restores tab order and attaches recovered edits
before a table starts its first read. Rendering a restored table requests
its data or definition once. Hidden tables keep their filters and drafts
without queueing reads on the interactive connection. A failed first read
leaves the error visible until the user retries.

Each table page has an estimated 8 MiB budget independent of the console
batch setting. The drivers charge retained cell buffers, flags, row overhead,
keys and row versions. This estimate excludes metadata, allocator overhead,
temporary protocol data and grid rendering. A single row that exceeds the
budget produces an error. Exports continue to stream the whole selection.

All drivers read up to one extra row. When a page fills, `TablePage.next_offset`
advances by the number of retained rows. A cursor uses the last retained row.
The grid records short page boundaries separately so Previous and workspace
history can restore the page even after its cursor has expired.

[SQLite and PostgreSQL](../../crates/harbor-core/src/database/keyset.rs)
can seek on non-null orders with a primary key as the final tie breaker.
SQLite requires a rowid alias or binary collation on the primary key.
PostgreSQL uses native integer, text, UUID and boolean ordering. Nullable
keys, incomplete boundary values and unsupported orders fall back to
offsets. MySQL and MariaDB use the existing indexed binary protocol path.
Stable traversal assumes the data and sort order remain unchanged.

Table navigation keeps up to 32 cursor boundaries and 1 MiB of estimated
key data per table tab. A larger single key bypasses the cache. Missing
boundaries use offset pagination. These estimates include buffer capacities
and exclude allocator and map overhead. These caches do not evict console output,
export files or staged edits. No user SQL runs to rebuild a preview.

### Large workspace measurements

Local Linux release tests on December 21, 2026 used in-memory SQLite.
Timings are medians of 11 samples. For a million integer primary keys and
100 rows per read, the cursor measurements start with a known boundary
from the previous page. A direct jump still uses an offset.

| Starting offset | Offset read | Cursor read |
| ---: | ---: | ---: |
| 0 | 0.12 ms | First page |
| 500,000 | 3.57 ms | 0.13 ms |
| 999,900 | 7.32 ms | 0.14 ms |

A SQLite view with 500 rows, 200 columns and 500 ASCII characters per cell retained 79
rows and 7,900,000 bytes of cell text on the first page. The
[workspace regression tests](../../crates/harbor-gpui/src/workspace/ui_tests/history.rs)
check all 500 IDs on a separate 80-column table, including Previous and Back.

The 20-table reconnect test reached its first usable grid in 18.9 ms
with 19 reads deferred and one draft preserved. No interactive lock wait
reached the 10 ms diagnostics threshold. The median peak resident size was
65.5 MiB for the entire test process, including the side-by-side and draft
checks. This fixture uses one row per table and excludes database login.

A separate completion workload with 1,000 tables and 40 unique fields per table produced 40
items for `SELECT field_1_` in 0.76 ms and 40,001 items for `SELECT f`
in 20.19 ms. Those timings cover candidate construction only. Large
completion menus remain a separate performance issue.

## Measure grid operations

Run `cargo bench --locked -p harbor-gpui --bench grid` without a database.
The benchmark uses the grid's production functions with 500 rows of mixed
ASCII and Unicode text. A search miss scans every cell. The clipboard case
writes headers and rows in reversed column order, including quoted fields.
Local Criterion point estimates were 109 µs for filtering and 74 µs for
copying 12 columns, and 677 µs and 522 µs respectively for 80 columns.
The measurements exclude GPUI rendering and OS clipboard calls.

## Route workspace events

The workspace event handler routes commands from menus, key bindings and
child views. Activity updates use a single snapshot of tab activity to
set controls. Status messages update the footer. Changes to staged rows
schedule a recovery write only when enabled or during a pending close.
Layout and SQL changes have their own persistence triggers.

Shared controls and warning prompts live in the GPUI components module.
Only an explicit affirmative answer confirms an action. The caller owns
any session or policy checks required after the prompt resolves.

## Stop work without replaying SQL

The explorer discards late startup results after a manual connection choice.
When the interactive transport fails, the session stops accepting commands.
A missing acknowledgement can mean that the server committed the change
before the connection failed. Reconnect explicitly and check the data.

Console queries and transfers reserve a cancellation slot before scheduling.
The MySQL adapter can interrupt a server query over a separate control
connection while its owner holds the interactive lock. The owner joins the cancellation worker before reusing
the connection. A delayed cancellation must never target the next statement.
Transfers also check the cancellation flag between local operations. Import
batches committed before cancellation remain committed.

## Bound console previews independently of export

Each SQL batch shares one estimated preview budget across up to 20 results.
The collector charges retained row buffers, string capacities and bookkeeping
against it. It keeps draining the protocol after a limit, preserving later
statement errors and the separate full CSV spool. Console grids skip row
versions and key copies used by editable table grids.

The budget excludes the driver's current row, column metadata, UI allocations,
other tabs and temporary export storage. Measure process memory separately
when testing unusually wide rows or many open tabs.

## Keep recovery separate from execution

Recovery is opt-in for SQL text and staged table values independently. The
primary workspace writes snapshots atomically. A draft awaiting its table
survives an unrelated profile or an offline close. Matching uses the profile,
account, host, port, socket, database and table. A tab ID or visible row
position alone cannot establish identity.

Choose the snapshot destination before constructing tabs. Version 1 accepts
legacy unversioned snapshots. When loading fails or the version is newer,
keep the original file untouched and use a sibling recovery file for every
write, including close and quit. Prefer an existing recovery session. If
there is none, retry decoding without the layout and apply the same version
and recovery settings as a normal load.

Recovered requests retain their original keys and row versions. Harbor
regenerates the preview and requires an explicit Apply. Version checks can
catch changes to existing rows. A recovered insert may already have committed
before a crash, so verify its absence before applying it again. Recovery
files contain unencrypted data and must be treated as sensitive.

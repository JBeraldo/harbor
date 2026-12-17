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
  `ImportConnection` keeps CSV writes separate from console transactions.
  Optional operations return `DatabaseError::Unsupported` by default.

[MySQL and MariaDB](../../crates/harbor-core/src/driver/mysql.rs) share the
only production adapter. Existing profiles still select it. The adapter
resolves credentials and chooses backup tools from the server family it
detected at login. Callers use `session.transaction_sql(command)` and
`session.database_file(db, path, restore)` so the UI does not select a
dialect or executable.

### Adding another backend

The [contract tests](../../crates/harbor-core/src/driver/tests.rs) run
without a server. They cover transaction syntax, preview budgets,
schema-aware completions, cancellation and connection loss. They do not
exercise a PostgreSQL or SQLite library.

1. Extend saved profiles and the connection manager with a backend choice.
   Preserve the existing default for older files. Dispatch before resolving
   a password. For SQLite, store the file path separately from SQL names
   and keep in-memory databases on the original connection.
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

## Keep one interactive connection per workspace

A console, a table read and a table export must see the same uncommitted rows,
current database and session variables. Harbor serializes these operations on
one connection. GPUI schedules blocking work on its background executor.
Grid writes and CSV imports use separate connections so their commits cannot
commit the console transaction.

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
16 MiB per workspace it evicts the oldest collapsed or hidden catalogs
first. The current database, open visible databases and in-flight loads
remain resident, so this is a soft limit. Search temporarily suspends
eviction. Object search covers loaded catalogs. Expanding an evicted
database reloads its objects.

Table navigation keeps up to 32 cursor boundaries and 1 MiB of estimated
key data per table tab. A larger single key bypasses the cache. Missing
boundaries use offset pagination. These estimates include buffer capacities
and exclude allocator and map overhead. Neither cache evicts console output,
export files or staged edits. No user SQL runs to rebuild a preview.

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

Recovered requests retain their original keys and row versions. Harbor
regenerates the preview and requires an explicit Apply. Version checks can
catch changes to existing rows. A recovered insert may already have committed
before a crash, so verify its absence before applying it again. Recovery
files contain unencrypted data and must be treated as sensitive.

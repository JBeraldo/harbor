# Application architecture guidelines

Harbor is a Rust workspace with a database core and a native GPUI desktop
client. Use this guide when deciding where a change belongs. The more detailed
[database runtime decisions](database-runtime.md) describe the contracts and
tradeoffs behind connection management, cancellation, caches and recovery.

## Boundaries and responsibilities

- [harbor-core](../../crates/harbor-core/src/lib.rs) owns database behavior,
  session policy, queries, table operations, transfers and local storage. Keep
  behavior that must hold regardless of the interface here, without GPUI types.
- [harbor-gpui](../../crates/harbor-gpui/src/main.rs) owns windows, interaction,
  presentation and orchestration of user actions. It calls the core rather than
  implementing database protocol or choosing dialect-specific commands itself.
- [DatabaseSession](../../crates/harbor-core/src/session.rs) coordinates the
  interactive connection and session policy. The internal
  [driver boundary](../../crates/harbor-core/src/driver.rs) isolates backend
  operations; put protocol and dialect details in the relevant adapter.

Keep public core APIs focused on operations and data the client needs. Prefer
extending an existing domain module over exposing adapter internals. When a
backend lacks an operation, represent that through the driver capability and
unsupported-operation mechanisms described in the runtime decisions.

## Generated SQL and capabilities

Use [DatabaseEngine::capabilities](../../crates/harbor-core/src/capabilities.rs)
on the connected engine to choose available controls. Session policy, permissions
and live server versions can further restrict operations. The
[explorer](../../crates/harbor-core/src/explorer.rs) takes qualified objects and
returns no statement for unsupported targets. Pass the previewed statement
through confirmation to the query job. The [schema editor](../../crates/harbor-core/src/schema.rs)
builds templates and DDL for review in a console. [Console SQL](../../crates/harbor-core/src/sql/console.rs)
handles formatting, destructive statement detection and EXPLAIN validation.

The desktop explorer separates catalog loading, tree rows, object actions and
profile management. The workspace owns the tab strip and stores one global
`tabOrder` at the root of the session file. Each source retains its own
connection identity, pending tables and documents. When a source reconnects,
pending tables return before the next surviving tab in the saved order.
Control updates collect activity by source before applying locks to views.

## Organizing a change

Place session-wide database behavior under `harbor-core/src/session`, and
backend-specific behavior under `harbor-core/src/driver`. Query, table and
transfer logic have their own core modules. In the desktop client, keep a
feature's state and presentation with its existing feature module, such as
`console`, `explorer`, `grid` or `tables`. Put cross-feature window and tab
coordination in `workspace`; route menu and child-view commands through its
[event handler](../../crates/harbor-gpui/src/workspace/events.rs). Shared UI
controls belong in [components](../../crates/harbor-gpui/src/components.rs).

Split a module when it has a distinct responsibility or becomes difficult to
navigate. Keep related state transitions and their invariants together; avoid
introducing a new layer solely to mirror the directory layout.

For example, [TableView](../../crates/harbor-gpui/src/tables/mod.rs) owns the
table state and coordinates background work. A page change updates the cursor,
history and visible results together in [paging](../../crates/harbor-gpui/src/tables/paging.rs).
[Grid events](../../crates/harbor-gpui/src/tables/grid_events.rs) translate
interactions into table actions. [The view](../../crates/harbor-gpui/src/tables/view.rs)
renders the controls. Use these boundaries when deciding where a change goes.
A long file can stay together when its parts change for the same reason.

Group large UI test suites by behavior. Keep shared setup in the parent module
so [history](../../crates/harbor-gpui/src/workspace/ui_tests/history.rs) and
[recovery](../../crates/harbor-gpui/src/workspace/ui_tests/recovery.rs) tests
can use the same workspace fixture.

## Work, state and persistence

- Schedule blocking database work on GPUI's background executor. Keep UI state
  updates in the client and database state transitions in the core.
- Preserve the shared interactive connection for console queries, table reads
  and table exports so they observe the same transaction and session state.
  Network drivers isolate grid writes and CSV imports on separate connections.
  SQLite uses the locked, idle connection for file and in-memory databases.
  Follow the runtime decisions when changing cancellation or connection ownership.
- Treat caches as reloadable data. Invalidate them when their underlying state
  may have changed, and do not treat a cache as the source of truth for edits.
- Keep recovery separate from execution: restoring a draft must not execute
  SQL or apply staged changes. Preserve the identity checks and explicit Apply
  step described in the runtime decisions.
- Keep credentials, SQL text and row values out of diagnostics. Recovery data
  can contain sensitive information and is stored unencrypted.

## Checking changes

Test invariants at the layer that owns them: core tests for session and driver
contracts, and desktop tests for interaction and workspace behavior. Run
`cargo test --locked --workspace` for the offline workspace suite. For changes
to live database behavior, use the disposable database test instructions in the
[development guide](../development/development.md). Update the runtime decisions
when changing a documented contract or tradeoff, and update this guide when
responsibilities or boundaries move.

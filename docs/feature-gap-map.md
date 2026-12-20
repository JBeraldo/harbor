# Harbor feature gap map

> Historical review from December 13, 2026. The table and priorities below describe that snapshot and are not a current roadmap. Harbor has since added transaction controls, production and read-only profiles, alias completion, streaming exports, JSON and SQL exports, and database backup and restore. See the [workspace guide](guide/workspace.md) for current behavior.

December 13, 2026 · MySQL and MariaDB desktop workflows

This review covers the current working tree, including in-progress explorer and packaging changes. It compares source behavior with published product documentation. The repository had no open GitHub issues when checked. Priorities reflect potential data loss, frequency of use and implementation scope. They have not been validated through usability studies or live database testing.

## Recommended order

Start by showing users which changes they can still undo. Then make production access safer and improve the everyday SQL editing loop. If users primarily connect through bastions, move SSH ahead of editor improvements.

| Order | Workflow | Harbor today | First useful release | Relative effort |
| --- | --- | --- | --- | --- |
| 1 | Understand and finish transactions | SQL supports manual transactions. Console tabs share a session. Grid writes and imports use separate connections. | Show shared session state, Commit and Rollback, and a warning before disconnecting with pending work. Label independent writes. | Medium |
| 2 | Browse production safely | TLS, client certificates, keyring and individual action warnings exist. No profile-wide read-only setting found. | Add a persistent environment label and read-only profile. Cover every write path, including startup SQL. | Large |
| 3 | Write joins quickly | Completion matches actual table names and columns. An alias such as u does not resolve to users. | Resolve aliases in the current statement, then add CTEs and derived tables. | Medium |
| 4 | Connect through a bastion | TCP and Unix sockets exist. SSH forwarding requires external setup. | Support an SSH agent, host verification, explicit tunnel status and cleanup on disconnect. | Large |
| 5 | Work with large results | Console previews 500 rows. Full CSV export depends on temporary storage capped at 64 MiB. Table export already handles all matching rows. | Show export availability before clicking. Offer an explicit run-to-file action for large queries. | Small for status, large for streaming |
| 6 | Move data between tools | CSV import and export include mapping and filtered table export. | Add JSON export and copy selected rows as SQL INSERT statements. Preserve NULL, precision and escaping. | Medium |
| 7 | Back up and restore schemas | Table transfer does not provide a database dump and restore workflow. | Integrate vendor tools with version checks, object selection, target confirmation and error logs. | Large |
| 8 | Change a schema visually | The working tree has diagrams, object actions and individual ALTER operations. | Let users compose column, index and foreign-key changes and inspect ordered SQL before execution. Report partial success. | Large |

Effort is relative. Small changes use existing UI state, medium changes need new logic and tests, and large changes cross connection, execution or external-tool boundaries.

## Acceptance checks for the first three

1. **Transaction visibility.** Start a transaction in one console and edit a row through SQL. A second console on that session must reflect the same state. Distinguish autocommit from an active transaction. Refresh after manual SQL, implicit commits, failures and reconnects. Show unknown state when necessary. Verify that rolling back SQL never claims to undo separately applied grid edits or import batches. Match [DBeaver’s pending transaction workflow](https://dbeaver.com/docs/dbeaver/Pending-Transactions/) at the level of one shared session.
2. **Read-only profiles.** Reopen a protected profile and verify that grid apply, import, explorer DDL, startup SQL and console batches cannot bypass the intended restrictions. Use restricted server credentials for enforcement. A client-side warning or SQL keyword check alone cannot guarantee read-only access. Keep the environment visible without relying on color. [Beekeeper Studio lists read-only mode and SSH tunnels in its Community edition](https://docs.beekeeperstudio.io/includes/feature_comparison/).
3. **Alias completion.** In `SELECT u. FROM users AS u JOIN orders o ON o.user_id = u.id`, offer only users columns after `u.`. Test quoted aliases, self-joins, nested scopes, incomplete SQL and adjacent statements. Reuse the existing metadata snapshot. Avoid a database round trip per keystroke.

## Polish worth shipping independently

- **Result export.** Explain the difference between preview rows and exportable rows next to the action. If the full file is unavailable, show why immediately. Never silently rerun a batch to export it. [Beekeeper documents separate query, filtered table and row exports](https://docs.beekeeperstudio.io/user_guide/data-export/).
- **Feature discovery.** Add a short walkthrough for following a foreign key, opening a diagram and reviewing generated DDL once the explorer work ships. Include a worked example showing what Discard can undo.
- **Saved query migration.** Offer a one-time export of legacy saved queries to SQL files. Preview filenames, handle collisions and leave the original file intact. The [workspace guide](guide/workspace.md) describes manual copying.
- **Distribution.** Publish signed and notarized macOS builds and document Linux Wayland requirements alongside downloads. Verify installation on a clean machine before advertising support.

Keep backup and restore separate from row export in the UI. [MySQL Workbench distinguishes table transfer, SQL dumps and result export](https://dev.mysql.com/doc/workbench/en/wb-admin-export-import.html). Test restore against disposable MySQL and MariaDB databases before calling a dump recoverable.

## Source trail

- [Session controls and migration](guide/workspace.md), [packaging](development/building.md) and [profile fields](../crates/harbor-core/src/profiles.rs)
- [Completion lookup](../crates/harbor-gpui/src/console/sql.rs), [query export](../crates/harbor-gpui/src/console/output.rs) and [export button](../crates/harbor-gpui/src/console/view.rs)
- [Table transfer](../crates/harbor-gpui/src/tables/transfer.rs), [grid navigation](../crates/harbor-gpui/src/grid/view.rs) and [change review](../crates/harbor-gpui/src/tables/changes/view.rs)
- [Diagram](../crates/harbor-gpui/src/explorer/diagram.rs), [object actions](../crates/harbor-gpui/src/explorer/actions.rs) and [ALTER operations](../crates/harbor-gpui/src/explorer/alter.rs)

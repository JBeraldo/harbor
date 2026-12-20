# Using the workspace

[Documentation home](../README.md)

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

## Find, filter and copy rows

Press **⌘P** on macOS or **Ctrl+P** elsewhere to open a table or view.
Type part of its name, such as `orditm` for `order_items`, or qualify it with
a database or schema, such as `shop.orditm`. Use the arrow keys and Enter.
The picker searches loaded, visible catalogs. Expand another database in
Explorer to include its objects.

Right-click a table or view cell and choose **Filter by value**. Harbor
combines each filter with the applied WHERE expression using AND. Click a
filter chip to remove it. These filters apply across pages and to table
exports. They last for the current tab session. **Search loaded rows** only
searches the current page.

Shift-click to select a range or Command/Ctrl-click to toggle individual
rows. The **Copy** menu can copy visible columns with headers or the active
column’s selected values as a comma-separated SQL list. Table grids also
offer **Copy as INSERT** with or without automatic IDs. INSERT includes
hidden columns and skips computed columns. It uses the unqualified table
name, so check the destination database and schema before running it.
Harbor declines SQL copies that include truncated values or staged rows.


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

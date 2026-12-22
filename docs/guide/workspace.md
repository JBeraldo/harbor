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

## Work with multiple connections

Open **Connection Manager** at the bottom of the sidebar and choose **Save
and connect** for each profile. Each connection appears as a root in the shared Explorer and gets its own SQL
console. The search field filters all connection roots. Tabs from all connections share the tab bar, with the
connection name below each tab title. Double-click the same table in two
roots to open separate grids. To compare them, right-click the second
tab and choose **Open beside active table** while viewing the first.

Use the pencil beside a connection root to open a console for that connection.
The **+** next to the tabs, Quick Open and transaction buttons use the active
tab’s connection. You can switch tabs and run SQL on another connection
while a query is running. Use the power button beside a root to disconnect
just that connection. Unsaved SQL stays available offline.

When the primary window reopens, Harbor tries to reconnect the last active
profile. Other consoles reopen offline. Connect their profiles through
Connection Manager to restore matching table tabs. Harbor loads a restored
table’s rows or definition when you first display it, including beside another
table. Saved row drafts stay attached while the tab is in the background.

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


## Inspect a record

Select a row and click **Record view** next to Refresh. The sidebar lists
all columns, including hidden ones, with their types and values. Drag its
inner edge to resize it. Use the arrows to step through matching rows on
the current page. The sidebar sits opposite the Explorer.

Use the pencil to edit a field, then choose **Stage edit** or **Set NULL**.
Highlighted fields have a revert button. **Apply** and **Discard** affect all
staged changes in the table. Primary keys, generated columns and binary
values remain read-only. For a truncated value, open the inspector first
to load the full value when available.

Expand a JSON field to browse its tree or switch to formatted or raw text.
Close the inspector to return to the record.

## Navigate table history

**Rows per page** sets a maximum. Wide rows can fill the 8 MiB table preview
budget sooner. **Next** continues after the last displayed row and **Previous**
returns to the prior page. The budget does not limit table exports.

Use the arrows next to the tabs, **⌘[** and **⌘]** on macOS, or **Ctrl+[**
and **Ctrl+]** elsewhere. For example, follow a foreign key from an order to
its customer, then follow the customer's address. Press Back twice to
return to the orders grid with its previous selection and scroll position.

History is separate for each connection. Back and Forward also revisit
applied filters, sort orders and pages. These steps read the database
again, so rows may have changed. Harbor looks for selected primary keys
on the restored page and uses row positions for tables without keys.
Apply or discard staged edits before navigating to a different page in
the same tab. A new navigation clears Forward. Closed tabs are skipped
and disconnecting clears the history.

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
In **Query history** (Ctrl+Alt+E), choose **Insert** to paste at the cursor
or replace selected text. **Replace** overwrites the whole editor. **New tab**
opens the query on the current console’s connection. None of these actions
runs the query.

Queries saved with older versions remain in `saved-queries.json` in Harbor’s
configuration directory (`~/.config/io.jberaldo.harbor` on Linux). They are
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
When the same table has drafts from multiple connections, reconnect each
original tab to recover its own draft. If Harbor cannot identify a unique
draft, it leaves the saved drafts unopened.
Turning off table recovery clears table drafts from the active workspace
file, including drafts from other profiles.

If Harbor cannot read `workspace-gpui.json` or it was written in a newer
format, Harbor keeps that file intact. Check the status bar for the path
used for new saves, normally `workspace-gpui.recovery.json`. Harbor reopens
that file while the original remains unreadable. If only the layout is
invalid, Harbor can recover your tabs and enabled drafts using the default
layout. Preserved files may still contain unencrypted drafts even after you
turn recovery off.


## Session controls

With a SQL console active, hover the transaction icons in the top toolbar
to see the session state and actions. Use the play icon to begin, the undo
arrow to roll back and the checkmark to commit. An amber clock means a
transaction is open. An amber alert means Harbor cannot verify its state.
All consoles on the same connection share one transaction. Each additional
connection has its own transaction, even for the same profile.
Refresh open grids after a commit or rollback. Grid **Apply** and CSV
imports commit independently. A console rollback cannot undo them.
Commit or roll back an active transaction before disconnecting.
On PostgreSQL, a red alert means the transaction failed. Harbor disables
**Commit** because PostgreSQL would roll back the changes. Choose **Rollback**
to discard the transaction. If you set a savepoint before the error, run
`ROLLBACK TO SAVEPOINT savepoint_name` to keep earlier work and continue.
On MySQL, missing Performance Schema privileges or disabled transaction
instrumentation may leave the state unknown. Harbor then disables Begin
to avoid implicitly committing earlier work. Harbor asks for confirmation
before disconnecting when the state is unknown.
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

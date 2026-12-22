# Dialogs and menus in Harbor

For implementation examples and checks for new controls, see [Building dialogs and menus](building-dialogs-and-menus.md).

## What made a new window feel stuck?

A second workspace opens Connection Manager immediately. Its modal backdrop intercepted the title bar, and the dialog itself had no drag handle. The gap between the toolkit’s 34 px title strip and Harbor’s 58 px toolbar also meant that clicking the lower part of the toolbar could dismiss a popup.

Harbor now gives each movement a distinct target. **Drag the exposed toolbar to move the workspace. Drag a dialog heading to reveal what is behind it.** Double-click the heading to center the dialog again. Each dialog opens centered and stays inside its own workspace. File pickers and native confirmation prompts keep the operating system’s behavior.

## Design review

I compared native GPUI renders from the previous desktop interface and the revised one at 1130 × 760, using light and dark themes and a local SQLite sample. I walked through opening a second window, editing a connection, using Settings from the keyboard, and working with a table and its cells. These are heuristic judgments backed by interaction tests. No participant study or task-time measurements were conducted.

| Task | Previous friction | Severity | Change |
| --- | --- | --- | --- |
| Move a second window | The modal blocked the normal drag target. | 3 · major | A visible grip and hand cursor identify each target. A press that starts on the dialog stays with it, even across the toolbar. |
| Inspect a table safely | Drop and delete actions sat between routine navigation commands. | 3 · major | Put inspection first. Separate destructive actions, name their target, use a danger color and retain confirmation. |
| Resume typing | A popup could leave focus on a menu that had already disappeared. | 3 · major | Dismiss the menu before opening its dialog. Escape returns focus to the previous control. Route close commands through the unsaved-profile check. |
| Configure a connection | Background text showed through the form. Safety options were easy to miss below the fold. | 2 · minor | Use an opaque panel, pair related fields, move occasional settings to Advanced and keep read-only and production choices on the first tab. |
| Understand a choice | Several actions had equal weight, and Settings did not explain when preferences were saved. | 2 · minor | Mark the selected option, show what saves automatically and give each form one primary action. |

**The revised interface scores 9/10 in this heuristic review.** The largest observed problems were movement, focus recovery and destructive action placement. The remaining point is for accessibility and discoverability. The custom header exposes a named heading, but GPUI Kit derives the dialog’s own accessible name from a plain-text title. To reach 10/10, verify the announced title and focus order with a screen reader, supply an explicit dialog name if needed, and confirm that first-time users can discover both drag targets without coaching.

## Patterns to reuse

- Use the shared [dialog](../../crates/harbor-gpui/src/components/dialog.rs) for Connection Manager, Settings, Open table or view, schema diagrams, Alter and backup. Keep the title, close button and primary action reachable when the body scrolls.
- Set titles at 15 px, body text at 13 px and hints at 12 px. Use the theme’s steel blue for focus and selection. Reserve the tinted backdrop for the area outside the opaque dialog.
- Use [action menus and choice menus](../../crates/harbor-gpui/src/components.rs) consistently. Show shortcuts only where they apply. Mark selected values on the right and allow long choice lists to scroll.
- Group cell commands by task. Keep ordinary copy actions at the top level. Put SQL formats and value filters in submenus. Show whether a row deletion is staged and offer undo while it is pending.
- Show the target in Alter and backup titles. Explain invalid input near the form. Keep Review SQL unavailable until there is a valid change and Choose file unavailable until the backup scope is ready.

## Verification

| Check | Evidence or next step |
| --- | --- |
| Drag across the toolbar, drag to each edge and recenter | [Dialog tests](../../crates/harbor-gpui/src/components/dialog.rs) and [workspace tests](../../crates/harbor-gpui/src/workspace/ui_tests/windows.rs) check position, bounds, reset and native move dispatch. The GPUI test backend stops at the platform call. |
| Use menus by keyboard | Workspace tests open Settings, escape back to the SQL editor, verify the target of a tab close, and return to the Explorer after editing a table name. |
| Select, filter and stage changes | [SQLite browsing](../../crates/harbor-gpui/src/tables/database_ui_tests/browsing.rs) and [editing tests](../../crates/harbor-gpui/src/tables/database_ui_tests/editing.rs) cover copy formats, filtering the clicked cell and reversing a staged deletion. |
| Check physical window movement | On macOS and Linux, open two workspaces, drag the second by the exposed toolbar, then drag its dialog back over the toolbar. Only the intended window or dialog should move. Repeat at 980 × 640 and across displays. |
| Check assistive technology | Verify the title is announced once, Tab stays inside the dialog, and Escape returns to the originating control. Check both themes at increased text size. |

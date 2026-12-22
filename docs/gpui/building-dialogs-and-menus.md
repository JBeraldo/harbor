# Building dialogs and menus

Use this guide when adding a dialog, dropdown or context menu to the GPUI desktop app. The [design review](dialogs-and-menus.md) explains the problems behind these conventions.

## Dialogs

Use `crate::components::open_dialog` for in-window dialogs. It supplies the shared surface, focus handling and draggable header. The requested width is capped to the available window. The body scrolls and the footer remains outside the scrolling body. Each opening starts centered, and double-clicking the header centers it again. The workspace toolbar moves the native window, while the dialog header moves the dialog inside that window.

For a small dialog, follow [Settings](../../crates/harbor-gpui/src/settings.rs). The essential structure is shown below. `panel` is an entity created before the call and captured by the builder.

```rust
crate::components::open_dialog(
    window,
    cx,
    "Settings",
    gpui_kit::assets::IconName::Settings,
    px(600.),
    move |dialog, _, cx| {
        dialog.child(panel.clone()).footer(
            crate::components::dialog_footer(cx).child(
                crate::components::dialog_action("settings-done", "Done")
                    .primary()
                    .on_click(|_, window, cx| window.close_dialog(cx)),
            ),
        )
    },
);
```

Import GPUI's element traits, `WindowExt` and `ButtonVariants` as needed. Keep the title specific to the task and include the target when it helps, such as “Back up inventory”. Use `dialog_footer` and `dialog_action` for consistent action sizing. Place the primary action at the end and give invalid or unavailable actions a clear explanation near the relevant fields. Use theme colors and shared controls so light and dark themes stay consistent.

For forms with unsaved changes, disable backdrop dismissal and handle cancellation through the owning state. Escape, the close button and window close commands must respect the same discard decision. See [Connection Manager](../../crates/harbor-gpui/src/explorer/manager.rs) and its [dialog setup](../../crates/harbor-gpui/src/explorer/mod.rs). Native file pickers and operating system prompts use their existing APIs.

The draggable header exposes a named heading. GPUI Kit currently derives the dialog container's accessible name from a plain-text title, while the shared header is a composed element. Check screen-reader announcements when changing this integration. See [the shared implementation](../../crates/harbor-gpui/src/components/dialog.rs).

## Dropdowns and context menus

Start an action menu with `action_menu(menu)` and a selection menu with `choice_menu(menu)`. The helpers set consistent widths and place check marks on the right. Choice menus also scroll when the list is long. Give each menu an accessibility label, and give icon-only triggers an accessible name and tooltip.

```rust
action_menu(menu)
    .accessibility_label("Workspace actions")
    .item(
        PopupMenuItem::new("Open table or view…")
            .icon(IconName::DatabaseSearch)
            .action(Box::new(QuickOpen))
            .disabled(!connected),
    )
```

This excerpt builds a menu item in the workspace, where `QuickOpen` is an existing action and `connected` represents the current connection state. Bind and dispatch any new actions in their owning workspace. Attach shortcuts only when they invoke that same action in the relevant context. See [workspace menus](../../crates/harbor-gpui/src/workspace/view.rs) for a complete example.

Group commands by task and use separators between groups. Put frequent inspection and copy actions first. Use submenus for related formats or filters when that keeps the main menu scannable. Put destructive commands in a final group, name the target and use the danger style. Preserve confirmation and staged-change behavior. The [grid context menu](../../crates/harbor-gpui/src/grid/view.rs) and [Explorer object actions](../../crates/harbor-gpui/src/explorer/actions.rs) show these patterns.

Capture the clicked object or tab when building a context menu. Recheck connection, busy and edit state when the action runs, since state can change while the menu is open. Disable unavailable actions where that helps explain the current state.

When a menu command opens a dialog or moves focus to an input, allow the menu to dismiss first. The Explorer item helper uses `window.defer`, while workspace commands use `window.on_next_frame`. These allow the popup to restore its previous focus before the new dialog records it. Test that Escape returns focus to the original control.

## Before shipping

- Check the menu or dialog in both themes, at the minimum window size and near each window edge. Verify long lists scroll and controls remain reachable.
- Check pointer and keyboard operation, including disabled items, selection indicators, submenus, Enter and Escape. Confirm focus returns to the originating control.
- Check that dragging the dialog over the toolbar still moves the dialog and that the exposed toolbar moves the window. Confirm double-click recenters the dialog.
- Check destructive actions, changed connections, busy operations and unsaved edits. Verify that closing or cancelling never bypasses the relevant guard.
- Check accessible names, focus order and screen-reader announcements. The current shared dialog container name has the limitation described above.
- Add interaction tests for behavior that can regress. Examples cover [dialog movement](../../crates/harbor-gpui/src/components/dialog.rs), [workspace focus and close handling](../../crates/harbor-gpui/src/workspace/ui_tests/windows.rs), and [grid menus](../../crates/harbor-gpui/src/tables/database_ui_tests/editing.rs). Run `cargo test --locked --workspace` for code changes. The GPUI test backend verifies dispatch to the native window-move call, so also check physical movement on supported desktops.

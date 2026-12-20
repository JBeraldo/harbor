# GPUI and GPUI Kit in Harbor

These guides cover the native desktop interface in [`crates/harbor-gpui`](../../crates/harbor-gpui/README.md).

- [GPUI fundamentals](GPUI.md) covers entities, rendering, input, and tasks.
- [Using GPUI Kit in Harbor](GPUI-KIT.md) covers startup, components, data, accessibility, and testing.
- [Dialogs and menus](dialogs-and-menus.md) explains window movement, menu organization, focus recovery and the design review.
- [Building dialogs and menus](building-dialogs-and-menus.md) provides implementation patterns and a review checklist for future controls.

## Version compatibility

Harbor builds the desktop app with Rust 1.100 or later and [GPUI Kit 1.0](https://docs.rs/gpui-kit/1.0.0/gpui_kit/). The `gpui-pre` feature now selects official GPUI 0.3.0. The [manifest](../../crates/harbor-gpui/Cargo.toml) enables SQL highlighting and adds `test-support` for tests. Check [Cargo.lock](../../Cargo.lock) for exact versions.

The `~1.0` requirement allows patch updates. Kit minor releases can change the GPUI APIs Harbor uses through re-exports. Before changing both Kit requirements, review the [release notes](https://gpui-kit.com/releases/) for API and behavior changes. Run `cargo test --locked --workspace` after updating the lockfile. On macOS and Wayland, check that menus open near window edges, focus returns to the SQL editor after closing a dialog, and Enter and Esc still commit and cancel inline grid edits.

## Sources and attribution

These guides summarize and adapt the [GPUI documentation](https://gpui.rs/docs/) and [GPUI Kit documentation](https://gpui-kit.com/docs/) for Harbor, particularly the Kit’s [Coding Guides](https://gpui-kit.com/docs/coding-guides/). GPUI Kit licenses its documentation under [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/) and its code examples and software under Apache-2.0.

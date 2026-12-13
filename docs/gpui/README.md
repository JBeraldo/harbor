# GPUI and GPUI Kit in Harbor

These guides cover the native desktop interface in [`crates/harbor-gpui`](../../crates/harbor-gpui/README.md).

- [GPUI fundamentals](GPUI.md) covers entities, rendering, input, and tasks.
- [Using GPUI Kit in Harbor](GPUI-KIT.md) covers startup, components, data, accessibility, and testing.

## Version compatibility

Harbor uses `gpui-kit = "0.13"` with the `tree-sitter-sql` and `test-support` features. Check [Cargo.lock](../../Cargo.lock) for resolved versions and the [crate manifest](../../crates/harbor-gpui/Cargo.toml) for feature flags.

GPUI Kit re-exports a versioned snapshot of GPUI (`gpui-pre`). The [standalone GPUI documentation](https://gpui.rs/docs/) may describe different APIs or installation steps. For exact signatures, check the resolved version against the [gpui-kit 0.13.0 API reference](https://docs.rs/gpui-kit/0.13.0/gpui_kit/). Review these guides when updating dependencies.

## Sources and attribution

These guides summarize and adapt the [GPUI documentation](https://gpui.rs/docs/) and [GPUI Kit documentation](https://gpui-kit.com/docs/) for Harbor, particularly the Kit’s [Coding Guides](https://gpui-kit.com/docs/coding-guides/). GPUI Kit licenses its documentation under [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/) and its code examples and software under Apache-2.0.

# Using GPUI Kit in Harbor

The `gpui-kit` crate brings together GPUI, `base`, `component`, and assets. The `base` module provides reusable behavior and infrastructure. The `component` module provides styled controls. Use the APIs the Kit re-exports to keep these layers compatible. Add `gpui-shell` only if the application needs to host JavaScript extensions.

See the [Kit architecture overview](https://gpui-kit.com/docs/) and [installation guide](https://gpui-kit.com/docs/installation/).

## Startup and window setup

Harbor registers its icon catalog with `application().with_assets(gpui_kit::assets::AllAssets)` and calls `gpui_kit::init(cx)` before creating components.

In [`main.rs`](../../crates/harbor-gpui/src/main.rs), Harbor opens the window with `cx.open_window` and uses a single `base::Root` to host overlays. On macOS, the transparent root lets the native window blur show through. If you use `gpui_kit::open_window` for additional windows, the helper creates the root for you.

See [Getting Started](https://gpui-kit.com/docs/getting-started/) and [Window](https://gpui-kit.com/docs/window/).

## Components and state ownership

- Start with the controls in `gpui_kit::component` and their documented states and events. Use `gpui_kit::base` when you need a custom appearance with reusable behavior.
- Create `Entity<InputState>`, `Entity<EditorState>`, and similar state once in the owning view. Keep them across calls to `render`. Update them through the component API and subscribe to relevant events.
- Keep domain logic and persistence in `harbor-core`. Views coordinate user interactions and display results.
- For large tables, use `DataTable` and `TableDelegate` with persistent state. Access rows by visible index and keep selection, sorting, and edits consistent when rows move or filters change. See [`grid.rs`](../../crates/harbor-gpui/src/grid.rs) for Harbor’s implementation.
- Preserve stable IDs and reuse stateful controls. Handle empty, loading, error, and disabled states.

Browse the [component catalog](https://gpui-kit.com/component/) and check each component’s API against the installed version.

## Theming, focus, and accessibility

- Use semantic theme tokens rather than repeating color values. Harbor configures colors, translucent surfaces, and light and dark mode in [`appearance.rs`](../../crates/harbor-gpui/src/appearance.rs). Check contrast and the focus, selection, hover, and disabled states.
- Prefer standard controls for common actions. Give custom controls an appropriate role, accessible name, state, and actions. Even controls with stable IDs need accessible names.
- Support keyboard navigation, visible focus, and a logical tab order. Restore focus when an overlay closes. Scope shortcuts so they do not interfere with text editing.
- When assistive technology needs access to text, consider using `Label` instead of a plain string child. Check the semantics of the enclosing component.

See [Design Guides](https://gpui-kit.com/docs/design-guides/), [Accessibility](https://gpui-kit.com/docs/accessibility/), and [Focus](https://gpui-kit.com/docs/focus/).

## Testing in Harbor

```sh
cargo run -p harbor-gpui
cargo test --locked -p harbor-gpui
```

The crate manifest enables `test-support` for tests. Test logic that runs independently of the UI in `harbor-core`. Use GPUI tests for focus, events, keyboard input, and other interactions.

With Docker running, use `scripts/test-gpui-databases.sh` to exercise the SQL console and table change review against disposable MySQL and MariaDB instances. Manually verify visual and accessibility changes on each relevant platform. See the [desktop app README](../../crates/harbor-gpui/README.md) and [testing guide](https://gpui-kit.com/docs/test/).

## Review checklist

1. Does each piece of state have a clear owner, and does it persist as long as needed?
2. Do events, focus, and IDs still work after updates and reordering?
3. Does blocking I/O run off the UI thread? Does the view discard stale responses?
4. Do the controls, theme, keyboard behavior, and accessibility semantics support the intended workflow?
5. Do tests cover the expected behavior and relevant failure cases?

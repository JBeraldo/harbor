# GPUI fundamentals and best practices

This guide adapts the [GPUI documentation](https://gpui.rs/docs/) and [GPUI Kit documentation](https://gpui-kit.com/docs/) for Harbor. Check [version compatibility](README.md#version-compatibility) before using an API.

## State, entities, and rendering

- `Entity<T>` is a handle to state managed by the application. Create an entity with `cx.new` and use contexts to read or update it. An entity can serve as a view when its type implements `Render`.
- A view retains its state between renders. Each call to `render` rebuilds the element tree, so keep persistent text, selections, tasks, and subscriptions outside temporary elements.
- Use `RenderOnce` for reusable components defined by their parameters. Use an entity for components that own long-lived state, tasks, or subscriptions. Implement a custom `Element` only when existing elements cannot handle the layout or painting you need.
- When a state change affects the UI, call `cx.notify()` as needed to invalidate the view. Use `cx.emit` and typed events to report changes without coupling the sender to its listeners.
- Give interactive and stateful elements stable IDs that are unique within their scope. If a collection can change order, use each item’s own ID instead of its position.

See [Entity](https://gpui-kit.com/docs/entity/), [Render](https://gpui-kit.com/docs/render/), [RenderOnce](https://gpui-kit.com/docs/render-once/), and [ElementId](https://gpui-kit.com/docs/element_id/).

## Contexts and events

- `App` provides access to application state and services. `Context<T>` adds operations for the current entity. Use `Window` for window-specific state and the application context for shared state.
- Pass the narrowest context the operation needs and keep updates short. Avoid holding borrowed references to contexts, windows, or entities across an `await`.
- Use `cx.listener` when a callback needs to update its own view. Subscribe to other entities to observe changes. Keep the subscription handle for as long as you need updates. Use `detach` only when you intend the subscription to outlive the handle.
- Represent user commands with actions and key bindings. Route them through the appropriate focus target. Test keyboard and pointer input, especially in dialogs, editors, and composite controls.

See [Context](https://gpui-kit.com/docs/context/), [Event](https://gpui-kit.com/docs/event/), [Focus](https://gpui-kit.com/docs/focus/), and [Action](https://gpui-kit.com/docs/action/).

## Tasks and background work

- Dropping the handle to a pending `Task` cancels it. Decide who can cancel the task and when, then store the handle, await the task, or explicitly call `detach`.
- Use `cx.spawn` to coordinate asynchronous work on the UI thread. Move blocking database calls, disk I/O, and CPU-intensive work to `cx.background_spawn` or another suitable executor. Return owned data and update the entity on the UI thread.
- The entity or window may be gone when a task finishes. Handle failed updates where appropriate. Before applying a result, check the connection, operation, or generation ID so stale responses cannot overwrite newer state.
- Report failures for user-visible operations and keep loading and cancellation states consistent. Decide how to handle errors before detaching a task.

The SQL completion loader in [`console/mod.rs`](../../crates/harbor-gpui/src/console/mod.rs) shows how to fetch data in the background and check the connection before applying results. See [Task](https://gpui-kit.com/docs/task/) and the [Coding Guides](https://gpui-kit.com/docs/coding-guides/) for details on task lifetimes.

## Performance

Keep `render` focused on composing the UI. Avoid database queries, blocking I/O, and expensive processing on every frame. Virtualize large collections and limit work and allocations per visible item.

Measure bottlenecks before adding a cache and define when to invalidate it. See the [view caching guide](https://gpui-kit.com/docs/view-cache/) and the Kit’s guides to lists and tables.

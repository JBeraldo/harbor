use gpui_kit::{AppContext, Context, Window};

/// Run blocking work off the UI thread. A closed window or dropped view has no recipient.
pub fn run<V: 'static, T: Send + 'static>(
    window: &mut Window,
    cx: &mut Context<V>,
    work: impl FnOnce() -> T + Send + 'static,
    finish: impl FnOnce(&mut V, T, &mut Window, &mut Context<V>) + 'static,
) {
    let task = cx.background_spawn(async move { work() });
    cx.spawn_in(window, async move |view, cx| {
        let result = task.await;
        let _ = view.update_in(cx, |view, window, cx| finish(view, result, window, cx));
    })
    .detach();
}

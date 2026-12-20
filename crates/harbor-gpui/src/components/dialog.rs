//! Keep GPUI Kit's modal host, focus trap, dismissal callbacks and scrollable body.
//! Only the header moves the surface. The workspace title bar moves the OS window.
use gpui_kit::{
    App, CursorStyle, Div, MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, Point, SharedString,
    TestSupportExt, Window,
    assets::IconName,
    canvas,
    component::{
        ActiveTheme, Icon, Sizable, WindowExt,
        button::Button,
        dialog::{Dialog, DialogEntrance},
        h_flex,
        tooltip::Tooltip,
        window_paddings,
    },
    div, point,
    prelude::*,
    px,
};
use std::{cell::Cell, rc::Rc};

#[derive(Default)]
struct Position {
    // Horizontal offset from the center and distance from the top of the client area.
    requested: Cell<Option<Point<Pixels>>>,
    rendered: Cell<Point<Pixels>>,
    grab: Cell<Option<Point<Pixels>>>,
}

pub fn open_dialog(
    window: &mut Window,
    cx: &mut App,
    title: impl Into<SharedString>,
    icon: IconName,
    width: Pixels,
    build: impl Fn(Dialog, &mut Window, &mut App) -> Dialog + 'static,
) {
    let position = Rc::new(Position::default());
    let title = title.into();
    window.open_dialog(cx, move |dialog, window, cx| {
        let theme = cx.theme();
        let padding = window_paddings(window);
        let available = window.viewport_size().width - padding.left - padding.right;
        let margin = theme.spacing_tokens().lg.max(px(16.));
        let limit = ((available - width) / 2. - margin).max(px(0.));
        let dialog = dialog
            .width(width)
            .entrance(DialogEntrance::Fade)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .text_size(px(13.))
            .border_color(
                theme
                    .foreground
                    .opacity(if theme.is_dark() { 0.17 } else { 0.12 }),
            )
            .rounded(px(15.))
            .px(px(18.))
            .pt_0()
            .pb(px(16.))
            .gap(px(14.))
            .title(header(title.clone(), icon, position.clone(), cx));
        // Let Kit resolve the vertical edge against the measured content height,
        // including when a form changes height or the window is resized.
        let dialog = match position.requested.get() {
            None => dialog.centered(),
            Some(p) => dialog
                .left(p.x.clamp(-limit, limit))
                .margin_top(p.y.max(margin)),
        };
        build(dialog, window, cx)
    });
}

fn header(
    title: SharedString,
    icon: IconName,
    position: Rc<Position>,
    cx: &App,
) -> impl IntoElement + use<> {
    let dragging = position.grab.get().is_some();
    let measure = position.clone();
    let track = position.clone();
    h_flex()
        .id("dialog-handle")
        .test_support()
        .role(gpui::Role::Heading)
        .aria_label(title.clone())
        .w_full()
        .h(px(46.))
        .pr(px(26.))
        .gap_2()
        .border_b_1()
        .border_color(cx.theme().border.opacity(0.72))
        .cursor(if dragging {
            CursorStyle::ClosedHand
        } else {
            CursorStyle::OpenHand
        })
        .child(
            Icon::new(icon)
                .with_size(px(18.))
                .text_color(cx.theme().link),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(15.))
                .child(title),
        )
        .child(
            Icon::new(IconName::GripHorizontal)
                .with_size(px(16.))
                .text_color(cx.theme().muted_foreground),
        )
        .tooltip(|window, cx| {
            Tooltip::new("Drag to move · Double-click to center").build(window, cx)
        })
        .on_mouse_down(MouseButton::Left, move |event, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
            if event.click_count == 2 {
                position.grab.set(None);
                position.requested.set(None);
            } else {
                position
                    .grab
                    .set(Some(event.position - position.rendered.get()));
            }
            window.refresh();
        })
        .child(
            canvas(
                move |bounds, window, _| {
                    let padding = window_paddings(window);
                    let center = (window.viewport_size().width + padding.left - padding.right) / 2.;
                    measure.rendered.set(point(
                        bounds.center().x - center,
                        bounds.top() - padding.top - px(1.),
                    ));
                },
                move |_, _, window, _| {
                    // A fast pointer can leave the header between two frames.
                    let movement = track.clone();
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                        if phase.capture()
                            && let Some(grab) = movement.grab.get()
                        {
                            if event.pressed_button == Some(MouseButton::Left) {
                                movement.requested.set(Some(event.position - grab));
                                cx.stop_propagation();
                            } else {
                                movement.grab.set(None);
                            }
                            window.refresh();
                        }
                    });
                    window.on_mouse_event(move |event: &MouseUpEvent, phase, window, _| {
                        if phase.capture()
                            && event.button == MouseButton::Left
                            && track.grab.take().is_some()
                        {
                            window.refresh();
                        }
                    });
                },
            )
            .absolute()
            .inset_0(),
        )
}

pub fn dialog_footer(cx: &App) -> Div {
    h_flex()
        .w_full()
        .justify_end()
        .gap_2()
        .pt_3()
        .border_t_1()
        .border_color(cx.theme().border.opacity(0.72))
}

pub fn dialog_action(id: &'static str, title: &'static str) -> Button {
    Button::new(id)
        .small()
        .label(title)
        .h(px(31.))
        .min_w(px(78.))
        .px_3()
        .rounded(px(8.))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{AppContext, TestAppContext, base::Root, test::TestWindowExt};

    #[gpui_kit::test]
    fn dragging_keeps_the_surface_in_bounds_and_double_click_centers_it(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let handle = cx.add_window(|window, cx| {
            let view = cx.new(|_| gpui::Empty);
            Root::new(view, window, cx)
        });
        cx.update_window(handle.into(), |_, window, cx| {
            crate::settings::open(window, cx);
            window.render_frame(cx);
            let start = window.find("surface").bounds();
            let header = |w: &Window| w.find("dialog-handle").bounds().center();
            let delta = point(px(61.), px(-43.));
            window.drag(header(window), header(window) + delta, cx);
            let moved = window.find("surface").bounds();
            assert_eq!(moved.origin, start.origin + delta);
            let viewport = window.viewport_size();
            for edge in [point(viewport.width, viewport.height), Point::default()] {
                window.drag(header(window), edge, cx);
                let bounds = window.find("surface").bounds();
                assert!(
                    bounds.left() >= px(15.) && bounds.top() >= px(15.),
                    "{bounds:?}"
                );
                assert!(
                    bounds.right() <= viewport.width - px(15.)
                        && bounds.bottom() <= viewport.height - px(15.),
                    "{bounds:?}"
                );
            }
            window.double_click("dialog-handle", cx);
            assert_eq!(start, window.find("surface").bounds());
            window.press("escape", cx);
            assert!(!window.has_active_dialog(cx));
        })
        .unwrap();
    }
}

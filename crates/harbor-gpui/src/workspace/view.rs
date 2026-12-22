mod strip;
mod toolbar;
use super::*;
use crate::components::section;
#[cfg(not(target_os = "macos"))]
use crate::components::sidebar_item;
use crate::{
    components::{action_menu, glass},
    console::Panel,
};
use gpui::{Decorations, TestSupportExt, WindowButton, WindowButtonLayout};
use gpui_kit::component::ActiveTheme;
use gpui_kit::{
    CursorStyle, IntoElement, MouseButton, Render, SharedString, WeakEntity,
    assets::IconName,
    component::{
        Disableable, Icon, Selectable, Sizable, TitleBar, WindowExt,
        button::{Button, ButtonVariants},
        h_flex,
        input::Input,
        menu::{ContextMenuExt, DropdownMenu, PopupMenu, PopupMenuItem},
        v_flex,
    },
    div,
    prelude::*,
    px,
};

use crate::components::{small_icon, text_action as tool, title_action as icon_button};

const TOOLBAR_HEIGHT: gpui::Pixels = px(58.);
const CUSTOM_TITLE_BAR: bool = cfg!(any(target_os = "macos", target_os = "linux"));
const TRAFFIC_LIGHT_INSET: gpui::Pixels = px(if cfg!(target_os = "macos") { 92. } else { 0. });

#[derive(Clone)]
struct DragTab {
    id: String,
    label: String,
    workspace: gpui::EntityId,
}
impl Render for DragTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .px_3()
            .py_1()
            .rounded_full()
            .bg(cx.theme().tab_active)
            .child(self.label.clone())
    }
}

impl Workspace {
    #[cfg(not(target_os = "macos"))]
    fn navigation(&self, cx: &Context<Self>) -> impl IntoElement {
        let panel = match self.active_tab() {
            Some(Tab::Sql { view, .. }) => view.read(cx).panel,
            _ => None,
        };
        v_flex()
            .flex_none()
            .gap_0p5()
            .child(section("Workspace", cx))
            .child(
                sidebar_item("sidebar-new", "New console", IconName::SquarePen, cx).on_click(
                    cx.listener(|this, _, w, cx| {
                        this.handle(Event::NewConsole(String::new()), w, cx)
                    }),
                ),
            )
            .child(
                sidebar_item("sidebar-open", "Open SQL file", IconName::FolderOpen, cx)
                    .disabled(self.file_busy)
                    .on_click(cx.listener(|this, _, w, cx| this.handle(Event::OpenSql, w, cx))),
            )
            .children(
                [("history", "Query history", IconName::Clock, Panel::History)]
                    .into_iter()
                    .map(|(id, label, icon, target)| {
                        sidebar_item(id, label, icon, cx)
                            .selected(panel == Some(target))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.handle(Event::OpenLibrary(target), window, cx);
                            }))
                    }),
            )
    }

    fn content(&self, cx: &Context<Self>) -> impl IntoElement {
        let mut body = h_flex().min_h_0().min_w_0().flex_1().overflow_hidden();
        let pane = || div().flex_1().min_w_0().h_full().overflow_hidden();
        body = match self.active_tab() {
            Some(Tab::Sql { view, .. }) => body.child(pane().child(view.clone())),
            Some(Tab::Table { view, .. }) => body.child(pane().child(view.clone())),
            None => body.justify_center().child(
                v_flex()
                    .gap_3()
                    .items_center()
                    .child(
                        div()
                            .text_color(cx.theme().muted_foreground)
                            .child("No open editors"),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .child(tool("empty-new", "New SQL console").primary().on_click(
                                cx.listener(|this, _, w, cx| {
                                    this.handle(Event::NewConsole(String::new()), w, cx)
                                }),
                            ))
                            .child(tool("empty-open", "Open SQL").on_click(
                                cx.listener(|this, _, w, cx| this.handle(Event::OpenSql, w, cx)),
                            )),
                    ),
            ),
        };
        if let Some(target) = &self.beside
            && let Some(Tab::Table { view, .. }) = self.tabs.iter().find(|t| t.id() == target)
        {
            body = body
                .child(div().w(px(2.)).h_full().bg(cx.theme().border))
                .child(pane().child(view.clone()));
        }
        body
    }

    fn sidebar(&self, cx: &Context<Self>) -> impl IntoElement {
        let handle = div()
            .id("resize-explorer")
            .focusable()
            .tab_stop(true)
            .w(px(7.))
            .rounded_full()
            .h_full()
            .cursor(CursorStyle::ResizeColumn)
            .hover(|d| d.bg(cx.theme().ring.opacity(0.35)))
            .focus_visible(|d| d.bg(cx.theme().ring))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                    this.resize = Some((event.position.x.into(), this.layout.width));
                    cx.notify();
                }),
            )
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                let delta = match event.keystroke.key.as_str() {
                    "left" => -16.,
                    "right" => 16.,
                    _ => return,
                };
                this.layout.width = (this.layout.width
                    + if this.layout.right { -delta } else { delta })
                .clamp(240., 480.);
                this.schedule_save(cx);
                cx.notify();
            }));
        let explorer = v_flex()
            .w(px(self.layout.width))
            .h_full()
            .px_2()
            .pb_2()
            .gap_4()
            .overflow_hidden();
        #[cfg(not(target_os = "macos"))]
        let explorer = explorer.child(self.navigation(cx));
        let explorer = explorer
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .child(section("Databases", cx))
                    .child(
                        div().py_2().child(
                            Input::new(&self.explorer_search)
                                .prefix(
                                    Icon::new(IconName::Search)
                                        .small()
                                        .text_color(cx.theme().muted_foreground),
                                )
                                .cleanable(true)
                                .aria_label("Find database, table or view"),
                        ),
                    )
                    .child(
                        v_flex()
                            .id("explorers")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .children(self.sources.values().enumerate().map(|(index, source)| {
                                div()
                                    .id(("explorer", index))
                                    .test_support()
                                    .flex_none()
                                    .child(source.explorer.clone())
                            })),
                    ),
            )
            .child(
                Button::new("manage")
                    .ghost()
                    .w_full()
                    .justify_start()
                    .h(px(44.))
                    .rounded(px(13.))
                    .accessibility_label("Connection Manager")
                    .tooltip("Connection Manager")
                    .child(
                        h_flex()
                            .w_full()
                            .gap_2()
                            .child(Icon::new(IconName::Server).text_color(cx.theme().link))
                            .child(div().flex_1().truncate().child("Connection Manager"))
                            .child(
                                Icon::new(IconName::ChevronsUpDown)
                                    .small()
                                    .text_color(cx.theme().muted_foreground),
                            ),
                    )
                    .on_click(cx.listener(|this, _, w, cx| this.handle(Event::Manage, w, cx))),
            );
        let sidebar = h_flex().flex_none().h_full();
        if self.layout.right {
            sidebar.child(handle).child(explorer)
        } else {
            sidebar.child(explorer).child(handle)
        }
    }
}

// The modal backdrop blocks the normal TitleBar. Capture presses across the
// exposed toolbar before the backdrop can dismiss the dialog. The dialog surface
// occludes this strip wherever the two overlap.
fn modal_window_drag(window: &mut Window, cx: &mut App) -> impl IntoElement + use<> {
    let armed = window.use_state(cx, |_, _| std::cell::Cell::new(false));
    let press = armed.clone();
    gpui::deferred(
        div()
            .id("modal-window-drag")
            .test_support()
            .absolute()
            .top_0()
            .left(TRAFFIC_LIGHT_INSET)
            .right_0()
            .h(TOOLBAR_HEIGHT)
            .cursor(CursorStyle::OpenHand)
            .capture_any_mouse_down(move |e, w, cx| {
                if e.button != MouseButton::Left {
                    return;
                }
                gpui::component::GlobalState::suppress_text_selection(cx);
                cx.stop_propagation();
                press.read(cx).set(e.click_count == 1);
                if e.click_count == 2 {
                    if cfg!(target_os = "macos") {
                        w.titlebar_double_click();
                    } else {
                        w.zoom_window();
                    }
                }
            })
            .child(
                // The first movement can already be outside the toolbar.
                gpui::canvas(
                    |_, _, _| (),
                    move |_, _, window, _| {
                        let drag = armed.clone();
                        window.on_mouse_event(move |e: &gpui::MouseMoveEvent, phase, w, cx| {
                            if phase.capture()
                                && drag.read(cx).replace(false)
                                && e.pressed_button == Some(MouseButton::Left)
                            {
                                gpui::base::TextSelection::end(w, cx);
                                cx.stop_active_drag(w);
                                w.start_window_move();
                            }
                        });
                        window.on_mouse_event(move |e: &gpui::MouseUpEvent, phase, _, cx| {
                            if phase.capture() && e.button == MouseButton::Left {
                                armed.read(cx).set(false);
                            }
                        });
                    },
                )
                .absolute()
                .inset_0(),
            ),
    )
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Reveal a newly selected tab without undoing manual horizontal scrolling.
        if self.last_visible_tab != self.active && self.renaming.is_none() {
            if let Some(index) = self.tabs.iter().position(|tab| tab.id() == self.active) {
                self.tab_scroll.scroll_to_item(index);
            }
            self.last_visible_tab.clone_from(&self.active);
        }
        let main = v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .rounded(px(18.))
                    .border_1()
                    .border_color(cx.theme().foreground.opacity(0.08))
                    .bg(cx.theme().background.opacity(0.78))
                    .shadow_sm()
                    .child(self.content(cx)),
            );
        let mut row = h_flex().flex_1().min_h_0().px_3().overflow_hidden();
        if self.layout.explorer && !self.layout.right {
            row = row.child(self.sidebar(cx));
        }
        row = row.child(main);
        if self.layout.explorer && self.layout.right {
            row = row.child(self.sidebar(cx));
        }
        v_flex()
            .id("workspace")
            .key_context("Harbor")
            .track_focus(&self.table_focus)
            .on_action(cx.listener(|this, _: &TableBack, w, cx| this.navigate(false, w, cx)))
            .on_action(cx.listener(|this, _: &TableForward, w, cx| this.navigate(true, w, cx)))
            .size_full()
            .text_size(px(13.))
            .bg(crate::appearance::backdrop(cx))
            .text_color(cx.theme().foreground)
            .on_action(
                cx.listener(|this, _: &QuickOpen, w, cx| this.handle(Event::QuickOpen, w, cx)),
            )
            .on_action(cx.listener(|this, _: &OpenSql, w, cx| this.handle(Event::OpenSql, w, cx)))
            .on_action(cx.listener(|this, _: &SaveSql, w, cx| {
                this.handle(Event::SaveConsole { save_as: false }, w, cx)
            }))
            .on_action(cx.listener(|this, _: &SaveAs, w, cx| {
                this.handle(Event::SaveConsole { save_as: true }, w, cx)
            }))
            .on_action(cx.listener(|this, _: &NewConsole, w, cx| {
                this.handle(Event::NewConsole(String::new()), w, cx)
            }))
            .on_action(
                cx.listener(|this, _: &CloseTab, w, cx| this.handle(Event::CloseActiveTab, w, cx)),
            )
            .on_action(
                cx.listener(|this, _: &CloseWindow, w, cx| this.handle(Event::CloseWindow, w, cx)),
            )
            .on_action(cx.listener(|_, _: &NewWindow, _, cx| open_workspace(false, cx)))
            .on_action(
                cx.listener(|this, _: &OpenSettings, w, cx| {
                    this.handle(Event::OpenSettings, w, cx)
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &gpui::MouseMoveEvent, _, cx| {
                if let Some((start, width)) = this.resize {
                    if ev.pressed_button != Some(MouseButton::Left) {
                        this.resize = None;
                        return;
                    }
                    let delta = f32::from(ev.position.x) - start;
                    this.layout.width =
                        (width + if this.layout.right { -delta } else { delta }).clamp(240., 480.);
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.resize.take().is_some() {
                        this.schedule_save(cx);
                    }
                }),
            )
            .child(self.toolbar(window, cx))
            .when(
                CUSTOM_TITLE_BAR && window.has_active_dialog(cx),
                |workspace| workspace.child(modal_window_drag(window, cx)),
            )
            .child(row)
            .child(
                h_flex()
                    .id("workspace-footer")
                    .h(px(22.))
                    .flex_none()
                    .px_4()
                    .min_w_0()
                    .child({
                        let status = self.status.clone();
                        crate::components::hint(cx, status.clone())
                            .id("workspace-status")
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .tooltip(move |window, cx| {
                                gpui_kit::component::tooltip::Tooltip::new(status.clone())
                                    .build(window, cx)
                            })
                    }),
            )
    }
}

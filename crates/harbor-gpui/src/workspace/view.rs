use super::*;
#[cfg(not(target_os = "macos"))]
use crate::appearance::{section, sidebar_item};
use crate::{appearance::glass, console::Panel};
use gpui::{Decorations, TestSupportExt, WindowButton, WindowButtonLayout};
use gpui_kit::component::ActiveTheme;
use gpui_kit::{
    CursorStyle, IntoElement, MouseButton, Render, SharedString,
    assets::IconName,
    component::{
        Disableable, Icon, Selectable, Sizable, TitleBar,
        button::{Button, ButtonVariants},
        h_flex,
        input::Input,
        menu::{ContextMenuExt, DropdownMenu, PopupMenuItem},
        v_flex,
    },
    div,
    prelude::*,
    px,
};

fn tool(id: &'static str, label: impl Into<SharedString>) -> Button {
    Button::new(id).small().ghost().label(label)
}

fn icon_button(id: &'static str, label: &'static str, name: IconName) -> Button {
    Button::new(id)
        .ghost()
        .rounded(px(16.))
        .icon(Icon::new(name).with_size(px(17.)))
        .tooltip(label)
        .accessibility_label(label)
}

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
    pub(super) fn select(&mut self, id: String, beside: bool, cx: &mut Context<Self>) {
        if !self.may_switch(cx) {
            return;
        }
        if beside {
            if self.active != id
                && matches!(self.active_tab(), Some(Tab::Table { .. }))
                && self
                    .tabs
                    .iter()
                    .any(|t| t.id() == id && matches!(t, Tab::Table { .. }))
            {
                self.beside = Some(id);
            }
        } else {
            self.active = id;
            self.beside = None;
            self.renaming = None;
            if let Some(Tab::Sql { view, .. }) = self.active_tab() {
                view.update(cx, |console, cx| console.activate(self.layout.height, cx));
            }
        }
        cx.notify();
    }

    fn tab_strip(&self, cx: &Context<Self>) -> impl IntoElement {
        let can_split = matches!(self.active_tab(), Some(Tab::Table { .. }));
        let mut strip = h_flex()
            .id("tabs")
            .track_scroll(&self.tab_scroll)
            .gap_1()
            .min_w_0()
            .flex_1()
            .h_full()
            .overflow_x_scroll();
        for tab in &self.tabs {
            let id = tab.id().to_owned();
            let active = self.active == id;
            let beside = self.beside.as_ref() == Some(&id);
            let sql = matches!(tab, Tab::Sql { .. });
            let busy = tab.busy(cx);
            let owner = cx.weak_entity();
            let select_id = id.clone();
            let close_id = id.clone();
            let label = tab.label(cx);
            let accessible_label = self.connection.as_ref().map_or_else(
                || label.clone(),
                |connection| format!("{label} · {}", connection.info.profile_name),
            );
            let drag = DragTab {
                id: id.clone(),
                label: label.clone(),
                workspace: cx.entity_id(),
            };
            let drop_id = id.clone();
            let content = h_flex()
                .id(SharedString::from(format!("tab-{id}")))
                .test_support()
                .h_full()
                .flex_1()
                .min_w_0()
                .gap_1()
                .px_2()
                .cursor_pointer()
                .focusable()
                .tab_stop(true)
                .role(gpui::Role::Tab)
                .aria_label(accessible_label)
                .aria_selected(active || beside)
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                .focus_visible(|style| style.bg(cx.theme().list_active))
                .on_drag(drag, |drag, _, _, cx| cx.new(|_| drag.clone()))
                .drag_over::<DragTab>(|style, _, _, cx| style.bg(cx.theme().list_hover))
                .on_drop(cx.listener(move |this, drag: &DragTab, _, cx| {
                    if drag.workspace != cx.entity_id() || this.editing(cx) {
                        return;
                    }
                    let Some(from) = this.tabs.iter().position(|tab| tab.id() == drag.id) else {
                        return;
                    };
                    let Some(to) = this.tabs.iter().position(|tab| tab.id() == drop_id) else {
                        return;
                    };
                    if from != to {
                        let tab = this.tabs.remove(from);
                        this.tabs.insert(to, tab);
                        this.schedule_save(cx);
                        cx.notify();
                    }
                }))
                .child(
                    Icon::new(if sql {
                        IconName::FileCode
                    } else {
                        IconName::Table2
                    })
                    .small()
                    .text_color(if active || beside {
                        cx.theme().link
                    } else {
                        cx.theme().muted_foreground
                    }),
                )
                .child(div().flex_1().min_w_0().truncate().child(label))
                .when(tab.dirty(cx), |d| {
                    d.child(div().size(px(6.)).rounded_full().bg(cx.theme().warning))
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.select(select_id.clone(), false, cx);
                }))
                .context_menu(move |menu, _, _| {
                    let close_target = id.clone();
                    let close_owner = owner.clone();
                    let mut menu = menu;
                    if !sql {
                        let target = id.clone();
                        let split_owner = owner.clone();
                        menu = menu.item(
                            PopupMenuItem::new("Open beside active table")
                                .disabled(!can_split || active)
                                .on_click(move |_, _, cx| {
                                    let _ = split_owner.update(cx, |this, cx| {
                                        this.select(target.clone(), true, cx)
                                    });
                                }),
                        );
                    }
                    menu = menu.item(
                        PopupMenuItem::new(if sql {
                            "Close SQL console"
                        } else {
                            "Close table tab"
                        })
                        .disabled(busy)
                        .on_click(move |_, window, cx| {
                            let _ = close_owner.update(cx, |this, cx| {
                                this.request_close(Some(close_target.clone()), window, cx)
                            });
                        }),
                    );
                    for (label, direction) in [
                        ("Close tabs to the left", CloseTabs::Left),
                        ("Close tabs to the right", CloseTabs::Right),
                        ("Close other tabs", CloseTabs::Others),
                        ("Close all tabs", CloseTabs::All),
                    ] {
                        let target = id.clone();
                        let owner = owner.clone();
                        menu =
                            menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                                let _ = owner.update(cx, |this, cx| {
                                    this.request_close_group(&target, direction, window, cx);
                                });
                            }));
                    }
                    menu
                });
            strip = strip.child(
                h_flex()
                    .h(px(34.))
                    .w(px(200.))
                    .flex_none()
                    .px_1()
                    .rounded_full()
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .when(active || beside, |d| {
                        d.bg(cx.theme().tab_active)
                            .border_color(cx.theme().foreground.opacity(0.08))
                            .shadow_xs()
                    })
                    .when(!active && !beside, |d| {
                        d.hover(|d| d.bg(cx.theme().list_hover))
                    })
                    .child(content)
                    .child(
                        Button::new(SharedString::from(format!("close-{close_id}")))
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::X))
                            .tooltip("Close tab")
                            .accessibility_label("Close tab")
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.request_close(Some(close_id.clone()), window, cx)
                            })),
                    ),
            );
        }
        h_flex()
            .h(px(46.))
            .flex_1()
            .min_w_0()
            .gap_2()
            .child(strip)
            .child(
                Button::new("workspace-new-console")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::Plus))
                    .tooltip("New SQL console")
                    .accessibility_label("New SQL console")
                    .on_click(
                        cx.listener(|this, _, w, cx| this.new_console(String::new(), None, w, cx)),
                    ),
            )
            .when(self.beside.is_some(), |d| {
                d.child(
                    tool("single", "Close split").on_click(cx.listener(|this, _, _, cx| {
                        this.beside = None;
                        cx.notify();
                    })),
                )
            })
    }

    fn transaction_bar(&self, conn: &Connection, cx: &Context<Self>) -> impl IntoElement {
        let state = conn.session.transaction();
        let policy = conn.session.policy();
        let label = if conn.session.disconnected() {
            "Connection lost · Reconnect to continue"
        } else {
            state.label()
        };
        let busy = self.busy(cx) || self.prompting;
        let restore_disabled = busy
            || self.table_dirty(cx)
            || conn.database.is_none()
            || !self.known
            || policy.restore == Decision::Block;
        let owner = cx.weak_entity();
        let theme = cx.theme();
        let (icon, color) = match state.active {
            Some(true) => (IconName::Clock, theme.warning),
            None => (IconName::CircleAlert, theme.warning),
            Some(false) if state.autocommit == Some(true) => (IconName::CircleCheck, theme.success),
            Some(false) => (IconName::Pause, theme.link),
        };
        let action = |id, label, icon, command: TransactionCommand| {
            icon_button(id, label, icon)
                .disabled(busy || !command.allowed(policy))
                .on_click(
                    cx.listener(move |this, _, w, cx| this.transaction_action(command, w, cx)),
                )
        };
        glass(cx)
            .id("transaction-bar")
            .when(state.active != Some(false), |bar| {
                bar.border_color(color.opacity(0.45))
                    .bg(color.opacity(0.12))
            })
            .child(
                Button::new("session-actions")
                    .ghost()
                    .rounded_full()
                    .accessibility_label(format!("{label} · Session actions"))
                    .tooltip(format!("{label} · Session actions and restore"))
                    .child(Icon::new(icon).with_size(px(17.)).text_color(color))
                    .child(Icon::new(IconName::ChevronDown).xsmall())
                    .dropdown_menu(move |menu, _, _| {
                        let owner = owner.clone();
                        menu.item(
                            PopupMenuItem::new("Restore SQL dump…")
                                .disabled(restore_disabled)
                                .on_click(move |_, w, cx| {
                                    let _ = owner.update(cx, |this, cx| {
                                        this.database_file(database::Operation::Restore, w, cx)
                                    });
                                }),
                        )
                    }),
            )
            .child(div().w(px(1.)).h(px(16.)).bg(theme.border))
            .child(action(
                "begin-transaction",
                "Begin transaction across all consoles",
                IconName::Play,
                TransactionCommand::Begin,
            ))
            .child(action(
                "rollback-transaction",
                "Roll back changes across all consoles",
                IconName::Undo,
                TransactionCommand::Rollback,
            ))
            .child(
                action(
                    "commit-transaction",
                    "Commit changes across all consoles",
                    IconName::Check,
                    TransactionCommand::Commit,
                )
                .when(state.active == Some(true), |button| button.primary()),
            )
    }

    fn toolbar(&self, window: &Window, cx: &Context<Self>) -> impl IntoElement {
        let sql = matches!(self.active_tab(), Some(Tab::Sql { .. }));
        let output = matches!(self.active_tab(), Some(Tab::Sql { view, .. }) if view.read(cx).output_visible());
        let sidebar_icon = if self.layout.right {
            IconName::PanelRight
        } else {
            IconName::PanelLeft
        };
        let owner = cx.weak_entity();
        let actions = icon_button("more-files", "More actions", IconName::Ellipsis).dropdown_menu(
            move |mut menu, _, cx| {
                let Some(view) = owner.upgrade() else {
                    return menu;
                };
                let workspace = view.read(cx);
                let busy = workspace.file_busy;
                let explorer_visible = workspace.layout.explorer;
                let has_session = workspace.session_path.is_some();
                let recover = workspace.recover;
                let recover_rows = workspace.recover_rows;
                let rows = owner.clone();
                let rename = owner.clone();
                let drafts = owner.clone();
                let save_as = owner.clone();
                menu = menu.item(
                    PopupMenuItem::new("New Window").on_click(|_, _, cx| open_workspace(false, cx)),
                );
                menu = menu.item(PopupMenuItem::new("Settings…").on_click(|_, window, cx| {
                    crate::settings::open(window, cx);
                }));
                if !explorer_visible {
                    let manage = owner.clone();
                    menu = menu.item(PopupMenuItem::new("Connections…").on_click(
                        move |_, w, cx| {
                            let _ = manage.update(cx, |this, cx| this.handle(Event::Manage, w, cx));
                        },
                    ));
                    {
                        let (label, target) = ("Query History", Panel::History);
                        let library = owner.clone();
                        menu = menu.item(PopupMenuItem::new(label).on_click(move |_, w, cx| {
                            let _ = library.update(cx, |this, cx| this.open_library(target, w, cx));
                        }));
                    }
                }
                if sql {
                    menu = menu
                        .separator()
                        .item(PopupMenuItem::new("Save As…").disabled(busy).on_click(
                            move |_, w, cx| {
                                let _ = save_as.update(cx, |this, cx| this.save_file(true, w, cx));
                            },
                        ))
                        .item(
                            PopupMenuItem::new("Rename Console…").on_click(move |_, w, cx| {
                                let _ = rename.update(cx, |this, cx| this.rename(w, cx));
                            }),
                        );
                    if has_session {
                        menu = menu.separator().item(
                            PopupMenuItem::new("Recover Unsaved SQL Locally")
                                .checked(recover)
                                .on_click(move |_, _, cx| {
                                    let _ = drafts.update(cx, |this, cx| this.toggle_drafts(cx));
                                }),
                        );
                    }
                }
                if has_session {
                    menu = menu.item(PopupMenuItem::new("Recover Staged Table Values Locally")
                        .checked(recover_rows)
                        .on_click(move |_, w, cx| {
                            if recover_rows {
                                let _ = rows.update(cx, |this,cx| this.toggle_rows(cx));
                            } else {
                                let answer = w.prompt(
                                    gpui::PromptLevel::Warning,
                                    "Save staged table values on this device?",
                                    Some(concat!(
                                        "Row keys and changes from regular table tabs will be stored ",
                                        "unencrypted in the workspace file. Anyone with access to that file can read them."
                                    )),
                                    &["Cancel", "Enable recovery"],
                                    cx,
                                );
                                let rows = rows.clone();
                                cx.spawn(async move |cx| {
                                    if matches!(answer.await,Ok(1)) {
                                        let _ = rows.update(cx, |this,cx| {if !this.recover_rows {this.toggle_rows(cx)}});
                                    }
                                }).detach();
                            }
                        }));
                }
                menu
            },
        );
        let custom_linux_controls = cfg!(target_os = "linux")
            && matches!(window.window_decorations(), Decorations::Client { .. });
        let layout = cx.button_layout().unwrap_or(WindowButtonLayout {
            left: [None; gpui::MAX_BUTTONS_PER_SIDE],
            right: [
                Some(WindowButton::Minimize),
                Some(WindowButton::Maximize),
                Some(WindowButton::Close),
            ],
        });
        let supported = window.window_controls();
        let can_show = |button: &WindowButton| match button {
            WindowButton::Close => true,
            WindowButton::Minimize => supported.minimize,
            WindowButton::Maximize => supported.maximize,
        };
        let left_controls = if custom_linux_controls {
            layout
                .left
                .into_iter()
                .flatten()
                .filter(can_show)
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let right_controls = if custom_linux_controls {
            layout
                .right
                .into_iter()
                .flatten()
                .filter(can_show)
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let control = |button: WindowButton| {
            let (label, icon) = match button {
                WindowButton::Close => ("Close window", IconName::X),
                WindowButton::Minimize => ("Minimize window", IconName::Minus),
                WindowButton::Maximize if window.is_maximized() => {
                    ("Restore window", IconName::Copy)
                }
                WindowButton::Maximize => ("Maximize window", IconName::Square),
            };
            let control_button = Button::new(format!("window-control-{}", button.id()))
                .ghost()
                .w(px(30.))
                .h(px(30.))
                .rounded(px(15.))
                .icon(Icon::new(icon).with_size(px(14.)))
                .tooltip(label)
                .accessibility_label(label)
                .when(button == WindowButton::Close, |button| {
                    button.hover(|style| {
                        style
                            .bg(cx.theme().danger_active)
                            .text_color(cx.theme().foreground)
                    })
                });
            match button {
                WindowButton::Close => control_button.on_click(
                    cx.listener(|this, _, window, cx| this.request_close(None, window, cx)),
                ),
                WindowButton::Minimize => {
                    control_button.on_click(|_, window, _| window.minimize_window())
                }
                WindowButton::Maximize => {
                    control_button.on_click(|_, window, _| window.zoom_window())
                }
            }
        };
        let left_controls = left_controls.into_iter().map(&control).collect::<Vec<_>>();
        let bar = h_flex()
            .id("file-tools")
            .flex_1()
            .min_w_0()
            .h(px(58.))
            .gap_3()
            .pr_4()
            .children(left_controls)
            .child(
                icon_button("toggle-explorer", "Toggle sidebar", sidebar_icon).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.layout.explorer = !this.layout.explorer;
                        this.schedule_save(cx);
                        cx.notify();
                    }),
                ),
            )
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_size(px(16.))
                    .child("Harbor"),
            )
            .child(div().w(px(if self.layout.explorer && !self.layout.right {
                (self.layout.width - 190.).clamp(12., 154.)
            } else {
                12.
            })))
            .when_some(self.renaming.as_ref(), |bar, input| {
                bar.child(
                    h_flex()
                        .flex_1()
                        .gap_2()
                        .child(
                            div()
                                .w(px(200.))
                                .child(Input::new(input).small().aria_label("Console name")),
                        )
                        .child(
                            tool("rename-ok", "Rename")
                                .primary()
                                .on_click(cx.listener(|this, _, _, cx| this.finish_rename(cx))),
                        )
                        .child(tool("rename-cancel", "Cancel").on_click(cx.listener(
                            |this, _, _, cx| {
                                this.renaming = None;
                                cx.notify();
                            },
                        ))),
                )
            })
            .when(self.renaming.is_none(), |bar| bar.child(self.tab_strip(cx)))
            .when_some(self.connection.as_ref(), |bar, conn| {
                let profile_icon = |id, label, icon, color| {
                    Button::new(id)
                        .ghost()
                        .rounded_full()
                        .accessibility_label(label)
                        .tooltip(label)
                        .child(Icon::new(icon).with_size(px(17.)).text_color(color))
                        .on_click(cx.listener(|this, _, w, cx| this.handle(Event::Manage, w, cx)))
                };
                bar.when(conn.session.production(), |bar| {
                    bar.child(profile_icon(
                        "production",
                        "Production connection",
                        IconName::TriangleAlert,
                        cx.theme().danger,
                    ))
                })
                .when(conn.session.read_only(), |bar| {
                    bar.child(profile_icon(
                        "read-only",
                        "Read-only connection",
                        IconName::Eye,
                        cx.theme().link,
                    ))
                })
                .when(sql, |bar| bar.child(self.transaction_bar(conn, cx)))
            })
            .child(
                glass(cx)
                    .when(!self.layout.explorer, |group| {
                        group.child(
                            icon_button("open", "Open SQL file", IconName::FolderOpen)
                                .disabled(self.file_busy)
                                .on_click(cx.listener(|this, _, w, cx| this.open_file(w, cx))),
                        )
                    })
                    .when(sql, |group| {
                        group.child(
                            icon_button("save", "Save SQL", IconName::Save)
                                .disabled(self.file_busy)
                                .on_click(
                                    cx.listener(|this, _, w, cx| this.save_file(false, w, cx)),
                                ),
                        )
                    })
                    .child(actions),
            )
            .child(
                glass(cx).child(
                    icon_button(
                        "toggle-output",
                        "Toggle database output",
                        IconName::PanelBottom,
                    )
                    .selected(output)
                    .disabled(!sql)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(Tab::Sql { view, .. }) = this.active_tab() {
                            view.update(cx, |v, cx| v.toggle_output(cx));
                        }
                    })),
                ),
            );
        if cfg!(target_os = "macos") {
            TitleBar::new()
                .h(px(58.))
                .pl(px(92.))
                .bg(gpui::transparent_black())
                .border_b_0()
                .child(bar)
                .into_any_element()
        } else if cfg!(target_os = "linux") {
            let owner = cx.weak_entity();
            TitleBar::new()
                .h(px(58.))
                .bg(gpui::transparent_black())
                .border_b_0()
                .window_controls(!custom_linux_controls)
                .on_close_window(move |_, window, cx| {
                    let _ = owner.update(cx, |this, cx| this.request_close(None, window, cx));
                })
                .child(bar.children(right_controls.into_iter().map(control)))
                .into_any_element()
        } else {
            bar.pl_4().flex_none().w_full().into_any_element()
        }
    }

    pub(super) fn open_library(
        &mut self,
        target: Panel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(self.active_tab(), Some(Tab::Sql { .. })) {
            self.new_console(String::new(), None, window, cx);
        }
        if let Some(Tab::Sql { view, .. }) = self.active_tab() {
            view.update(cx, |console, cx| console.toggle_panel(target, window, cx));
        }
    }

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
                    cx.listener(|this, _, w, cx| this.new_console(String::new(), None, w, cx)),
                ),
            )
            .child(
                sidebar_item("sidebar-open", "Open SQL file", IconName::FolderOpen, cx)
                    .disabled(self.file_busy)
                    .on_click(cx.listener(|this, _, w, cx| this.open_file(w, cx))),
            )
            .children(
                [("history", "Query history", IconName::Clock, Panel::History)]
                    .into_iter()
                    .map(|(id, label, icon, target)| {
                        sidebar_item(id, label, icon, cx)
                            .selected(panel == Some(target))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_library(target, window, cx);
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
                                    this.new_console(String::new(), None, w, cx)
                                }),
                            ))
                            .child(
                                tool("empty-open", "Open SQL")
                                    .on_click(cx.listener(|this, _, w, cx| this.open_file(w, cx))),
                            ),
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
            .child(div().flex_1().min_h_0().child(self.explorer.clone()))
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
                            .child(
                                div().flex_1().truncate().child(
                                    self.connection
                                        .as_ref()
                                        .map(|c| c.info.profile_name.clone())
                                        .unwrap_or_else(|| "Connections".into()),
                                ),
                            )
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
            .size_full()
            .text_size(px(13.))
            .bg(crate::appearance::backdrop(cx))
            .text_color(cx.theme().foreground)
            .on_action(cx.listener(|this, _: &OpenSql, w, cx| this.open_file(w, cx)))
            .on_action(cx.listener(|this, _: &SaveSql, w, cx| this.save_file(false, w, cx)))
            .on_action(cx.listener(|this, _: &SaveAs, w, cx| this.save_file(true, w, cx)))
            .on_action(cx.listener(|this, _: &NewConsole, w, cx| {
                this.new_console(String::new(), None, w, cx)
            }))
            .on_action(cx.listener(|this, _: &CloseTab, w, cx| {
                this.request_close(Some(this.active.clone()), w, cx)
            }))
            .on_action(cx.listener(|this, _: &CloseWindow, w, cx| this.request_close(None, w, cx)))
            .on_action(cx.listener(|_, _: &NewWindow, _, cx| open_workspace(false, cx)))
            .on_action(cx.listener(|_, _: &OpenSettings, w, cx| crate::settings::open(w, cx)))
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
                        div()
                            .id("workspace-status")
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(cx.theme().muted_foreground)
                            .child(status.clone())
                            .tooltip(move |window, cx| {
                                gpui_kit::component::tooltip::Tooltip::new(status.clone())
                                    .build(window, cx)
                            })
                    }),
            )
    }
}

use super::*;
#[cfg(not(target_os = "macos"))]
use crate::components::{section, sidebar_item};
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
    fn tab_menu(&self, menu: PopupMenu, owner: &WeakEntity<Self>, id: &str, cx: &App) -> PopupMenu {
        let Some(index) = self.tabs.iter().position(|t| t.id() == id) else {
            return menu;
        };
        let tab = &self.tabs[index];
        let active = self.active == id;
        let busy = tab.busy(cx);
        let locked = self.prompting || self.saves.pending() || self.file_busy;
        let left = &self.tabs[..index];
        let right = &self.tabs[index + 1..];
        let left_busy = left.iter().any(|t| t.busy(cx));
        let right_busy = right.iter().any(|t| t.busy(cx));
        let others_busy = left_busy || right_busy;
        let close_target = id.to_owned();
        let close_owner = owner.clone();
        let mut menu =
            action_menu(menu).accessibility_label(format!("Actions for {}", tab.label(cx)));
        if matches!(tab, Tab::Table { .. }) {
            let target = id.to_owned();
            let split_owner = owner.clone();
            let can_split = matches!(self.active_tab(), Some(Tab::Table { .. }))
                && !active
                && self.beside.as_deref() != Some(id)
                && !self.activity(cx).editing;
            menu = menu
                .item(
                    PopupMenuItem::new("Open beside active table")
                        .icon(IconName::Columns2)
                        .disabled(!can_split)
                        .on_click(move |_, _, cx| {
                            let _ = split_owner
                                .update(cx, |this, cx| this.select(target.clone(), true, cx));
                        }),
                )
                .separator();
        }
        menu = menu
            .item(
                PopupMenuItem::new("Close tab")
                    .icon(IconName::X)
                    .when(active, |item| item.action(Box::new(CloseTab)))
                    .disabled(locked || self.database_busy || busy)
                    .on_click(move |_, window, cx| {
                        let _ = close_owner.update(cx, |this, cx| {
                            this.request_close(Some(close_target.clone()), window, cx)
                        });
                    }),
            )
            .separator();
        for (label, icon, direction, unavailable) in [
            (
                "Close tabs to the left",
                IconName::PanelLeftClose,
                CloseTabs::Left,
                left.is_empty() || left_busy,
            ),
            (
                "Close tabs to the right",
                IconName::PanelRightClose,
                CloseTabs::Right,
                right.is_empty() || right_busy,
            ),
            (
                "Close other tabs",
                IconName::LayersMinus,
                CloseTabs::Others,
                self.tabs.len() == 1 || others_busy,
            ),
            (
                "Close all tabs",
                IconName::CopyX,
                CloseTabs::All,
                busy || others_busy,
            ),
        ] {
            let target = id.to_owned();
            let owner = owner.clone();
            menu = menu.item(
                PopupMenuItem::new(label)
                    .icon(icon)
                    .disabled(locked || unavailable)
                    .on_click(move |_, window, cx| {
                        let _ = owner.update(cx, |this, cx| {
                            this.request_close_group(&target, direction, window, cx);
                        });
                    }),
            );
        }
        menu
    }

    fn tab_strip(&self, cx: &Context<Self>) -> impl IntoElement {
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
                    if drag.workspace != cx.entity_id() || this.activity(cx).editing {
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
                .context_menu(move |menu, _, cx| {
                    let Some(view) = owner.upgrade() else {
                        return menu;
                    };
                    view.read(cx).tab_menu(menu, &owner, &id, cx)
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
                small_icon("workspace-new-console", "New SQL console", IconName::Plus).on_click(
                    cx.listener(|this, _, w, cx| {
                        this.handle(Event::NewConsole(String::new()), w, cx)
                    }),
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
        let activity = self.activity(cx);
        let busy = activity.busy() || self.prompting;
        let restore_disabled = busy
            || activity.table_dirty()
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
        let status = Button::new("session-actions")
            .ghost()
            .rounded_full()
            .child(Icon::new(icon).with_size(px(17.)).text_color(color));
        let restore_label = if conn.info.engine == harbor_core::connection::DatabaseEngine::Sqlite {
            "Restore SQLite backup…"
        } else {
            "Restore SQL dump…"
        };
        let status = status
            .accessibility_label(format!("{label} · Session actions"))
            .tooltip(format!("{label} · Session actions and restore"))
            .child(Icon::new(IconName::ChevronDown).xsmall())
            .dropdown_menu(move |menu, _, _| {
                let owner = owner.clone();
                action_menu(menu)
                    .accessibility_label("Session actions")
                    .label(label)
                    .item(
                        PopupMenuItem::new(restore_label)
                            .icon(IconName::ArchiveRestore)
                            .disabled(restore_disabled)
                            .on_click(move |_, w, cx| {
                                let _ = owner.update(cx, |this, cx| {
                                    this.database_file(database::Operation::Restore, w, cx)
                                });
                            }),
                    )
            })
            .into_any_element();
        glass(cx)
            .id("transaction-bar")
            .when(state.active != Some(false), |bar| {
                bar.border_color(color.opacity(0.45))
                    .bg(color.opacity(0.12))
            })
            .child(status)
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

    fn workspace_menu(&self, menu: PopupMenu, owner: &WeakEntity<Self>) -> PopupMenu {
        let sql = matches!(self.active_tab(), Some(Tab::Sql { .. }));
        let command = |label: &'static str, icon, event: Event| {
            let owner = owner.clone();
            PopupMenuItem::new(label)
                .icon(icon)
                .on_click(move |_, w, _| {
                    let owner = owner.clone();
                    let event = event.clone();
                    // Let the popover restore its previous focus before opening
                    // a dialog or moving focus to a rename field.
                    w.on_next_frame(move |w, cx| {
                        let _ = owner.update(cx, |this, cx| this.handle(event, w, cx));
                    });
                })
        };
        let mut menu = action_menu(menu)
            .accessibility_label("Workspace actions")
            .item(
                command(
                    "Open table or view…",
                    IconName::DatabaseSearch,
                    Event::QuickOpen,
                )
                .action(Box::new(QuickOpen))
                .disabled(self.connection.is_none()),
            );
        if !self.layout.explorer {
            menu = menu
                .item(command("Connections…", IconName::Server, Event::Manage))
                .item(command(
                    "Query history",
                    IconName::Clock,
                    Event::OpenLibrary(Panel::History),
                ));
        }
        if sql {
            menu = menu
                .separator()
                .item(
                    command(
                        "Save as…",
                        IconName::Save,
                        Event::SaveConsole { save_as: true },
                    )
                    .action(Box::new(SaveAs))
                    .disabled(self.file_busy || self.prompting),
                )
                .item(command(
                    "Rename console…",
                    IconName::Pencil,
                    Event::RenameConsole,
                ));
        }
        if self.session_path.is_some() {
            let locked = self.saves.pending() || self.prompting;
            menu = menu.separator();
            if sql {
                let drafts = owner.clone();
                menu = menu.item(
                    PopupMenuItem::new("Recover unsaved SQL locally")
                        .icon(IconName::FileClock)
                        .disabled(locked)
                        .checked(self.recover)
                        .on_click(move |_, _, cx| {
                            let _ = drafts.update(cx, |this, cx| this.toggle_drafts(cx));
                        }),
                );
            }
            let rows = owner.clone();
            menu = menu.item(
                PopupMenuItem::new("Recover staged table values locally")
                    .icon(IconName::DatabaseBackup)
                    .disabled(locked)
                    .checked(self.recover_rows)
                    .on_click(move |_, w, cx| {
                        let _ = rows.update(cx, |this, cx| this.request_row_recovery(w, cx));
                    }),
            );
        }
        menu.separator()
            .item(
                PopupMenuItem::new("New window")
                    .icon(IconName::AppWindow)
                    .action(Box::new(NewWindow))
                    .on_click(|_, _, cx| open_workspace(false, cx)),
            )
            .item(
                command("Settings…", IconName::Settings, Event::OpenSettings)
                    .action(Box::new(OpenSettings)),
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
        let actions = icon_button("more-files", "More actions", IconName::Ellipsis)
            .dropdown_menu(move |menu, _, cx| {
                let Some(view) = owner.upgrade() else {
                    return menu;
                };
                view.read(cx).workspace_menu(menu, &owner)
            })
            .anchor(gpui::Anchor::TopRight);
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
                WindowButton::Close => {
                    control_button.on_click(cx.listener(|this, _, window, cx| {
                        this.handle(Event::CloseWindow, window, cx)
                    }))
                }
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
            .h(TOOLBAR_HEIGHT)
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
                h_flex()
                    .id("workspace-title")
                    .test_support()
                    .flex_none()
                    .h_full()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_size(px(16.))
                    .child("Harbor")
                    .when(CUSTOM_TITLE_BAR, |title| {
                        title
                            .gap_1()
                            .cursor(CursorStyle::OpenHand)
                            .child(
                                Icon::new(IconName::GripVertical)
                                    .with_size(px(14.))
                                    .text_color(cx.theme().muted_foreground),
                            )
                            .tooltip(|window, cx| {
                                gpui::component::tooltip::Tooltip::new("Drag to move window")
                                    .build(window, cx)
                            })
                    }),
            )
            .child(div().w(px({
                let gap = if self.layout.explorer && !self.layout.right {
                    (self.layout.width - 190.).clamp(12., 154.)
                } else {
                    12.
                };
                if CUSTOM_TITLE_BAR {
                    (gap - 18.).max(0.)
                } else {
                    gap
                }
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
                                .on_click(
                                    cx.listener(|this, _, w, cx| {
                                        this.handle(Event::OpenSql, w, cx)
                                    }),
                                ),
                        )
                    })
                    .when(sql, |group| {
                        group.child(
                            icon_button("save", "Save SQL", IconName::Save)
                                .disabled(self.file_busy)
                                .on_click(cx.listener(|this, _, w, cx| {
                                    this.handle(Event::SaveConsole { save_as: false }, w, cx)
                                })),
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
                .h(TOOLBAR_HEIGHT)
                .pl(TRAFFIC_LIGHT_INSET)
                .bg(gpui::transparent_black())
                .border_b_0()
                .child(bar)
                .into_any_element()
        } else if cfg!(target_os = "linux") {
            let owner = cx.weak_entity();
            TitleBar::new()
                .h(TOOLBAR_HEIGHT)
                .bg(gpui::transparent_black())
                .border_b_0()
                .window_controls(!custom_linux_controls)
                .on_close_window(move |_, window, cx| {
                    let _ =
                        owner.update(cx, |this, cx| this.handle(Event::CloseWindow, window, cx));
                })
                .child(bar.children(right_controls.into_iter().map(control)))
                .into_any_element()
        } else {
            bar.pl_4().flex_none().w_full().into_any_element()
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

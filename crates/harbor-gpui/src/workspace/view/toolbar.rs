use super::*;
impl Workspace {
    fn transaction_bar(&self, conn: &Connection, cx: &Context<Self>) -> impl IntoElement {
        let source = self.active_source();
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
            || !self.current().known
            || policy.restore == Decision::Block;
        let owner = cx.weak_entity();
        let theme = cx.theme();
        let (icon, color) = match state.active {
            Some(true) if state.failed => (IconName::CircleAlert, theme.danger),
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
        let restore_label = if conn.info.engine.capabilities().backup
            == harbor_core::capabilities::BackupFormat::SqliteFile
        {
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
                                    this.database_file(source, database::Operation::Restore, w, cx)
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
                "Begin transaction on this connection",
                IconName::Play,
                TransactionCommand::Begin,
            ))
            .child(
                action(
                    "rollback-transaction",
                    "Roll back changes on this connection",
                    IconName::Undo,
                    TransactionCommand::Rollback,
                )
                .when(state.failed, |button| button.primary()),
            )
            .child(
                action(
                    "commit-transaction",
                    "Commit changes on this connection",
                    IconName::Check,
                    TransactionCommand::Commit,
                )
                .when(state.active == Some(true) && !state.failed, |button| {
                    button.primary()
                }),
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
                .disabled(self.current().connection.is_none()),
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

    pub(super) fn toolbar(&self, window: &Window, cx: &Context<Self>) -> impl IntoElement {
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
            .when_some(self.current().connection.as_ref(), |bar, conn| {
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
}

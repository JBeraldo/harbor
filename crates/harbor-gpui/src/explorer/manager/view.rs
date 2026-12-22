use super::*;
impl Manager {
    fn editing_locked(&self) -> bool {
        self.busy || self.pending.is_some()
    }

    fn field_label(&self, cx: &App, key: &'static str) -> Stateful<Div> {
        div()
            .id(key)
            .text_size(px(12.))
            .font_weight(gpui::FontWeight::MEDIUM)
            .when(self.invalid == Some(key), |label| {
                label
                    .text_color(cx.theme().danger)
                    .anchor_scroll(Some(self.invalid_anchor.clone()))
            })
            .child(
                if key == DATABASE && self.backend == DatabaseBackend::Postgres {
                    "Database (blank uses username)"
                } else {
                    key
                },
            )
    }

    fn field(&self, cx: &App, key: &'static str) -> Div {
        v_flex()
            .flex_none()
            .min_w_0()
            .gap_1()
            .child(self.field_label(cx, key))
            .child(
                Input::new(&self.inputs[key])
                    .aria_label(key)
                    .disabled(self.editing_locked())
                    .when(self.invalid == Some(key), |input| {
                        input.border_color(cx.theme().danger)
                    }),
            )
    }

    fn pair(&self, cx: &App, a: &'static str, b: &'static str) -> Div {
        h_flex()
            .items_start()
            .gap_3()
            .flex_none()
            .child(self.field(cx, a).flex_1())
            .child(self.field(cx, b).flex_1())
    }

    fn switch(
        &self,
        label: &'static str,
        field: fn(&mut Self) -> &mut bool,
        value: bool,
        cx: &Context<Self>,
    ) -> Checkbox {
        Checkbox::new(label)
            .checked(value)
            .label(label)
            .text_size(px(13.))
            .disabled(self.editing_locked())
            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                *field(this) = *checked;
                this.edited(label, cx);
                cx.notify();
            }))
    }

    fn choose_backend(
        &mut self,
        backend: DatabaseBackend,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.backend == backend {
            return;
        }
        for (key, mysql, postgres) in [(PORT, "3306", "5432"), (USER, "root", "postgres")] {
            let (old, new) = match backend {
                DatabaseBackend::Postgres => (mysql, postgres),
                DatabaseBackend::MySql => (postgres, mysql),
                DatabaseBackend::Sqlite => break,
            };
            if self.inputs[key].read(cx).value() == old {
                self.inputs[key].update(cx, |input, cx| input.set_value(new, window, cx));
            }
        }
        self.inputs[PASSWORD].update(cx, |input, cx| input.set_value("", window, cx));
        self.save_pass = false;
        self.compression = false;
        self.backend = backend;
        self.invalid = None;
        self.status.clear();
        cx.notify();
    }

    fn credentials(&self, cx: &Context<Self>) -> impl IntoElement {
        v_flex()
            .flex_none()
            .gap_1()
            .child(self.pair(cx, USER, PASSWORD))
            .child(
                h_flex()
                    .gap_2()
                    .min_h(px(26.))
                    .child(self.switch(
                        "Save typed password",
                        |s| &mut s.save_pass,
                        self.save_pass,
                        cx,
                    ))
                    .when(self.saved_pass, |r| {
                        r.child(div().flex_1())
                            .child(hint(cx, "Password saved"))
                            .child(
                                Button::new("forget")
                                    .small()
                                    .ghost()
                                    .label("Forget password")
                                    .disabled(self.editing_locked() || self.checking)
                                    .on_click(cx.listener(|s, _, w, cx| s.remove(false, w, cx))),
                            )
                    }),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(if DEV_PASSWORDS {
                        cx.theme().warning
                    } else {
                        cx.theme().muted_foreground
                    })
                    .child(if DEV_PASSWORDS {
                        "This development build saves passwords in an unencrypted local file."
                    } else {
                        "Saved passwords use your system keyring."
                    }),
            )
    }

    fn browse_sqlite(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.busy = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let file = rfd::AsyncFileDialog::new()
                .set_title("Open SQLite database")
                .pick_file()
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                cx.notify();
                let Some(file) = file else { return };
                let Some(path) = file.path().to_str() else {
                    return this.fail("Choose a UTF-8 file path.".into(), cx);
                };
                this.inputs[SQLITE_PATH].update(cx, |input, cx| {
                    input.set_value(path.to_owned(), window, cx);
                });
                this.status.clear();
                this.invalid = None;
            });
        })
        .detach();
    }

    fn sqlite_fields(&self, cx: &Context<Self>) -> impl IntoElement {
        let hint = if self.read_only {
            "Choose an existing database file."
        } else {
            "Enter an absolute path to open or create a database, or :memory: for a temporary database."
        };
        v_flex()
            .flex_none()
            .gap_1()
            .child(
                h_flex()
                    .items_end()
                    .gap_2()
                    .child(self.field(cx, SQLITE_PATH).flex_1())
                    .child(
                        Button::new("browse-sqlite")
                            .label("Browse…")
                            .rounded(px(8.))
                            .icon(icon(IconName::FolderOpen))
                            .disabled(self.editing_locked())
                            .on_click(
                                cx.listener(|this, _, window, cx| this.browse_sqlite(window, cx)),
                            ),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(hint),
            )
    }

    fn connection_fields(&self, saved: bool, cx: &Context<Self>) -> impl IntoElement {
        let sqlite = self.backend == DatabaseBackend::Sqlite;
        let mut fields = v_flex().flex_none().gap(px(9.));
        if !saved {
            let engines = [
                ("backend-mysql", DatabaseBackend::MySql),
                ("backend-postgres", DatabaseBackend::Postgres),
                ("backend-sqlite", DatabaseBackend::Sqlite),
            ];
            fields = fields.child(
                ButtonGroup::new("database-type")
                    .disabled(self.editing_locked())
                    .w_full()
                    .children(engines.into_iter().map(|(id, backend)| {
                        let selected = self.backend == backend;
                        Button::new(id)
                            .flex_1()
                            .h(px(30.))
                            .label(backend_name(backend))
                            .selected(selected)
                            .when(selected, |b| {
                                b.bg(cx.theme().list_active).text_color(cx.theme().link)
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.choose_backend(backend, window, cx)
                            }))
                    })),
            );
        }
        if sqlite {
            fields = fields
                .child(self.field(cx, NAME))
                .child(self.sqlite_fields(cx));
        } else {
            fields = fields
                .child(self.pair(cx, NAME, DATABASE))
                .child(
                    h_flex()
                        .gap_3()
                        .child(self.field(cx, HOST).flex_1())
                        .child(self.field(cx, PORT).w(px(112.))),
                )
                .child(self.credentials(cx))
                .child(
                    h_flex()
                        .gap_3()
                        .min_h(px(32.))
                        .child(self.switch("Verified TLS", |s| &mut s.tls, self.tls, cx))
                        .when(self.tls, |r| r.child(self.field(cx, CA).flex_1()))
                        .when(!self.tls, |r| {
                            r.child(
                                hint(cx, "Unencrypted connections are limited to localhost.")
                                    .text_color(cx.theme().warning),
                            )
                        }),
                );
        }
        fields.child(
            h_flex()
                .items_start()
                .gap_3()
                .pt_2()
                .border_t_1()
                .border_color(cx.theme().border)
                .child(
                    self.switch("Production", |s| &mut s.production, self.production, cx)
                        .flex_1()
                        .child(hint(cx, "Confirm writes in the SQL console.")),
                )
                .child(
                    self.switch("Read-only", |s| &mut s.read_only, self.read_only, cx)
                        .flex_1()
                        .child(hint(cx, "Block writes and startup SQL.")),
                ),
        )
    }

    fn advanced_fields(&self, cx: &Context<Self>) -> impl IntoElement {
        let mut fields = v_flex().flex_none().gap_3();
        if self.backend == DatabaseBackend::Sqlite {
            fields = fields.child(self.field(cx, QUERY));
        } else {
            let postgres = self.backend == DatabaseBackend::Postgres;
            fields = fields
                .child(self.pair(cx, QUERY, TIMEOUT))
                .child(if postgres {
                    self.field(cx, KEEPALIVE)
                } else {
                    self.pair(cx, WRITE, KEEPALIVE)
                })
                .child(v_flex().gap_1().child(self.field(cx, SOCKET)).child(hint(
                    cx,
                    if postgres {
                        "Use the socket directory for a local connection without TCP or TLS."
                    } else {
                        "A local Unix socket bypasses TCP and TLS."
                    },
                )))
                .child(self.pair(cx, CERT, KEY))
                .when(!postgres, |r| {
                    r.child(self.switch(
                        "Enable protocol compression",
                        |s| &mut s.compression,
                        self.compression,
                        cx,
                    ))
                });
        }
        fields.child(
            v_flex()
                .gap_1()
                .child(self.field_label(cx, INIT))
                .child(
                    Textarea::new(&self.init)
                        .aria_label(INIT)
                        .disabled(self.editing_locked()),
                )
                .child(hint(cx, "Runs when each database session opens.")),
        )
    }

    fn form(&self, saved: bool, cx: &Context<Self>) -> impl IntoElement {
        let error_tab = self.invalid.map(advanced_field);
        let tab = |label: &'static str, advanced| {
            Tab::new()
                .label(label)
                .when(error_tab == Some(advanced), |tab| {
                    tab.aria_label(format!("{label}, invalid field"))
                        .suffix(icon(IconName::CircleAlert).text_color(cx.theme().danger))
                })
        };
        let kind = if saved {
            backend_name(self.backend)
        } else {
            "New profile"
        };
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(
                TabBar::new("profile-tabs")
                    .underline()
                    .selected_index(usize::from(self.advanced))
                    .ml_1()
                    .child(tab("Connection", false))
                    .child(tab("Advanced", true))
                    .suffix(hint(cx, kind))
                    .on_click(cx.listener(|this, index: &usize, _, cx| {
                        this.advanced = *index == 1;
                        this.form_scroll.set_offset(Default::default());
                        cx.notify();
                    })),
            )
            .child(
                v_flex()
                    .id("profile-form")
                    .flex_1()
                    .min_h_0()
                    .pt_3()
                    .pb_1()
                    .pl_1()
                    .pr_3()
                    .overflow_y_scroll()
                    .track_scroll(&self.form_scroll)
                    .vertical_scrollbar(&self.form_scroll)
                    .when(self.advanced, |r| r.child(self.advanced_fields(cx)))
                    .when(!self.advanced, |r| {
                        r.child(self.connection_fields(saved, cx))
                    }),
            )
    }

    fn profile_row(&self, index: usize, profile: &ConnectionProfile, cx: &Context<Self>) -> Button {
        let selected = profile.id == self.id;
        let (symbol, address) = if profile.backend == DatabaseBackend::Sqlite {
            (IconName::Database, profile.sqlite_path.clone())
        } else {
            (
                IconName::Server,
                format!("{}@{}:{}", profile.username, profile.host, profile.port),
            )
        };
        let mut detail = format!(
            "{} · {} · {address}",
            profile.name,
            backend_name(profile.backend)
        );
        if profile.production {
            detail.push_str(" · Production");
        }
        let tint = if selected {
            cx.theme().link
        } else {
            cx.theme().muted_foreground
        };
        Button::new(("profile", index))
            .ghost()
            .w_full()
            .h(px(52.))
            .px_2()
            .rounded(px(8.))
            .disabled(self.editing_locked())
            .aria_selected(selected)
            .accessibility_label(detail.clone())
            .tooltip(detail)
            .when(selected, |s| s.bg(cx.theme().list_active))
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(icon(symbol).with_size(px(16.)).text_color(tint))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .truncate()
                                    .child(profile.name.clone()),
                            )
                            .child(hint(cx, address).truncate()),
                    )
                    .when(profile.production, |r| {
                        r.child(icon(IconName::CircleAlert).text_color(cx.theme().warning))
                    }),
            )
            .on_click(cx.listener(move |this, _, w, cx| this.request(Action::Select(index), w, cx)))
    }

    fn profiles(&self, cx: &Context<Self>) -> impl IntoElement {
        v_flex()
            .w(px(220.))
            .h_full()
            .p_2()
            .gap_2()
            .rounded(px(10.))
            .bg(cx.theme().sidebar)
            .child(
                h_flex()
                    .px_2()
                    .h(px(24.))
                    .justify_between()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("Saved connections"),
                    )
                    .child(hint(cx, self.profiles.len().to_string())),
            )
            .child(
                v_flex()
                    .id("profile-list")
                    .flex_1()
                    .min_h_0()
                    .gap_1()
                    .when(self.profiles.is_empty() && !self.busy, |r| {
                        r.child(
                            v_flex()
                                .items_center()
                                .justify_center()
                                .gap_2()
                                .flex_1()
                                .text_color(cx.theme().muted_foreground)
                                .child(icon(IconName::Database).with_size(px(24.)))
                                .child(hint(cx, "No saved connections")),
                        )
                    })
                    .children(
                        self.profiles
                            .iter()
                            .enumerate()
                            .map(|(i, p)| self.profile_row(i, p, cx)),
                    )
                    .overflow_y_scroll()
                    .track_scroll(&self.profile_scroll)
                    .vertical_scrollbar(&self.profile_scroll),
            )
            .child(
                Button::new("new-profile")
                    .h(px(32.))
                    .label("New connection")
                    .icon(icon(IconName::Plus))
                    .rounded(px(8.))
                    .disabled(self.editing_locked())
                    .on_click(cx.listener(|this, _, w, cx| this.request(Action::New, w, cx))),
            )
    }

    fn feedback(&self, cx: &Context<Self>) -> Option<Div> {
        let (message, color, symbol) = match self.status.as_str() {
            "" if self.checking => (
                "Checking for a saved password…",
                cx.theme().link,
                IconName::Clock,
            ),
            "" if !self.can_connect(cx) => (
                "Finish the current edit before connecting.",
                cx.theme().warning,
                IconName::CircleAlert,
            ),
            "" => return None,
            message if self.failed => (message, cx.theme().danger, IconName::CircleAlert),
            message if self.busy => (message, cx.theme().link, IconName::Clock),
            message => (message, cx.theme().success, IconName::CircleCheck),
        };
        Some(
            h_flex()
                .flex_none()
                .gap_2()
                .rounded(px(8.))
                .bg(color.opacity(0.08))
                .text_color(color)
                .px_3()
                .py_2()
                .child(icon(symbol))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .max_h(px(58.))
                        .child(message.to_owned())
                        .overflow_y_scrollbar(),
                ),
        )
    }

    fn footer(&self, saved: bool, cx: &Context<Self>) -> Div {
        let row = dialog_footer(cx).flex_none();
        if let Some(pending) = &self.pending {
            let deleting = matches!(pending, Action::Delete);
            return row
                .child(icon(IconName::CircleAlert).text_color(cx.theme().danger))
                .child(div().flex_1().child(
                    if deleting && self.backend == DatabaseBackend::Sqlite {
                        "Delete this profile? The SQLite database file will be kept."
                    } else if deleting {
                        "Delete this profile and its saved password?"
                    } else {
                        "Discard unsaved connection changes?"
                    },
                ))
                .child(
                    dialog_action("keep", if deleting { "Cancel" } else { "Keep editing" })
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.pending = None;
                            cx.notify();
                        })),
                )
                .child(
                    dialog_action(
                        "confirm",
                        if deleting {
                            "Delete profile"
                        } else {
                            "Discard"
                        },
                    )
                    .danger()
                    .on_click(cx.listener(|s, _, w, cx| {
                        if let Some(action) = s.pending.take() {
                            s.act(action, w, cx)
                        }
                    })),
                );
        }
        row.when(saved, |r| {
            r.child(
                dialog_action("delete", "Delete profile…")
                    .ghost()
                    .icon(icon(IconName::Trash))
                    .disabled(self.busy)
                    .on_click(cx.listener(|s, _, w, cx| s.request(Action::Delete, w, cx))),
            )
        })
        .child(div().flex_1())
        .child(
            dialog_action("cancel", "Cancel")
                .ghost()
                .disabled(self.busy)
                .on_click(cx.listener(|s, _, w, cx| s.request_close(w, cx))),
        )
        .child(
            dialog_action("save", "Save profile")
                .disabled(self.busy || self.checking)
                .on_click(cx.listener(|s, _, w, cx| s.submit(false, w, cx))),
        )
        .child(
            dialog_action("connect", "Save and connect")
                .primary()
                .disabled(self.busy || self.checking || !self.can_connect(cx))
                .on_click(cx.listener(|s, _, w, cx| s.submit(true, w, cx))),
        )
    }
}

fn backend_name(backend: DatabaseBackend) -> &'static str {
    match backend {
        DatabaseBackend::MySql => "MySQL / MariaDB",
        DatabaseBackend::Postgres => "PostgreSQL",
        DatabaseBackend::Sqlite => "SQLite",
    }
}

impl Render for Manager {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let saved = self.profiles.iter().any(|p| p.id == self.id);
        v_flex()
            .h((w.viewport_size().height - px(135.)).min(px(552.)))
            .gap_3()
            .text_size(px(13.))
            .child(
                h_flex()
                    .items_start()
                    .flex_1()
                    .min_h_0()
                    .gap_4()
                    .child(self.profiles(cx))
                    .child(self.form(saved, cx)),
            )
            .when(self.pending.is_none(), |r| r.children(self.feedback(cx)))
            .child(self.footer(saved, cx))
    }
}

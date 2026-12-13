use super::*;
use gpui_kit::component::ActiveTheme;
use gpui_kit::{
    Animation, AnimationExt, IntoElement,
    component::{
        Disableable, Sizable,
        button::{Button, ButtonVariants},
        h_flex,
        input::Input,
        v_flex,
    },
    div,
    prelude::*,
    px,
};

impl Console {
    pub(super) fn history_store() -> QueryHistoryStore {
        let dir = config_dir();
        QueryHistoryStore::with_legacy(
            dir.join("query-history.json"),
            dir.with_file_name("com.example.mysql-client")
                .join("query-history.json"),
        )
    }

    pub(crate) fn toggle_panel(
        &mut self,
        panel: Panel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.library_busy {
            return;
        }
        self.search
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.panel = if self.panel == Some(panel) {
            None
        } else {
            Some(panel)
        };
        cx.emit(Event::Changed);
        match self.panel {
            Some(Panel::History) => self.load_history(false, cx),
            Some(Panel::Saved) => self.update_saved(Operation::List, window, cx),
            _ => {}
        }
        cx.notify();
    }

    fn clear_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy() || self.locked || self.library_busy {
            return;
        }
        let answer = window.prompt(
            PromptLevel::Warning,
            "Clear saved query history?",
            Some("This removes all recent SQL from this device."),
            &["Cancel", "Clear"],
            cx,
        );
        self.confirming = true;
        cx.emit(Event::Changed);
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let clear = matches!(answer.await, Ok(1));
            let _ = this.update_in(cx, |this, window, cx| {
                this.confirming = false;
                if clear {
                    this.search
                        .update(cx, |input, cx| input.set_value("", window, cx));
                    this.load_history(true, cx);
                }
                cx.emit(Event::Changed);
                cx.notify();
            });
        })
        .detach();
    }

    fn load_history(&mut self, clear: bool, cx: &mut Context<Self>) {
        if self.library_busy {
            return;
        }
        self.library_busy = true;
        self.warning = None;
        let store = self.history_store.clone();
        let task = cx.background_spawn(async move {
            if clear {
                store.clear()?;
            }
            store.list()
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.library_busy = false;
                match result {
                    Ok(history) => {
                        this.history = history;
                        if clear {
                            cx.emit(Event::Message("Query history cleared".into()));
                        }
                    }
                    Err(e) => this.warn(format!("Could not access query history: {e}"), cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(connection) = &self.connection else {
            return;
        };
        let name = self.save_name.read(cx).value().trim().to_owned();
        let query = self.editor.read(cx).value().to_string();
        if name.is_empty() || query.trim().is_empty() {
            return;
        }
        let entry = SavedQuery {
            id: Uuid::new_v4().to_string(),
            name,
            query,
            profile_id: connection.profile_id.clone(),
            connection_name: connection.info.profile_name.clone(),
            database: connection.database.clone(),
        };
        self.update_saved(Operation::Save { entry }, window, cx);
    }

    fn update_saved(&mut self, operation: Operation, window: &mut Window, cx: &mut Context<Self>) {
        if self.library_busy {
            return;
        }
        self.library_busy = true;
        self.warning = None;
        let saving = matches!(operation, Operation::Save { .. });
        let task = cx.background_spawn(async move {
            saved_queries::update(
                &config_dir().join("saved-queries.json"),
                Vec::new(),
                operation,
            )
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.library_busy = false;
                match result {
                    Ok(saved) => {
                        this.saved = saved;
                        if saving {
                            this.save_name
                                .update(cx, |input, cx| input.set_value("", window, cx));
                        }
                    }
                    Err(e) => this.warn(format!("Could not access saved queries: {e}"), cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn library(&self, panel: Panel, cx: &Context<Self>) -> impl IntoElement + use<> {
        let history = panel == Panel::History;
        let search = self.search.read(cx).value().trim().to_lowercase();
        let mut list = v_flex()
            .id("sql-entries")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        let mut found = false;
        if history {
            for (i, query) in self
                .history
                .iter()
                .enumerate()
                .filter(|(_, q)| q.to_lowercase().contains(&search))
            {
                found = true;
                let sql = query.clone();
                list = list.child(
                    div()
                        .id(("history-item", i))
                        .px_2()
                        .py_1()
                        .rounded(px(8.))
                        .cursor_pointer()
                        .hover(|d| d.bg(cx.theme().list_hover))
                        .child(query.chars().take(400).collect::<String>())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.editor.update(cx, |editor, cx| {
                                editor.replace_all(sql.clone(), window, cx);
                                editor.focus(window, cx);
                            });
                            this.panel = None;
                            cx.emit(Event::Changed);
                            cx.notify();
                        })),
                );
            }
        } else {
            for (i, entry) in self.saved.iter().enumerate().filter(|(_, e)| {
                e.name.to_lowercase().contains(&search) || e.query.to_lowercase().contains(&search)
            }) {
                found = true;
                let entry = entry.clone();
                let id = entry.id.clone();
                list = list.child(
                    h_flex()
                        .w_full()
                        .gap_1()
                        .child(
                            v_flex()
                                .id(("saved-query", i))
                                .min_w_0()
                                .flex_1()
                                .p_1()
                                .rounded(px(8.))
                                .cursor_pointer()
                                .hover(|d| d.bg(cx.theme().list_hover))
                                .child(div().truncate().child(entry.name.clone()))
                                .child(
                                    div()
                                        .truncate()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(format!(
                                            "{} / {}",
                                            entry.connection_name,
                                            entry.database.as_deref().unwrap_or("No database")
                                        )),
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if this.busy() || this.locked {
                                        return;
                                    }
                                    this.panel = None;
                                    cx.emit(Event::Changed);
                                    cx.emit(Event::OpenSaved {
                                        sql: entry.query.clone(),
                                        profile_id: entry.profile_id.clone(),
                                        database: entry.database.clone(),
                                        name: entry.name.clone(),
                                    });
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new(("delete-saved", i))
                                .small()
                                .ghost()
                                .label("Delete")
                                .disabled(self.library_busy)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.update_saved(
                                        Operation::Delete { id: id.clone() },
                                        window,
                                        cx,
                                    );
                                })),
                        ),
                );
            }
        }
        if self.library_busy {
            list = list.child("Loading…");
        } else if !found {
            list = list.child(div().p_2().text_color(cx.theme().muted_foreground).child(
                if !search.is_empty() {
                    "No matching queries."
                } else if history {
                    "Queries you run will be saved here on this device."
                } else {
                    "No saved queries yet."
                },
            ));
        }
        v_flex()
            .h_full()
            .w(px(312.))
            .max_w(gpui::relative(0.52))
            .flex_shrink_0()
            .gap_2()
            .p_3()
            .text_xs()
            .rounded(px(14.))
            .bg(cx.theme().foreground.opacity(0.045))
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(14.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(if history {
                                "Query history"
                            } else {
                                "Saved queries"
                            }),
                    )
                    .when(history, |d| {
                        d.child(
                            Button::new("clear-history")
                                .small()
                                .ghost()
                                .label("Clear")
                                .disabled(
                                    self.busy()
                                        || self.library_busy
                                        || self.history.is_empty() && self.warning.is_none(),
                                )
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.clear_history(window, cx)
                                })),
                        )
                    })
                    .child(
                        Button::new("close-library")
                            .small()
                            .ghost()
                            .icon(gpui::component::Icon::new(gpui::assets::IconName::X))
                            .accessibility_label("Close library")
                            .tooltip("Close library")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.panel = None;
                                cx.emit(Event::Changed);
                                cx.notify();
                            })),
                    ),
            )
            .when(!history, |d| {
                d.child(
                    Input::new(&self.save_name)
                        .small()
                        .aria_label("Name for saved query"),
                )
                .child(
                    Button::new("save-current")
                        .small()
                        .label("Save current query")
                        .disabled(
                            self.connection.is_none()
                                || self.library_busy
                                || self.save_name.read(cx).value().trim().is_empty()
                                || self.editor.read(cx).value().trim().is_empty(),
                        )
                        .on_click(cx.listener(|this, _, window, cx| this.save_query(window, cx))),
                )
            })
            .child(
                Input::new(&self.search)
                    .small()
                    .aria_label("Search saved queries"),
            )
            .child(list)
            .child(
                div()
                    .text_color(cx.theme().muted_foreground)
                    .child("Stored locally. SQL may include literal values."),
            )
            .with_animation(
                if history {
                    "history-entrance"
                } else {
                    "saved-entrance"
                },
                Animation::new(std::time::Duration::from_millis(150))
                    .with_easing(gpui::ease_out_quint()),
                |panel, progress| panel.opacity(progress),
            )
    }
}

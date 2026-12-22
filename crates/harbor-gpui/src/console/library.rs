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
        cx.emit(Event::ActivityChanged);
        match self.panel {
            Some(Panel::History) => self.load_history(false, cx),
            None => {}
        }
        cx.notify();
    }

    fn clear_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy() || self.locked || self.library_busy {
            return;
        }
        let answer = crate::components::confirm(
            window,
            "Clear saved query history?",
            Some("This removes all recent SQL from this device."),
            "Clear",
            cx,
        );
        self.confirming = true;
        cx.emit(Event::ActivityChanged);
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let clear = answer.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.confirming = false;
                if clear {
                    this.search
                        .update(cx, |input, cx| input.set_value("", window, cx));
                    this.load_history(true, cx);
                }
                cx.emit(Event::ActivityChanged);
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

    fn apply_history(
        &mut self,
        sql: String,
        replace_all: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editor.update(cx, |editor, cx| {
            if replace_all {
                editor.replace_all(sql, window, cx);
            } else {
                editor.replace(sql, window, cx);
            }
            editor.focus(window, cx);
        });
        self.panel = None;
        cx.emit(Event::ActivityChanged);
        cx.notify();
    }

    pub(super) fn library(&self, _panel: Panel, cx: &Context<Self>) -> impl IntoElement + use<> {
        let search = self.search.read(cx).value().trim().to_lowercase();
        let mut list = v_flex()
            .id("sql-entries")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        let mut found = false;
        for (i, query) in self
            .history
            .iter()
            .enumerate()
            .filter(|(_, q)| q.to_lowercase().contains(&search))
        {
            found = true;
            let insert = query.clone();
            let replace = query.clone();
            let new_tab = query.clone();
            list = list.child(
                v_flex()
                    .px_2()
                    .py_1()
                    .gap_1()
                    .rounded(px(8.))
                    .hover(|d| d.bg(cx.theme().list_hover))
                    .child(query.chars().take(400).collect::<String>())
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                Button::new(("history-insert", i))
                                    .small()
                                    .ghost()
                                    .label("Insert")
                                    .tooltip("Insert at cursor or replace selection")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.apply_history(insert.clone(), false, window, cx);
                                    })),
                            )
                            .child(
                                Button::new(("history-item", i))
                                    .small()
                                    .ghost()
                                    .label("Replace")
                                    .tooltip("Replace the entire editor")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.apply_history(replace.clone(), true, window, cx);
                                    })),
                            )
                            .child(
                                Button::new(("history-new", i))
                                    .small()
                                    .ghost()
                                    .label("New tab")
                                    .tooltip("Open on this connection")
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        cx.emit(Event::NewConsole(new_tab.clone()));
                                    })),
                            ),
                    ),
            );
        }
        if self.library_busy {
            list = list.child("Loading…");
        } else if !found {
            list = list.child(div().p_2().text_color(cx.theme().muted_foreground).child(
                if !search.is_empty() {
                    "No matching queries."
                } else {
                    "Queries you run will be saved here on this device."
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
                            .child("Query history"),
                    )
                    .child(
                        Button::new("clear-history")
                            .small()
                            .ghost()
                            .label("Clear")
                            .disabled(
                                self.busy()
                                    || self.library_busy
                                    || self.history.is_empty() && self.warning.is_none(),
                            )
                            .on_click(
                                cx.listener(|this, _, window, cx| this.clear_history(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("close-library")
                            .small()
                            .ghost()
                            .icon(gpui::component::Icon::new(gpui::assets::IconName::X))
                            .accessibility_label("Close library")
                            .tooltip("Close library")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.panel = None;
                                cx.emit(Event::ActivityChanged);
                                cx.notify();
                            })),
                    ),
            )
            .child(
                Input::new(&self.search)
                    .small()
                    .aria_label("Search query history"),
            )
            .child(list)
            .child(
                div()
                    .text_color(cx.theme().muted_foreground)
                    .child("Stored locally. SQL may include literal values."),
            )
            .with_animation(
                "history-entrance",
                Animation::new(std::time::Duration::from_millis(150))
                    .with_easing(gpui::ease_out_quint()),
                |panel, progress| panel.opacity(progress),
            )
    }
}

#[cfg(test)]
#[gpui_kit::test]
fn history_edits_preserve_surrounding_sql(cx: &mut gpui_kit::TestAppContext) {
    use gpui_kit::base::Root;
    cx.update(crate::init);
    cx.add_window(|window, cx| {
        let view = cx.new(|cx| Console::new("SELECT 1;".into(), None, window, cx));
        view.update(cx, |this, cx| {
            this.editor
                .update(cx, |e, cx| e.set_selected_range(7..8, cx));
            this.apply_history("42".into(), false, window, cx);
            assert_eq!(this.editor.read(cx).value().to_string(), "SELECT 42;");
            this.editor
                .update(cx, |e, cx| e.set_selected_range(9..9, cx));
            this.apply_history(" AS answer".into(), false, window, cx);
            assert_eq!(
                this.editor.read(cx).value().to_string(),
                "SELECT 42 AS answer;"
            );
            this.apply_history("SELECT 2".into(), true, window, cx);
            assert_eq!(this.editor.read(cx).value().to_string(), "SELECT 2");
        });
        Root::new(view, window, cx)
    });
}

use super::*;
use gpui_kit::component::ActiveTheme;
use gpui_kit::{
    CursorStyle, IntoElement, MouseButton, Render,
    assets::IconName,
    component::{
        Disableable, Icon, Selectable, Sizable,
        button::{Button, ButtonVariants},
        checkbox::Checkbox,
        h_flex,
        input::Editor,
        menu::{DropdownMenu, PopupMenuItem},
        v_flex,
    },
    div,
    prelude::*,
    px, relative,
};

use crate::components::{action_menu, choice_menu, labeled_action as tool, small_icon};

impl Console {
    fn toolbar(&self, cx: &Context<Self>) -> impl IntoElement {
        let busy = self.busy() || self.locked;
        let locked = busy
            || self
                .connection
                .as_ref()
                .is_none_or(|c| c.session.disconnected());
        let connection = self.connection.as_ref();
        let connected = connection.is_some();
        let can_switch = connection.is_some_and(|c| c.info.engine.capabilities().switch_database);
        let owner = cx.weak_entity();
        let db = connection
            .and_then(|c| c.database.clone())
            .unwrap_or_else(|| "Select database".into());
        let select = tool("select-db", db, IconName::ChevronDown)
            .disabled(locked || !can_switch)
            .dropdown_menu(move |menu, _, cx| {
                let mut menu = choice_menu(menu).accessibility_label("Select database");
                let Some(view) = owner.upgrade() else {
                    return menu;
                };
                let Some(connection) = &view.read(cx).connection else {
                    return menu;
                };
                for database in &connection.info.databases {
                    let name = database.clone();
                    let console = owner.clone();
                    menu = menu.item(
                        PopupMenuItem::new(database.clone())
                            .checked(connection.database.as_ref() == Some(database))
                            .on_click(move |_, _, cx| {
                                let _ = console.update(cx, |_, cx| {
                                    cx.emit(Event::SelectDatabase(name.clone()))
                                });
                            }),
                    );
                }
                menu
            });
        h_flex()
            .id("console-actions")
            .flex_none()
            .h(px(52.))
            .px_4()
            .gap_2()
            .overflow_x_scroll()
            .child(
                tool("run-sql", "Run", IconName::Play)
                    .primary()
                    .px_4()
                    .disabled(locked)
                    .tooltip(if cfg!(target_os = "macos") {
                        "Run selection or document (⌘ Return)"
                    } else {
                        "Run selection or document (Ctrl+Enter)"
                    })
                    .on_click(
                        cx.listener(|this, _, window, cx| this.request_run(false, window, cx)),
                    ),
            )
            .when(self.running.is_some(), |d| {
                d.child(
                    tool(
                        "cancel-query",
                        if self.cancelling {
                            "Cancelling…"
                        } else {
                            "Cancel query"
                        },
                        IconName::X,
                    )
                    .disabled(self.cancelling)
                    .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
                )
            })
            .child(
                tool("format", "Format", IconName::WandSparkles)
                    .tooltip("Format selection or document")
                    .on_click(cx.listener(|this, _, window, cx| this.format_sql(window, cx))),
            )
            .child(
                tool("explain", "Explain", IconName::ListFilter)
                    .disabled(locked)
                    .on_click(
                        cx.listener(|this, _, window, cx| this.request_run(true, window, cx)),
                    ),
            )
            .child(
                Button::new("console-more-actions")
                    .small()
                    .ghost()
                    .icon(Icon::new(IconName::Ellipsis))
                    .tooltip("Console actions")
                    .accessibility_label("Console actions")
                    .dropdown_menu({
                        let owner = cx.weak_entity();
                        move |menu, _, _| {
                            let save = owner.clone();
                            let rename = owner.clone();
                            let mut menu = action_menu(menu).accessibility_label("Console actions");
                            if connected {
                                for (label, icon, ext) in [
                                    ("Run SELECT to CSV…", IconName::FileSpreadsheet, "csv"),
                                    ("Run SELECT to JSON…", IconName::FileBraces, "json"),
                                    (
                                        "Run SELECT to SQL (query_result)…",
                                        IconName::FileCode,
                                        "sql",
                                    ),
                                ] {
                                    let target = owner.clone();
                                    menu = menu.item(
                                        PopupMenuItem::new(label)
                                            .icon(icon)
                                            .disabled(locked)
                                            .on_click(move |_, _, cx| {
                                                let _ = target
                                                    .update(cx, |this, cx| this.stream(ext, cx));
                                            }),
                                    );
                                }
                                menu = menu.separator();
                            }
                            menu.item(
                                PopupMenuItem::new("Save as…")
                                    .icon(IconName::Save)
                                    .action(Box::new(crate::workspace::SaveAs))
                                    .on_click(move |_, _, cx| {
                                        let _ = save.update(cx, |_, cx| {
                                            cx.emit(Event::SaveConsole { save_as: true })
                                        });
                                    }),
                            )
                            .item(
                                PopupMenuItem::new("Rename console…")
                                    .icon(IconName::Pencil)
                                    .on_click(move |_, _, cx| {
                                        let _ = rename
                                            .update(cx, |_, cx| cx.emit(Event::RenameConsole));
                                    }),
                            )
                        }
                    }),
            )
            .child(div().flex_1())
            .when(connection.is_some(), |bar| bar.child(select))
            .child(
                tool(
                    "connection",
                    connection
                        .map(|c| c.info.profile_name.clone())
                        .unwrap_or_else(|| "Connect…".into()),
                    IconName::Database,
                )
                .disabled(busy)
                .on_click(cx.listener(|_, _, _, cx| cx.emit(Event::Manage))),
            )
    }

    fn welcome(&self, cx: &Context<Self>) -> impl IntoElement {
        v_flex()
            .absolute()
            .inset_0()
            .items_center()
            .justify_center()
            .gap_2()
            .pb(px(24.))
            .child(
                div()
                    .mb_2()
                    .size(px(78.))
                    .rounded(px(20.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(gpui::linear_gradient(
                        155.,
                        gpui::linear_color_stop(cx.theme().ring, 0.),
                        gpui::linear_color_stop(cx.theme().primary_active, 1.),
                    ))
                    .border_1()
                    .border_color(gpui::white().opacity(0.32))
                    .shadow_md()
                    .child(
                        Icon::new(IconName::Database)
                            .with_size(px(70.))
                            .text_color(gpui::white()),
                    ),
            )
            .child(
                div()
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_size(px(24.))
                    .child("SQL Console"),
            )
            .child(
                div()
                    .text_size(px(14.))
                    .text_color(cx.theme().muted_foreground)
                    .child("Connect to run queries or write SQL offline."),
            )
            .child(
                h_flex()
                    .mt_3()
                    .gap_2()
                    .child(
                        Button::new("welcome-connect")
                            .primary()
                            .rounded(px(16.))
                            .px_4()
                            .label("Connect…")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Event::Manage))),
                    )
                    .child(
                        Button::new("welcome-write")
                            .rounded(px(16.))
                            .px_4()
                            .label("Write SQL")
                            .on_click(cx.listener(|this, _, w, cx| this.start_writing(w, cx))),
                    ),
            )
    }

    fn messages(&self, cx: &App) -> impl IntoElement {
        let panel = v_flex()
            .id("execution")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_3()
            .gap_2()
            .text_xs();
        if let Some(run) = &self.execution {
            panel
                .child(
                    div()
                        .text_color(cx.theme().muted_foreground)
                        .child(format!("{}  ·  {}", run.started, run.context)),
                )
                .child(
                    div()
                        .font_family(if cfg!(target_os = "macos") {
                            "Menlo"
                        } else {
                            "monospace"
                        })
                        .child(run.sql.clone()),
                )
                .child(
                    div()
                        .text_color(if run.failed {
                            cx.theme().danger
                        } else if self.running.is_some() {
                            cx.theme().link
                        } else {
                            cx.theme().success
                        })
                        .child(run.message.clone()),
                )
                .when_some(run.duration, |d, ms| d.child(format!("{ms} ms")))
        } else {
            panel
                .justify_center()
                .items_center()
                .text_color(cx.theme().muted_foreground)
                .child("No output yet")
                .child("Run a query to see its output and results.")
        }
    }

    fn output(&self, window: &Window, cx: &Context<Self>) -> impl IntoElement {
        let mut tabs = h_flex()
            .id("result-tabs")
            .flex_1()
            .min_w_0()
            .overflow_x_scroll()
            .gap_1()
            .child(
                tool(
                    "messages",
                    if self.execution.as_ref().is_some_and(|e| e.failed) {
                        "Output •"
                    } else {
                        "Output"
                    },
                    IconName::Terminal,
                )
                .selected(!self.show_grid)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.show_grid = false;
                    cx.notify();
                })),
            );
        if let Some(result) = &self.results {
            for (i, set) in result
                .sets
                .iter()
                .enumerate()
                .filter(|(_, set)| !set.columns.is_empty())
            {
                let label = if result.previous {
                    "Previous result"
                } else {
                    "Result"
                };
                let n = if result.sets.len() > 1 {
                    format!(" {}", i + 1)
                } else {
                    String::new()
                };
                tabs = tabs.child(
                    Button::new(("result", i))
                        .small()
                        .ghost()
                        .icon(Icon::new(IconName::Table2))
                        .label(format!("{label}{n}  {}", set.rows.len()))
                        .selected(self.show_grid && result.index == i)
                        .on_click(cx.listener(move |this, _, w, cx| this.choose_result(i, w, cx))),
                );
            }
        }
        let max_height = (f32::from(window.viewport_size().height) - 290.).max(160.);
        let separator = div()
            .id("resize-results")
            .track_focus(&self.resize_focus)
            .tab_stop(true)
            .h(px(4.))
            .flex_none()
            .border_t_1()
            .border_color(cx.theme().border.opacity(0.6))
            .cursor(CursorStyle::ResizeRow)
            .hover(|d| d.bg(cx.theme().ring))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                    this.resize_focus.focus(window, cx);
                    this.resize = Some((
                        f32::from(event.position.y),
                        this.output_height.min(max_height),
                    ));
                }),
            )
            .on_key_down(cx.listener(move |this, event: &gpui::KeyDownEvent, _, cx| {
                let delta = match event.keystroke.key.as_str() {
                    "up" => 16.,
                    "down" => -16.,
                    _ => return,
                };
                this.output_height = (this.output_height + delta).clamp(160., max_height);
                cx.emit(Event::OutputLayout(true, this.output_height));
                cx.notify();
            }));
        let panel = v_flex()
            .h(px(self.output_height.min(max_height)))
            .flex_none()
            .min_w_0()
            .overflow_hidden()
            .child(separator)
            .child(
                h_flex()
                    .px_2()
                    .py_1()
                    .gap_2()
                    .flex_none()
                    .bg(cx.theme().title_bar.opacity(0.62))
                    .text_xs()
                    .child(tabs)
                    .child(
                        small_icon("hide-output", "Hide Database Output", IconName::Minus)
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_output(cx))),
                    ),
            );
        let Some(result) = self.results.as_ref().filter(|_| self.show_grid) else {
            return panel.child(self.messages(cx));
        };
        let data = &result.sets[result.index];
        let elapsed = self
            .execution
            .as_ref()
            .filter(|_| !result.previous)
            .and_then(|e| e.duration)
            .map(|ms| format!("  ·  {ms} ms"))
            .unwrap_or_default();
        let count = if data.rows.is_empty() && !data.truncated {
            "Query completed successfully. No rows returned.".into()
        } else {
            format!(
                "{} rows{}",
                data.rows.len(),
                if data.truncated {
                    " · preview limited"
                } else {
                    ""
                }
            )
        };
        let grid = v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .child(
                h_flex()
                    .id("result-context")
                    .overflow_x_scroll()
                    .flex_none()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(result.context.clone()),
                    )
                    .child(
                        Checkbox::new("protect-csv")
                            .small()
                            .checked(self.spreadsheet_safe)
                            .label("Protect spreadsheet formulas")
                            .disabled(self.exporting)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.spreadsheet_safe = *checked;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("export-result")
                            .small()
                            .ghost()
                            .disabled(
                                self.exporting
                                    || result.files.get(result.index).is_none_or(Option::is_none),
                            )
                            .label(
                                if result.files.get(result.index).is_none_or(Option::is_none) {
                                    "Full export unavailable · 64 MiB cache limit"
                                } else if self.exporting {
                                    "Exporting…"
                                } else {
                                    "Export CSV"
                                },
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.export(cx))),
                    )
                    .child(
                        crate::components::action_icon(
                            "clear-results",
                            "Clear results and cached exports",
                            IconName::X,
                        )
                        .disabled(self.busy())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.results = None;
                            this.inspector = None;
                            this.show_grid = false;
                            cx.notify();
                        })),
                    ),
            )
            .child(div().flex_1().min_h_0().child(result.grid.clone()))
            .child(
                div()
                    .px_2()
                    .py_1()
                    .flex_none()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(format!("{count}{elapsed}  ·  Read-only result")),
            );
        let mut body = h_flex().flex_1().min_h_0().overflow_hidden();
        let inspector = |view: &Entity<Inspector>| {
            div()
                .w(px(315.))
                .max_w(relative(0.45))
                .flex_none()
                .h_full()
                .child(view.clone())
        };
        if self.dock_right
            && let Some(view) = &self.inspector
        {
            body = body.child(inspector(view));
        }
        body = body.child(grid);
        if !self.dock_right
            && let Some(view) = &self.inspector
        {
            body = body.child(inspector(view));
        }
        panel.child(body)
    }
}

impl Render for Console {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let welcome = self.welcome && !self.show_output && self.panel.is_none();
        let editor = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .relative()
            .child(
                div().size_full().when(welcome, |d| d.opacity(0.)).child(
                    Editor::new(&self.editor)
                        .h(relative(1.))
                        .appearance(false)
                        .gutter_style(
                            gpui_kit::component::input::GutterStyle::default()
                                .with_line_number_color(cx.theme().muted_foreground)
                                .with_active_line_number_color(cx.theme().foreground),
                        )
                        .bordered(false)
                        .aria_label("SQL editor"),
                ),
            )
            .when(welcome, |d| d.child(self.welcome(cx)));
        v_flex()
            .id("console")
            .key_context("HarborConsole")
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .on_action(cx.listener(|this, _: &RunSql, w, cx| this.request_run(false, w, cx)))
            .on_action(cx.listener(|this, _: &FormatSql, w, cx| this.format_sql(w, cx)))
            .on_action(
                cx.listener(|this, _: &ShowHistory, w, cx| {
                    this.toggle_panel(Panel::History, w, cx)
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &gpui::MouseMoveEvent, window, cx| {
                if let Some((start, height)) = this.resize {
                    if ev.pressed_button != Some(MouseButton::Left) {
                        this.resize = None;
                        return;
                    }
                    let max = (f32::from(window.viewport_size().height) - 290.).max(160.);
                    this.output_height =
                        (height + start - f32::from(ev.position.y)).clamp(160., max);
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.resize.take().is_some() {
                        cx.emit(Event::OutputLayout(true, this.output_height));
                    }
                }),
            )
            .when(!welcome, |d| d.child(self.toolbar(cx)))
            .when_some(self.warning.clone(), |d, message| {
                d.child(
                    h_flex()
                        .flex_none()
                        .px_2()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .text_xs()
                                .text_color(cx.theme().danger)
                                .child(message),
                        )
                        .child(
                            Button::new("dismiss")
                                .small()
                                .ghost()
                                .label("Dismiss")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.warning = None;
                                    cx.notify();
                                })),
                        ),
                )
            })
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(editor)
                    .when_some(self.panel, |d, panel| d.child(self.library(panel, cx))),
            )
            .when(self.show_output, |d| d.child(self.output(window, cx)))
    }
}

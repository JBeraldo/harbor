use crate::components::action_icon;
use gpui_kit::{
    AppContext, ClipboardItem, Context, Entity, EventEmitter, IntoElement, Window,
    component::{
        Selectable, Sizable,
        button::{Button, ButtonVariants},
        h_flex,
        input::{Textarea, TextareaState},
        v_flex,
    },
    div,
    prelude::*,
    px, relative,
};
use gpui_kit::{assets::IconName, component::ActiveTheme};
use serde_json::Value;
use std::collections::HashMap;

pub struct CloseInspector;
pub struct EditInspector;

#[derive(PartialEq, Eq, Clone, Copy)]
enum View {
    Tree,
    Formatted,
    Raw,
}

pub struct Inspector {
    column: String,
    raw: String,
    text: Entity<TextareaState>,
    document: Option<Value>,
    warning: Option<String>,
    view: View,
    expanded: HashMap<String, usize>,
    copied: bool,
    editable: bool,
}

impl EventEmitter<CloseInspector> for Inspector {}
impl EventEmitter<EditInspector> for Inspector {}

pub fn json_container(value: &str) -> bool {
    value.trim_start().starts_with(['{', '[']) && serde_json::from_str::<Value>(value).is_ok()
}

impl Inspector {
    pub fn new(
        column: String,
        value: Option<String>,
        json: bool,
        truncated: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut warning = None;
        let document = if truncated {
            warning =
                Some("Showing a truncated preview. The full value is unavailable.".to_owned());
            None
        } else if let Some(source) = &value
            && (json || source.trim_start().starts_with(['{', '[']))
        {
            match serde_json::from_str(source) {
                Ok(v) => Some(v),
                Err(e) => {
                    if json {
                        warning = Some(format!(
                            "Invalid JSON at line {}, column {}.",
                            e.line(),
                            e.column()
                        ));
                    }
                    None
                }
            }
        } else {
            None
        };
        let raw = value.unwrap_or_else(|| "NULL".into());
        let text = cx.new(|cx| TextareaState::new(window, cx).default_value(raw.clone()));
        let view = if document.is_some() {
            View::Tree
        } else {
            View::Raw
        };
        Self {
            column,
            raw,
            text,
            document,
            warning,
            view,
            expanded: HashMap::from([("root".into(), 100)]),
            copied: false,
            editable: false,
        }
    }

    pub fn set_editable(&mut self, editable: bool) {
        self.editable = editable;
    }

    fn switch(&mut self, view: View, window: &mut Window, cx: &mut Context<Self>) {
        self.view = view;
        let source = match view {
            View::Formatted => self
                .document
                .as_ref()
                .and_then(|doc| serde_json::to_string_pretty(doc).ok()),
            View::Raw => Some(self.raw.clone()),
            View::Tree => None,
        };
        if let Some(source) = source {
            self.text
                .update(cx, |text, cx| text.set_value(source, window, cx));
        }
        cx.notify();
    }

    fn tree(
        &self,
        node: &Value,
        path: String,
        label: String,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let (shape, len) = match node {
            Value::Array(values) => ("[]", values.len()),
            Value::Object(entries) => ("{}", entries.len()),
            _ => ("", 0),
        };
        let count = self.expanded.get(&path).copied().unwrap_or_default();
        let title = if len > 0 {
            format!(
                "{} {label}{shape} · {len}",
                if count > 0 { "▾" } else { "▸" }
            )
        } else {
            format!("{label}{node}")
        };
        let id = path.clone();
        let mut tree = v_flex().w_full().child(
            div()
                .id(gpui::SharedString::from(path.clone()))
                .py_1()
                .px_1()
                .rounded(px(5.))
                .child(title)
                .when(len > 0, |d| {
                    d.cursor_pointer()
                        .hover(|d| d.bg(cx.theme().list_hover))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.expanded.remove(&id).is_none() {
                                this.expanded.insert(id.clone(), 100);
                            }
                            cx.notify();
                        }))
                })
                .when(node.is_string(), |d| d.text_color(cx.theme().success))
                .when(node.is_number() || node.is_boolean(), |d| {
                    d.text_color(cx.theme().warning)
                }),
        );
        if count > 0 && len > 0 {
            let mut children = v_flex().pl_3().border_l_1().border_color(cx.theme().border);
            match node {
                Value::Object(map) => {
                    for (i, (key, child)) in map.iter().take(count).enumerate() {
                        children = children.child(
                            self.tree(child, format!("{path}/{i}"), format!("{key:?}: "), cx)
                                .into_any_element(),
                        );
                    }
                }
                Value::Array(list) => {
                    for (i, child) in list.iter().take(count).enumerate() {
                        children = children.child(
                            self.tree(child, format!("{path}/{i}"), format!("{i}: "), cx)
                                .into_any_element(),
                        );
                    }
                }
                _ => {}
            }
            if len > count {
                children = children.child(
                    Button::new(gpui::SharedString::from(format!("{path}/more")))
                        .small()
                        .ghost()
                        .label(format!("Show more ({} remaining)", len - count))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.expanded.insert(path.clone(), count + 100);
                            cx.notify();
                        })),
                );
            }
            tree = tree.child(children);
        }
        tree
    }
}

impl Render for Inspector {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let json = self.document.is_some();
        v_flex()
            .size_full()
            .min_h_0()
            .gap_2()
            .p_3()
            .bg(cx.theme().title_bar)
            .text_xs()
            .child(
                h_flex()
                    .gap_1()
                    .min_w_0()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_size(px(13.))
                            .child(self.column.clone()),
                    )
                    .when(self.editable, |bar| {
                        bar.child(
                            action_icon("edit-json", "Edit value", IconName::Pencil)
                                .on_click(cx.listener(|_, _, _, cx| cx.emit(EditInspector))),
                        )
                    })
                    .child(
                        action_icon(
                            "copy-value",
                            if self.warning.is_some() {
                                "Copy preview"
                            } else {
                                "Copy full value"
                            },
                            if self.copied {
                                IconName::Check
                            } else {
                                IconName::Copy
                            },
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(this.raw.clone()));
                            this.copied = true;
                            cx.notify();
                        })),
                    )
                    .child(
                        action_icon("close-inspector", "Close inspector", IconName::X)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(CloseInspector))),
                    ),
            )
            .when(json, |d| {
                d.child(
                    h_flex()
                        .flex_none()
                        .p(px(2.))
                        .rounded(px(10.))
                        .bg(cx.theme().foreground.opacity(0.065))
                        .children(
                            [
                                ("Tree", View::Tree, IconName::ListTree),
                                ("Formatted", View::Formatted, IconName::Braces),
                                ("Raw", View::Raw, IconName::FileCode),
                            ]
                            .into_iter()
                            .map(|(label, view, icon)| {
                                action_icon(label, label, icon)
                                    .selected(self.view == view)
                                    .when(self.view == view, |b| {
                                        b.bg(cx.theme().tab_active)
                                            .text_color(cx.theme().link)
                                            .shadow_xs()
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.switch(view, window, cx)
                                    }))
                            }),
                        ),
                )
            })
            .when_some(self.warning.clone(), |d, message| {
                d.child(div().text_color(cx.theme().warning).child(message))
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .rounded(px(10.))
                    .bg(cx.theme().background)
                    .child(
                        if let Some(doc) = &self.document
                            && self.view == View::Tree
                        {
                            div()
                                .id("json-tree")
                                .size_full()
                                .overflow_scroll()
                                .p(px(8.))
                                .child(self.tree(doc, "root".into(), String::new(), cx))
                                .into_any_element()
                        } else {
                            Textarea::new(&self.text)
                                .h(relative(1.))
                                .readonly(true)
                                .aria_label("Full cell value")
                                .into_any_element()
                        },
                    ),
            )
    }
}

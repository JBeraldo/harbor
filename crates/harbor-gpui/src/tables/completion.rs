use crate::console::sql::Completions;
use gpui_kit::{
    App, Context, Entity, Task, Window,
    component::{
        IndexPath,
        input::InputState,
        list::{ListDelegate, ListItem, ListState},
    },
    prelude::*,
};
use lsp_types::{CompletionItem, CompletionItemKind};
use std::{ops::Range, sync::Arc};

pub(super) struct FilterCompletions {
    input: Entity<InputState>,
    engine: harbor_core::connection::DatabaseEngine,
    completions: Completions,
    matches: Vec<CompletionItem>,
    selected: Option<IndexPath>,
}

impl FilterCompletions {
    pub fn new(input: Entity<InputState>, engine: harbor_core::connection::DatabaseEngine) -> Self {
        Self {
            input,
            engine,
            completions: Completions::default(),
            matches: Vec::new(),
            selected: None,
        }
    }

    pub fn set_columns(&mut self, table: String, columns: Vec<String>) {
        self.completions
            .0
            .replace(Arc::new([(table, columns)].into()));
        self.matches.clear();
    }
}

// Only complete an identifier at the caret, never text inside a SQL literal.
fn word_range(text: &str, cursor: usize) -> Option<Range<usize>> {
    let before = text.get(..cursor)?;
    let mut quote = None;
    let mut chars = before.char_indices().peekable();
    while let Some((_, c)) = chars.next() {
        if let Some(q) = quote {
            if c == '\\' && q != '`' {
                chars.next();
            } else if c == q {
                if chars.peek().is_some_and(|(_, next)| *next == q) {
                    chars.next();
                } else {
                    quote = None;
                }
            }
        } else if matches!(c, '\'' | '"' | '`') {
            quote = Some(c);
        }
    }
    if quote.is_some() {
        return None;
    }
    let ident = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$');
    let start = before
        .rfind(|c| !ident(c))
        .map_or(0, |i| i + before[i..].chars().next().unwrap().len_utf8());
    if start == cursor && !before.ends_with('.') {
        return None;
    }
    let end = text[cursor..]
        .find(|c| !ident(c))
        .map_or(text.len(), |i| cursor + i);
    Some(start..end)
}

impl ListDelegate for FilterCompletions {
    type Item = ListItem;

    fn perform_search(
        &mut self,
        _: &str,
        _: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Task<()> {
        let input = self.input.read(cx);
        let text = input.value();
        let cursor = input.cursor();
        self.matches = word_range(&text, cursor)
            .map(|range| {
                self.completions
                    .items(&text, cursor)
                    .into_iter()
                    .filter(|item| !item.label.eq_ignore_ascii_case(&text[range.clone()]))
                    .collect()
            })
            .unwrap_or_default();
        Task::ready(())
    }

    fn items_count(&self, _: usize, _: &App) -> usize {
        self.matches.len()
    }

    fn render_item(
        &mut self,
        ix: IndexPath,
        _: &mut Window,
        _: &mut Context<ListState<Self>>,
    ) -> Option<ListItem> {
        Some(ListItem::new(ix.row).child(self.matches.get(ix.row)?.label.clone()))
    }

    fn set_selected_index(
        &mut self,
        ix: Option<IndexPath>,
        _: &mut Window,
        _: &mut Context<ListState<Self>>,
    ) {
        self.selected = ix;
    }

    fn confirm(&mut self, _: bool, window: &mut Window, cx: &mut Context<ListState<Self>>) {
        let Some(item) = self
            .selected
            .and_then(|ix| self.matches.get(ix.row))
            .cloned()
        else {
            return;
        };
        self.input.update(cx, |input, cx| {
            let text = input.value();
            if let Some(range) = word_range(&text, input.cursor()) {
                // Quoting also handles reserved words and unusual column names.
                let replacement = if item.kind == Some(CompletionItemKind::FIELD) {
                    self.engine.quote_identifier(&item.label)
                } else {
                    item.label
                };
                input.set_selected_range(range, cx);
                input.replace(replacement, window, cx);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn finds_identifier_at_caret_without_touching_literals() {
        assert_eq!(word_range("status = 1 AND naZZ = 2", 17), Some(15..19));
        assert_eq!(word_range("name = 'na", 10), None);
        assert_eq!(word_range("name = ", 7), None);
        assert_eq!(word_range("éco", 2), Some(0..4));
        assert_eq!(word_range("users.", 6), Some(6..6));
    }

    #[gpui_kit::test]
    fn filter_suggests_and_inserts_columns_and_sql_keywords(cx: &mut gpui_kit::TestAppContext) {
        use gpui::{AppContext as _, Render, VisualTestContext, div, px};
        use gpui_kit::{base::Root, component::input::Input};
        use std::ops::Deref as _;

        struct Harness {
            input: Entity<InputState>,
            list: Entity<ListState<FilterCompletions>>,
        }
        impl Render for Harness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .w(px(400.))
                    .child(Input::new(&self.input).list(&self.list))
            }
        }

        cx.update(crate::init);
        let mut input = None;
        let window = cx.add_window(|window, cx| {
            let field = cx.new(|cx| InputState::new(window, cx));
            let mut delegate = FilterCompletions::new(
                field.clone(),
                harbor_core::connection::DatabaseEngine::MySql,
            );
            delegate.set_columns("users".into(), vec!["name".into()]);
            let list = cx.new(|cx| ListState::new(delegate, window, cx));
            input = Some(field.clone());
            let view = cx.new(|_| Harness { input: field, list });
            Root::new(view, window, cx)
        });
        let input = input.unwrap();
        let mut cx = VisualTestContext::from_window(*window.deref(), cx);
        cx.update(|window, cx| input.update(cx, |input, cx| input.focus(window, cx)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_input("na");
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_keystrokes("down");
        cx.simulate_keystrokes("enter");
        assert_eq!(
            input.read_with(&cx, |input, _| input.value().to_string()),
            "`name`"
        );

        cx.simulate_input(" I");
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_keystrokes("down");
        cx.simulate_keystrokes("enter");
        assert_eq!(
            input.read_with(&cx, |input, _| input.value().to_string()),
            "`name` IFNULL"
        );
    }
}

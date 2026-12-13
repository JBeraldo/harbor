use gpui_kit::{
    App, Context, Entity, Task, Window,
    component::{
        IndexPath,
        input::InputState,
        list::{ListDelegate, ListItem, ListState},
    },
    prelude::*,
};
use std::ops::Range;

pub(super) struct FilterCompletions {
    input: Entity<InputState>,
    columns: Vec<String>,
    matches: Vec<String>,
    selected: Option<IndexPath>,
}

impl FilterCompletions {
    pub fn new(input: Entity<InputState>) -> Self {
        Self {
            input,
            columns: Vec::new(),
            matches: Vec::new(),
            selected: None,
        }
    }

    pub fn set_columns(&mut self, columns: Vec<String>) {
        self.columns = columns;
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
    if start == cursor {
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
                let prefix = text[range.start..cursor].to_lowercase();
                self.columns
                    .iter()
                    .filter(|name| {
                        name.to_lowercase().starts_with(&prefix)
                            && !name.eq_ignore_ascii_case(&text[range.clone()])
                    })
                    .cloned()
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
        Some(ListItem::new(ix.row).child(self.matches.get(ix.row)?.clone()))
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
        let Some(name) = self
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
                let replacement = format!("`{}`", name.replace('`', "``"));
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
    }
}

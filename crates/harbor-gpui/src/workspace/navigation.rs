use super::*;
use crate::tables::PageLocation;
use gpui::component::WindowExt;
use std::sync::Arc;

// A live tab already owns the exact viewport, selection and drafts. Only
// changes within a tab need a query snapshot, and those never retain results.
struct Entry {
    table: gpui::EntityId,
    page: Option<Arc<PageLocation>>,
}

#[derive(Default)]
pub(super) struct History {
    back: Vec<Entry>,
    forward: Vec<Entry>,
}

impl History {
    pub(super) fn forget(&mut self, table: gpui::EntityId) {
        self.back.retain(|e| e.table != table);
        self.forward.retain(|e| e.table != table);
    }

    fn visit(&mut self, entry: Entry) {
        self.forward.clear();
        if self.back.len() >= 64 {
            self.back.remove(0);
        }
        self.back.push(entry);
    }

    fn stack(&self, forward: bool) -> &[Entry] {
        if forward { &self.forward } else { &self.back }
    }

    fn transfer(&mut self, forward: bool, index: usize, inverse: Entry) {
        let (from, to) = if forward {
            (&mut self.forward, &mut self.back)
        } else {
            (&mut self.back, &mut self.forward)
        };
        from.truncate(index);
        to.push(inverse);
    }

    pub(super) fn page_changed(
        &mut self,
        table: gpui::EntityId,
        previous: Arc<PageLocation>,
        restore: Option<(Arc<PageLocation>, bool)>,
    ) {
        let entry = Entry {
            table,
            page: Some(previous),
        };
        // Commit history moves only after a successful read. A new branch
        // during the read must not be removed by a late completion.
        if let Some((target, forward)) = restore
            && let Some(index) = self
                .stack(forward)
                .iter()
                .rposition(|e| e.page.as_ref().is_some_and(|p| Arc::ptr_eq(p, &target)))
            && self.stack(forward)[index + 1..]
                .iter()
                .all(|e| e.table == table && e.page.is_none())
        {
            self.transfer(forward, index, entry);
        } else {
            self.visit(entry);
        }
    }
}

impl Workspace {
    pub(super) fn table_id(&self, source: SourceId, table: gpui::EntityId) -> Option<String> {
        self.tabs.iter().find_map(|tab| match tab {
            Tab::Table {
                source: s,
                view,
                id,
            } if *s == source && view.entity_id() == table => Some(id.clone()),
            _ => None,
        })
    }

    pub(super) fn remember_table(&mut self, source: SourceId) {
        if let Some(Tab::Table {
            source: current,
            view,
            ..
        }) = self.active_tab()
            && *current == source
        {
            let table = view.entity_id();
            self.sources
                .get_mut(&source)
                .unwrap()
                .history
                .visit(Entry { table, page: None });
        }
    }

    fn destination(&self, forward: bool) -> Option<(usize, &Entry, &Entity<TableView>, &str)> {
        let Tab::Table {
            source,
            view: current,
            ..
        } = self.active_tab()?
        else {
            return None;
        };
        self.sources[source]
            .history
            .stack(forward)
            .iter()
            .enumerate()
            .rev()
            .find_map(|(index, entry)| {
                if entry.page.is_none() && entry.table == current.entity_id() {
                    return None;
                }
                self.tabs.iter().find_map(|tab| match tab {
                    Tab::Table {
                        source: s,
                        view,
                        id,
                    } if s == source && view.entity_id() == entry.table => {
                        Some((index, entry, view, id.as_str()))
                    }
                    _ => None,
                })
            })
    }

    pub(super) fn can_navigate(&self, forward: bool, cx: &App) -> bool {
        !self.prompting
            && !self.editing(cx)
            && self
                .destination(forward)
                .is_some_and(|(_, entry, view, _)| {
                    entry.page.is_none() || view.read(cx).can_restore_page()
                })
    }

    pub(super) fn navigate(&mut self, forward: bool, w: &mut Window, cx: &mut Context<Self>) {
        if w.has_active_dialog(cx) || !self.can_navigate(forward, cx) {
            return;
        }
        let Some(Tab::Table { source, view, .. }) = self.active_tab() else {
            return;
        };
        let source = *source;
        let inverse = Entry {
            table: view.entity_id(),
            page: None,
        };
        let Some((index, entry, view, id)) = self.destination(forward) else {
            return;
        };
        let id = id.to_owned();
        if let Some(page) = &entry.page {
            view.update(cx, |v, cx| v.restore_page(page.clone(), forward, w, cx));
        } else {
            self.sources
                .get_mut(&source)
                .unwrap()
                .history
                .transfer(forward, index, inverse);
        }
        self.active = id;
        self.table_focus.focus(w, cx);
        self.beside = None;
        self.renaming = None;
        self.schedule_save(cx);
        cx.notify();
    }
}

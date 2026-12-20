use super::*;
use gpui_kit::{
    Focusable, Task,
    component::{
        IndexPath,
        kbd::Kbd,
        list::{List, ListDelegate, ListItem, ListState},
    },
};

fn score(pattern: &str, candidate: &str) -> Option<u8> {
    if pattern.is_empty() || pattern == candidate {
        return Some(0);
    }
    if candidate.starts_with(pattern) {
        return Some(1);
    }
    if candidate.contains(pattern) {
        return Some(2);
    }
    let mut chars = candidate.chars();
    pattern
        .chars()
        .all(|wanted| chars.any(|ch| ch == wanted))
        .then_some(3)
}

fn rank(query: &str, namespace: &str, name: &str) -> Option<(u8, u8)> {
    let (prefix, pattern) = query.split_once('.').unwrap_or(("", query));
    Some((
        score(pattern, &name.to_lowercase())?,
        score(prefix, &namespace.to_lowercase())?,
    ))
}

struct Object {
    db: String,
    schema: Option<String>,
    name: String,
    view: bool,
}

struct QuickOpen {
    owner: WeakEntity<Explorer>,
    objects: Vec<Object>,
    matches: Vec<usize>,
    selected: Option<IndexPath>,
}

impl QuickOpen {
    fn search(&mut self, query: &str) {
        let query = query.trim().to_lowercase();
        let mut hits = self
            .objects
            .iter()
            .enumerate()
            .filter_map(|(i, o)| {
                let by_db = rank(&query, &o.db, &o.name);
                let by_schema = o.schema.as_ref().and_then(|s| rank(&query, s, &o.name));
                by_db
                    .into_iter()
                    .chain(by_schema)
                    .min()
                    .map(|rank| (rank, i))
            })
            .collect::<Vec<_>>();
        hits.sort_unstable();
        self.matches = hits.into_iter().map(|(_, i)| i).collect();
    }
}

impl Explorer {
    pub fn quick_open(&self, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) {
            return;
        }
        if self.locked || self.selecting || self.connection.as_ref().is_none() {
            cx.emit(Event::Message(
                "Connect and finish the current operation to open a table.".into(),
            ));
            return;
        }
        let mut objects = Vec::new();
        for (db, catalog) in &self.catalogs {
            if self.hidden.contains(db) {
                continue;
            }
            let source = &catalog.objects;
            for (names, view) in [(&source.tables, false), (&source.views, true)] {
                objects.extend(names.iter().map(|name| Object {
                    db: db.clone(),
                    schema: source.schema.clone(),
                    name: name.clone(),
                    view,
                }));
            }
        }
        objects.sort_by(|a, b| a.name.cmp(&b.name).then(a.db.cmp(&b.db)));
        let mut delegate = QuickOpen {
            owner: cx.weak_entity(),
            objects,
            matches: Vec::new(),
            selected: None,
        };
        delegate.search("");
        let list = cx.new(|cx| ListState::new(delegate, window, cx).searchable(true));
        list.update(cx, |s, cx| {
            if !s.delegate().matches.is_empty() {
                s.set_selected_index(Some(IndexPath::default()), window, cx);
            }
        });
        let initial_focus = std::cell::Cell::new(true);
        crate::components::open_dialog(
            window,
            cx,
            "Open table or view",
            gpui_kit::assets::IconName::Search,
            px(580.),
            move |dialog, window, cx| {
                if initial_focus.replace(false) {
                    list.focus_handle(cx).focus(window, cx);
                }
                let keys = crate::components::dialog_footer(cx)
                    .text_color(cx.theme().muted_foreground)
                    .text_size(px(12.))
                    .child(Kbd::label("↑ ↓"))
                    .child("Navigate")
                    .child(div().flex_1())
                    .child(Kbd::label("Enter"))
                    .child("Open")
                    .child(Kbd::label("Esc"))
                    .child("Close");
                dialog.on_ok(|_, _, _| false).footer(keys).child(
                    div().h(px(340.)).child(
                        List::new(&list)
                            .size_full()
                            .search_placeholder("Search by name or database.table"),
                    ),
                )
            },
        );
    }
}

impl ListDelegate for QuickOpen {
    type Item = ListItem;
    fn perform_search(
        &mut self,
        query: &str,
        _: &mut Window,
        _: &mut Context<ListState<Self>>,
    ) -> Task<()> {
        self.search(query);
        Task::ready(())
    }
    fn items_count(&self, _: usize, _: &App) -> usize {
        self.matches.len()
    }
    fn render_item(
        &mut self,
        ix: IndexPath,
        _: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Option<ListItem> {
        let o = &self.objects[*self.matches.get(ix.row)?];
        let namespace = o
            .schema
            .as_ref()
            .map_or_else(|| o.db.clone(), |s| format!("{}.{}", o.db, s));
        let kind = if o.view { "View" } else { "Table" };
        Some(
            ListItem::new(ix.row)
                .accessibility_label(format!("{kind} {namespace}.{}", o.name))
                .child(
                    h_flex()
                        .w_full()
                        .py_1()
                        .gap_2()
                        .child(
                            icon(if o.view {
                                IconName::Eye
                            } else {
                                IconName::Table2
                            })
                            .text_color(cx.theme().link),
                        )
                        .child(div().flex_1().min_w_0().truncate().child(o.name.clone()))
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .truncate()
                                .max_w(px(255.))
                                .child(format!("{namespace} · {kind}")),
                        ),
                ),
        )
    }
    fn render_empty(
        &mut self,
        _: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> impl IntoElement {
        let (title, detail) = if self.objects.is_empty() {
            (
                "No tables or views loaded",
                "Expand a database in Explorer to load its objects.",
            )
        } else {
            (
                "No matches",
                "Try a shorter name or check the database prefix.",
            )
        };
        v_flex()
            .items_center()
            .pt_6()
            .gap_2()
            .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(title))
            .child(crate::components::hint(cx, detail))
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
        let Some(&index) = self.selected.and_then(|ix| self.matches.get(ix.row)) else {
            return;
        };
        let o = &self.objects[index];
        window.close_dialog(cx);
        let _ = self.owner.update(cx, |explorer, cx| {
            explorer.table(o.db.clone(), o.name.clone(), false, cx)
        });
    }
}

#[test]
fn ranks_names_and_qualified_matches() {
    assert!(rank("usr", "prod", "usr") < rank("usr", "prod", "usr_log"));
    assert!(rank("usr", "prod", "usr_log") < rank("usr", "prod", "old_usr"));
    assert!(rank("usr", "prod", "old_usr") < rank("usr", "prod", "users"));
    assert!(rank("prod.usr", "Production", "Users").is_some());
    assert!(rank("prod.usr", "development", "users").is_none());
    assert!(rank("orditm", "shop", "order_items").is_some());
}

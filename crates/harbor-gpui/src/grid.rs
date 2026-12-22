mod data;
mod selection;
mod view;
use crate::components::action_icon;
use gpui_kit::{
    App, AppContext, ClipboardItem, Context, Entity, EventEmitter, IntoElement, Modifiers,
    SharedString, WeakEntity, Window,
    component::{
        Disableable, Sizable, h_flex,
        input::{Input, InputEvent, InputState},
        menu::{ContextMenuExt, DropdownMenu, PopupMenu, PopupMenuItem},
        table::{Column, DataTable, TableDelegate, TableEvent, TableState},
        v_flex,
    },
    div,
    prelude::*,
    px,
};
use gpui_kit::{
    assets::IconName,
    component::{ActiveTheme, Icon},
};
use harbor_core::{
    connection::DatabaseEngine,
    database::{CellFilter, FilterOp, QueryResults, RowChange, SqlValue},
    table::{metadata::TableMetadata, row_ops::generated},
};
pub(crate) use selection::GridPosition;
use selection::Selection;
use std::{
    collections::{BTreeSet, HashMap},
    sync::Arc,
};

#[derive(Clone, Debug)]
pub enum GridEvent {
    Select(usize, usize),
    Inspect(usize, usize),
    Edit(usize, usize),
    FinishEdit,
    SetNull(usize, usize),
    SetEmpty(usize, usize),
    Revert(usize, usize),
    ToggleDelete(usize),
    Duplicate(usize),
    Follow(usize, usize),
    Selection(Vec<usize>),
    Sort(usize),
    Filter(CellFilter),
    CopyError(String),
}

type DraftRenderer = Box<dyn Fn(usize, &App) -> gpui::AnyElement>;

pub enum GridEditor {
    Cell(usize, usize, Entity<gpui::component::input::TextareaState>),
    Insert {
        render: DraftRenderer,
        previous_columns: Vec<usize>,
    },
}

struct Rows {
    editor: Option<GridEditor>,
    owner: WeakEntity<Grid>,
    sortable: bool,
    data: Arc<QueryResults>,
    visible: Vec<usize>,
    columns: Vec<usize>,
    widths: HashMap<usize, gpui::Pixels>,
    sort: Option<(usize, bool)>,
    changes: HashMap<usize, RowChange>,
    selection: Selection,
    restoring: Option<Selection>,
    click: Option<(usize, usize, Modifiers)>,
}

impl Rows {
    fn draft_rows(&self) -> usize {
        usize::from(matches!(self.editor, Some(GridEditor::Insert { .. })))
    }

    fn coordinates(&self, row: usize, column: usize) -> Option<(usize, usize)> {
        Some((
            *self.visible.get(row.checked_sub(self.draft_rows())?)?,
            *self.columns.get(column)?,
        ))
    }

    fn value(&self, r: usize, c: usize) -> Option<&str> {
        if let Some(update) = self.changes.get(&r).and_then(|change| {
            change
                .updates
                .iter()
                .find(|u| u.column == self.data.columns[c])
        }) {
            return update.value.as_deref();
        }
        (!self.data.null_cells[r][c]).then(|| self.data.rows[r][c].as_str())
    }

    fn display(&self, r: usize, c: usize) -> &str {
        self.value(r, c).unwrap_or("NULL")
    }

    fn filter(&mut self, query: &str) {
        self.visible = data::matching_rows(
            self.data.rows.len(),
            self.data.columns.len(),
            query,
            |r, c| self.display(r, c),
        );
    }

    fn tsv(&self, indices: &[usize]) -> String {
        data::tsv(&self.data.columns, &self.columns, indices, |r, c| {
            self.display(r, c)
        })
    }
}

#[derive(Clone, Copy)]
enum CopyKind {
    Cell,
    Row,
    Results,
    Selected,
    Values,
    Inserts { skip_ids: bool },
}

pub struct Grid {
    table: Entity<TableState<Rows>>,
    search: Entity<InputState>,
    engine: DatabaseEngine,
    insert_table: Option<String>,
    editable: bool,
    disabled: bool,
    metadata: Option<TableMetadata>,
    pending_inserts: bool,
    copied: Option<gpui::Task<()>>,
}

impl EventEmitter<GridEvent> for Grid {}

impl Grid {
    pub fn new(
        data: Arc<QueryResults>,
        engine: DatabaseEngine,
        editable: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let owner = cx.weak_entity();
        let table = cx.new(|cx| {
            TableState::new(
                Rows {
                    editor: None,
                    owner,
                    sortable: false,
                    visible: (0..data.rows.len()).collect(),
                    columns: (0..data.columns.len()).collect(),
                    data,
                    changes: HashMap::new(),
                    widths: HashMap::new(),
                    sort: None,
                    selection: Selection::default(),
                    restoring: None,
                    click: None,
                },
                window,
                cx,
            )
            .cell_selectable(true)
            .row_header(false)
            .col_movable(false)
            .select_on_modifier_click(true)
        });
        cx.subscribe_in(&table, window, |this, _, event: &TableEvent, window, cx| {
            this.on_table(event, window, cx);
        })
        .detach();
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search results"));
        cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.refilter(cx);
            }
        })
        .detach();
        Self {
            table,
            search,
            engine,
            insert_table: None,
            editable,
            disabled: false,
            metadata: None,
            pending_inserts: false,
            copied: None,
        }
    }

    pub fn set_data(&mut self, data: Arc<QueryResults>, _: &mut Window, cx: &mut Context<Self>) {
        self.table.update(cx, |table, cx| {
            let rows = table.delegate_mut();
            if rows.data.columns != data.columns {
                rows.columns = (0..data.columns.len()).collect();
                rows.widths.clear();
            }
            rows.data = data;
            rows.changes.clear();
            table.refresh(cx);
        });
        self.refilter(cx);
    }

    pub fn set_metadata(
        &mut self,
        insert_table: Option<String>,
        metadata: Option<TableMetadata>,
        cx: &mut Context<Self>,
    ) {
        self.insert_table = insert_table;
        self.metadata = metadata;
        self.table.update(cx, |table, cx| {
            table.delegate_mut().sortable = self.metadata.is_some();
            cx.notify();
        });
        cx.notify();
    }

    pub fn set_sort(&mut self, column: Option<&str>, descending: bool, cx: &mut Context<Self>) {
        self.table.update(cx, |table, cx| {
            let rows = table.delegate_mut();
            rows.sort = column.and_then(|column| {
                rows.data
                    .columns
                    .iter()
                    .position(|name| name == column)
                    .map(|column| (column, descending))
            });
            cx.notify();
        });
    }

    pub fn set_disabled(&mut self, disabled: bool, cx: &mut Context<Self>) {
        if self.disabled != disabled {
            self.disabled = disabled;
            self.table.update(cx, |_, cx| cx.notify());
            cx.notify();
        }
    }

    pub fn set_changes(
        &mut self,
        changes: Vec<RowChange>,
        pending_inserts: bool,
        cx: &mut Context<Self>,
    ) {
        self.pending_inserts = pending_inserts;
        let needle = self.search.read(cx).value();
        let pending: HashMap<_, _> = changes
            .into_iter()
            .map(|change| {
                (
                    serde_json::to_vec(&change.keys).expect("serializable row keys"),
                    change,
                )
            })
            .collect();
        let mut reset = false;
        self.table.update(cx, |table, cx| {
            let rows = table.delegate_mut();
            rows.changes = rows
                .data
                .row_keys
                .iter()
                .enumerate()
                .filter_map(|(i, key)| {
                    let change = pending.get(&serde_json::to_vec(key).ok()?)?;
                    Some((i, change.clone()))
                })
                .collect();
            if !needle.is_empty() {
                let previous = std::mem::take(&mut rows.visible);
                rows.filter(&needle);
                reset = previous != rows.visible;
            }
            cx.notify();
        });
        if reset {
            self.refilter(cx);
        }
        cx.notify();
    }

    fn refilter(&mut self, cx: &mut Context<Self>) {
        let query = self.search.read(cx).value();
        self.table.update(cx, |table, cx| {
            table.clear_selection(cx);
            let rows = table.delegate_mut();
            rows.filter(&query);
            if !rows.visible.is_empty() {
                table.scroll_to_row(0, cx);
            }
            cx.notify();
        });
        cx.notify();
    }

    pub fn set_editor(&mut self, editor: Option<GridEditor>, cx: &mut Context<Self>) {
        self.table.update(cx, |table, cx| {
            let rows = table.delegate_mut();
            let was_insert = rows.draft_rows() != 0;
            if let Some(GridEditor::Insert {
                previous_columns, ..
            }) = rows.editor.take()
            {
                rows.columns = previous_columns;
            }
            rows.editor = editor;
            if let Some(GridEditor::Insert {
                previous_columns, ..
            }) = &mut rows.editor
            {
                *previous_columns =
                    std::mem::replace(&mut rows.columns, (0..rows.data.columns.len()).collect());
            }
            let draft = rows.draft_rows();
            if was_insert || draft != 0 {
                table.clear_selection(cx);
                table.refresh(cx);
                table.set_frozen_rows(draft, cx);
                if draft != 0 {
                    table.scroll_to_col(0, cx);
                }
            }
            cx.notify();
        });
        cx.notify();
    }

    fn can_edit(&self, r: usize, c: usize, cx: &App) -> bool {
        self.edit_identity(r, c, cx) && !self.table.read(cx).delegate().data.truncated_cells[r][c]
    }

    fn edit_identity(&self, r: usize, c: usize, cx: &App) -> bool {
        let rows = self.table.read(cx).delegate();
        let data = &rows.data;
        let name = &data.columns[c];
        self.editable
            && !self.disabled
            && row_identity(data, r)
            && !data.primary_key_columns.contains(name)
            && !data.binary_columns[c]
            && !rows.changes.get(&r).is_some_and(|change| change.delete)
            && self.metadata.as_ref().is_some_and(|meta| {
                meta.columns
                    .iter()
                    .any(|col| col.name == *name && !generated(col))
            })
    }

    fn copy(&mut self, kind: CopyKind, cell: Option<(usize, usize)>, cx: &mut Context<Self>) {
        let rows = self.table.read(cx).delegate();
        let target = cell.or(rows.selection.cell);
        let text = match (kind, target) {
            (CopyKind::Results, _) => rows.tsv(&rows.visible),
            (CopyKind::Row, Some((r, _))) => rows.tsv(&[r]),
            (CopyKind::Cell, Some((r, c))) => rows.display(r, c).to_owned(),
            (_, Some((r, c))) => {
                let selected = if rows.selection.rows.contains(&r) {
                    rows.visible
                        .iter()
                        .copied()
                        .filter(|i| rows.selection.rows.contains(i))
                        .collect::<Vec<_>>()
                } else {
                    vec![r]
                };
                if selected.is_empty() {
                    return;
                }
                if matches!(kind, CopyKind::Selected) {
                    rows.tsv(&selected)
                } else {
                    let result = if selected.iter().any(|i| rows.changes.contains_key(i)) {
                        Err("Apply or discard changes to selected rows before copying SQL.".into())
                    } else if let CopyKind::Inserts { skip_ids } = kind {
                        let (Some(name), Some(meta)) = (&self.insert_table, &self.metadata) else {
                            return;
                        };
                        rows.data
                            .sql_inserts(self.engine, name, meta, &selected, skip_ids)
                    } else {
                        rows.data.sql_values(self.engine, &selected, c)
                    };
                    match result {
                        Ok(sql) => sql,
                        Err(message) => {
                            cx.emit(GridEvent::CopyError(message));
                            return;
                        }
                    }
                }
            }
            _ => return,
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.copied = Some(cx.spawn(async move |grid, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(1400))
                .await;
            let _ = grid.update(cx, |grid, cx| {
                grid.copied = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn layout(&mut self, column: Option<usize>, cx: &mut Context<Self>) {
        if self.disabled {
            return;
        }
        self.table.update(cx, |table, cx| {
            let rows = table.delegate_mut();
            if let Some(c) = column {
                match rows.columns.binary_search(&c) {
                    Ok(i) if rows.columns.len() > 1 => {
                        rows.columns.remove(i);
                    }
                    Err(i) => rows.columns.insert(i, c),
                    _ => return,
                }
            } else {
                rows.columns = (0..rows.data.columns.len()).collect();
                rows.widths.clear();
            }
            table.clear_selection(cx);
            table.refresh(cx);
            cx.notify();
        });
        cx.notify();
    }
}

pub(crate) fn row_identity(data: &QueryResults, row: usize) -> bool {
    !data.primary_key_columns.is_empty()
        && data
            .row_keys
            .get(row)
            .is_some_and(|keys| keys.len() == data.primary_key_columns.len())
        && data.row_versions.get(row).is_some_and(|v| !v.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[gpui_kit::test]
    fn truncated_cells_cannot_be_edited_directly_but_keep_identity(cx: &mut gpui::TestAppContext) {
        use harbor_core::table::metadata::ColumnInfo;
        cx.update(gpui_kit::init);
        let data = Arc::new(QueryResults {
            columns: vec!["id".into(), "body".into()],
            foreign_key_values: vec![HashMap::new()],
            rows: vec![vec!["1".into(), "preview".into()]],
            null_cells: vec![vec![false, false]],
            truncated_cells: vec![vec![false, true]],
            binary_columns: vec![false, false],
            json_columns: vec![false, false],
            cell_kinds: Vec::new(),
            primary_key_columns: vec!["id".into()],
            row_keys: vec![vec![SqlValue::Int("1".into())]],
            row_versions: vec!["version".into()],
            affected_rows: 0,
            truncated: false,
        });
        assert!(data.cell_filter(0, 1, FilterOp::Equal).is_none());
        assert!(data.sql_values(DatabaseEngine::Sqlite, &[0], 1).is_err());
        let mut grid = None;
        let handle = cx.add_window(|window, cx| {
            let view = cx.new(|cx| Grid::new(data, DatabaseEngine::Sqlite, true, window, cx));
            view.update(cx, |view, cx| {
                view.set_metadata(
                    None,
                    Some(TableMetadata {
                        columns: vec![ColumnInfo {
                            name: "body".into(),
                            column_type: "text".into(),
                            nullable: true,
                            default_value: None,
                            extra: String::new(),
                        }],
                        ..Default::default()
                    }),
                    cx,
                )
            });
            grid = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        });
        let grid = grid.unwrap();
        cx.update_window(handle.into(), |_, _, cx| {
            assert!(grid.read(cx).edit_identity(0, 1, cx));
            assert!(!grid.read(cx).can_edit(0, 1, cx));
            assert!(!grid.read(cx).edit_identity(0, 0, cx));
        })
        .unwrap();
    }

    #[test]
    fn range_follows_filtered_order_and_control_toggles() {
        let mut s = Selection::default();
        let order = [4, 7, 10, 14];
        s.select(7, 0, &order, Modifiers::default());
        s.select(
            14,
            1,
            &order,
            Modifiers {
                shift: true,
                ..Default::default()
            },
        );
        s.select(
            10,
            0,
            &order,
            Modifiers {
                control: true,
                ..Default::default()
            },
        );
        assert_eq!(s.rows, BTreeSet::from([7, 14]));
        assert_eq!(s.cell, None);
    }
}

#[cfg(test)]
mod data_tests {
    use super::data::*;
    #[test]
    fn matches_mixed_case_and_unicode_in_displayed_values() {
        let cells = [["Before", "ABC"], ["NULL", "Été"], ["changed", "aBc"]];
        let search = |query| matching_rows(3, 2, query, |r, c| cells[r][c]);
        assert_eq!(search("AbC"), [0, 2]);
        assert_eq!(search("été"), [1]);
        assert_eq!(search("null"), [1]);
        assert_eq!(search(""), [0, 1, 2]);
    }

    #[test]
    fn tsv_respects_column_order_and_escapes_headers_and_cells() {
        let headers = ["first".into(), "a\tb".into()];
        let data = [["0", "x"], ["NULL", "line\n\"next\""]];
        assert_eq!(
            tsv(&headers, &[1, 0], &[1], |r, c| data[r][c]),
            "\"a\tb\"\tfirst\n\"line\n\"\"next\"\"\"\tNULL"
        );
    }
}

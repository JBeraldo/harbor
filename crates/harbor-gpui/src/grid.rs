use crate::appearance::action_icon;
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
    database::{QueryResults, RowChange, SqlValue},
    table::{metadata::TableMetadata, row_ops::generated},
};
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
}

#[derive(Default)]
struct Selection {
    cell: Option<(usize, usize)>,
    rows: BTreeSet<usize>,
    anchor: Option<usize>,
}

impl Selection {
    fn select(&mut self, row: usize, column: usize, visible: &[usize], mods: Modifiers) {
        self.cell = Some((row, column));
        let toggle = mods.control || mods.platform;
        if !toggle {
            self.rows.clear();
        }
        if mods.shift
            && let Some(start) = visible.iter().position(|i| Some(*i) == self.anchor)
            && let Some(end) = visible.iter().position(|i| *i == row)
        {
            self.rows.extend(&visible[start.min(end)..=start.max(end)]);
        } else {
            if !self.rows.insert(row) && toggle {
                self.rows.remove(&row);
                self.cell = None;
            }
            self.anchor = Some(row);
        }
    }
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
    editable: bool,
    data: Arc<QueryResults>,
    visible: Vec<usize>,
    columns: Vec<usize>,
    widths: HashMap<usize, gpui::Pixels>,
    changes: HashMap<usize, RowChange>,
    selection: Selection,
}

fn tsv_cell(value: &str) -> String {
    if value.contains(['\t', '\r', '\n', '"']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_owned()
    }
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
        let needle = query.to_lowercase();
        self.visible = (0..self.data.rows.len())
            .filter(|&row| {
                needle.is_empty()
                    || (0..self.data.columns.len())
                        .any(|col| self.display(row, col).to_lowercase().contains(&needle))
            })
            .collect();
    }

    fn tsv(&self, indices: &[usize]) -> String {
        let mut lines = vec![
            self.columns
                .iter()
                .map(|&col| tsv_cell(&self.data.columns[col]))
                .collect::<Vec<_>>()
                .join("\t"),
        ];
        lines.extend(indices.iter().map(|&row| {
            self.columns
                .iter()
                .map(|&col| tsv_cell(self.display(row, col)))
                .collect::<Vec<_>>()
                .join("\t")
        }));
        lines.join("\n")
    }
}

impl TableDelegate for Rows {
    fn columns_count(&self, _: &App) -> usize {
        self.columns.len()
    }
    fn rows_count(&self, _: &App) -> usize {
        self.visible.len() + self.draft_rows()
    }
    fn column(&self, col: usize, _: &App) -> Column {
        let c = self.columns[col];
        Column::new(c.to_string(), self.data.columns[c].clone())
            .width(self.widths.get(&c).copied().unwrap_or(px(160.)))
            .resizable(true)
    }

    fn render_th(
        &mut self,
        col: usize,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let c = self.columns[col];
        let owner = self.owner.clone();
        div()
            .id(("column", c))
            .w_full()
            .truncate()
            .child(self.data.columns[c].clone())
            .when(self.editable, |d| {
                d.cursor_pointer().on_click(move |_, _, cx| {
                    let _ = owner.update(cx, |grid, cx| {
                        if !grid.disabled {
                            cx.emit(GridEvent::Sort(c));
                        }
                    });
                })
            })
    }

    fn cell_text(&self, row: usize, col: usize, _: &App) -> String {
        self.coordinates(row, col)
            .map(|(r, c)| self.display(r, c).to_owned())
            .unwrap_or_default()
    }
    fn cell_label(&self, row: usize, col: usize, cx: &App) -> Option<SharedString> {
        Some(self.cell_text(row, col, cx).into())
    }

    fn render_td(
        &mut self,
        row: usize,
        col: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        if row == 0
            && let Some(GridEditor::Insert { render, .. }) = &self.editor
        {
            return div()
                .size_full()
                .bg(cx.theme().success.opacity(0.10))
                .child(render(self.columns[col], cx))
                .into_any_element();
        }
        let Some((r, c)) = self.coordinates(row, col) else {
            return div().into_any_element();
        };
        if let Some(GridEditor::Cell(er, ec, input)) = &self.editor
            && (r, c) == (*er, *ec)
        {
            let owner = self.owner.clone();
            return div()
                .size_full()
                .on_mouse_down_out(move |_, _, cx| {
                    let _ = owner.update(cx, |_, cx| cx.emit(GridEvent::FinishEdit));
                })
                .child(
                    gpui::component::input::Textarea::new(input)
                        .appearance(false)
                        .bordered(false)
                        .small()
                        .h(px(24.))
                        .aria_label(format!("Edit {}", self.data.columns[c])),
                )
                .into_any_element();
        }
        let change = self.changes.get(&r);
        let updated = change.is_some_and(|change| {
            change
                .updates
                .iter()
                .any(|u| u.column == self.data.columns[c])
        });
        let deleted = change.is_some_and(|change| change.delete);
        let value = self.value(r, c);
        let owner = self.owner.clone();
        div()
            .id(("cell", c))
            .size_full()
            .flex()
            .items_center()
            .text_size(px(13.))
            .when(self.selection.rows.contains(&r), |d| {
                d.bg(cx.theme().ring.opacity(0.09))
            })
            .when(value.is_none(), |d| {
                d.italic().text_color(cx.theme().muted_foreground)
            })
            .when(updated, |d| {
                d.bg(cx.theme().success.opacity(0.15))
                    .text_color(cx.theme().success)
            })
            .when(deleted, |d| {
                d.bg(cx.theme().danger.opacity(0.15))
                    .text_color(cx.theme().danger)
            })
            .child(
                div()
                    .truncate()
                    .child(value.unwrap_or("NULL").replace(['\n', '\r'], " ")),
            )
            .context_menu(move |menu, _, cx| {
                if let Some(grid) = owner.upgrade() {
                    return grid.read(cx).menu(menu, r, c, owner.clone(), cx);
                }
                menu
            })
            .into_any_element()
    }
}

#[derive(Clone, Copy)]
enum CopyKind {
    Cell,
    Row,
    Results,
}

pub struct Grid {
    table: Entity<TableState<Rows>>,
    search: Entity<InputState>,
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
                    editable,
                    visible: (0..data.rows.len()).collect(),
                    columns: (0..data.columns.len()).collect(),
                    data,
                    changes: HashMap::new(),
                    widths: HashMap::new(),
                    selection: Selection::default(),
                },
                window,
                cx,
            )
            .cell_selectable(true)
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

    pub fn set_metadata(&mut self, metadata: Option<TableMetadata>, cx: &mut Context<Self>) {
        self.metadata = metadata;
        cx.notify();
    }

    pub fn set_disabled(&mut self, disabled: bool, cx: &mut Context<Self>) {
        if self.disabled != disabled {
            self.disabled = disabled;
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

    pub fn adjacent_cell(&self, row: usize, col: usize, back: bool, cx: &mut App) -> Option<usize> {
        let rows = self.table.read(cx).delegate();
        let visible_row = rows.visible.iter().position(|&r| r == row)?;
        let current = rows.columns.iter().position(|&c| c == col)?;
        let mut candidates = rows.columns.iter().copied().enumerate();
        let (index, next) = if back {
            candidates.rfind(|&(i, c)| i < current && self.can_edit(row, c, cx))
        } else {
            candidates.find(|&(i, c)| i > current && self.can_edit(row, c, cx))
        }?;
        self.table.update(cx, |table, cx| {
            table.delegate_mut().selection.cell = Some((row, next));
            table.set_selected_cell(visible_row, index, cx);
            table.scroll_to_col(index, cx);
        });
        Some(next)
    }

    pub fn reveal_column(&self, col: usize, cx: &mut App) {
        self.table
            .update(cx, |table, cx| table.scroll_to_col(col, cx));
    }

    pub fn clear_selection(&self, cx: &mut App) {
        self.table.update(cx, |table, cx| table.clear_selection(cx));
    }

    fn on_table(&mut self, event: &TableEvent, window: &Window, cx: &mut Context<Self>) {
        if matches!(event, TableEvent::ClearSelection) {
            self.table.update(cx, |table, cx| {
                table.delegate_mut().selection = Selection::default();
                cx.notify();
            });
            self.copied = None;
            cx.emit(GridEvent::Selection(Vec::new()));
            cx.notify();
            return;
        }
        if let TableEvent::ColumnWidthsChanged(widths) = event {
            self.table.update(cx, |table, _| {
                let rows = table.delegate_mut();
                rows.widths
                    .extend(rows.columns.iter().copied().zip(widths.iter().copied()));
            });
            return;
        }
        if self.disabled {
            return;
        }
        let (TableEvent::SelectCell(row, col)
        | TableEvent::RightClickedCell(row, col)
        | TableEvent::DoubleClickedCell(row, col)) = event
        else {
            return;
        };
        let Some((r, c)) = self.table.read(cx).delegate().coordinates(*row, *col) else {
            return;
        };
        let right = matches!(event, TableEvent::RightClickedCell(..));
        if matches!(event, TableEvent::DoubleClickedCell(..)) {
            if self.editable && self.can_edit(r, c, cx) {
                cx.emit(GridEvent::Edit(r, c));
            }
            return;
        }
        let selected = self.table.update(cx, |table, cx| {
            let rows = table.delegate_mut();
            if right && rows.selection.rows.contains(&r) {
                rows.selection.cell = Some((r, c));
            } else {
                rows.selection
                    .select(r, c, &rows.visible, window.modifiers());
            }
            cx.notify();
            rows.selection.rows.iter().copied().collect()
        });
        self.copied = None;
        cx.emit(GridEvent::Selection(selected));
        let modifiers = window.modifiers();
        if !right && !modifiers.control && !modifiers.platform && !modifiers.shift {
            cx.emit(GridEvent::Select(r, c));
        }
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

    fn menu(
        &self,
        mut menu: PopupMenu,
        r: usize,
        c: usize,
        owner: WeakEntity<Self>,
        cx: &App,
    ) -> PopupMenu {
        let rows = self.table.read(cx).delegate();
        let data = &rows.data;
        let name = &data.columns[c];
        menu = copy_menu(menu, &owner, Some((r, c)), true).separator();
        let item = |label: String, event: GridEvent, enabled: bool| {
            let grid = owner.clone();
            PopupMenuItem::new(label)
                .disabled(!enabled || self.disabled)
                .on_click(move |_, _, cx| {
                    let _ = grid.update(cx, |grid, cx| {
                        if !grid.disabled {
                            cx.emit(event.clone())
                        }
                    });
                })
        };
        let keyed = row_identity(data, r);
        menu = menu.item(item(
            "View full value".into(),
            GridEvent::Inspect(r, c),
            !data.binary_columns[c] && (!data.truncated_cells[r][c] || (self.editable && keyed)),
        ));
        if self.editable {
            let change = rows.changes.get(&r);
            let deleted = change.is_some_and(|x| x.delete);
            let edit = self.can_edit(r, c, cx);
            let col = self
                .metadata
                .as_ref()
                .and_then(|m| m.columns.iter().find(|col| col.name == *name));
            let text = col.is_some_and(|col| {
                matches!(
                    col.column_type
                        .split(['(', ' '])
                        .next()
                        .unwrap_or("")
                        .to_ascii_lowercase()
                        .as_str(),
                    "char" | "varchar" | "text" | "tinytext" | "mediumtext" | "longtext"
                )
            });
            menu = menu
                .item(item(
                    "Duplicate row".into(),
                    GridEvent::Duplicate(r),
                    keyed && !deleted,
                ))
                .item(item("Edit cell".into(), GridEvent::Edit(r, c), edit))
                .item(item(
                    "Set NULL".into(),
                    GridEvent::SetNull(r, c),
                    edit && rows.value(r, c).is_some() && col.is_some_and(|c| c.nullable),
                ))
                .item(item(
                    "Set empty string".into(),
                    GridEvent::SetEmpty(r, c),
                    edit && text && rows.value(r, c) != Some(""),
                ))
                .item(item(
                    "Revert cell change".into(),
                    GridEvent::Revert(r, c),
                    self.edit_identity(r, c, cx)
                        && change.is_some_and(|ch| ch.updates.iter().any(|u| u.column == *name)),
                ))
                .item(item(
                    if deleted {
                        "Undo row deletion"
                    } else {
                        "Stage row deletion"
                    }
                    .into(),
                    GridEvent::ToggleDelete(r),
                    keyed,
                ));
            if let Some(meta) = &self.metadata {
                for (i, key) in meta
                    .foreign_keys
                    .iter()
                    .enumerate()
                    .filter(|(_, key)| key.columns.contains(name))
                {
                    let can_follow = rows.changes.is_empty()
                        && !self.pending_inserts
                        && data.foreign_key_values.get(r).is_some_and(|values| {
                            key.columns.iter().all(
                                |k| matches!(values.get(k), Some(v) if !matches!(v,SqlValue::Null)),
                            )
                        });
                    menu = menu.item(item(
                        format!("Follow {} → {}", key.name, key.referenced_table),
                        GridEvent::Follow(r, i),
                        can_follow,
                    ));
                }
            }
        }
        menu.item(
            PopupMenuItem::new("Hide column")
                .disabled(rows.columns.len() <= 1 || self.disabled)
                .on_click(move |_, _, cx| {
                    let _ = owner.update(cx, |g, cx| g.layout(Some(c), cx));
                }),
        )
    }
}

fn copy_menu(
    mut menu: PopupMenu,
    owner: &WeakEntity<Grid>,
    target: Option<(usize, usize)>,
    selected: bool,
) -> PopupMenu {
    for (title, kind) in [
        ("Copy cell", CopyKind::Cell),
        ("Copy row", CopyKind::Row),
        ("Copy results", CopyKind::Results),
    ] {
        let grid = owner.clone();
        menu = menu.item(
            PopupMenuItem::new(title)
                .disabled(!selected && !matches!(kind, CopyKind::Results))
                .on_click(move |_, _, cx| {
                    let _ = grid.update(cx, |grid, cx| grid.copy(kind, target, cx));
                }),
        );
    }
    menu
}

fn row_identity(data: &QueryResults, row: usize) -> bool {
    !data.primary_key_columns.is_empty()
        && data
            .row_keys
            .get(row)
            .is_some_and(|keys| keys.len() == data.primary_key_columns.len())
        && data.row_versions.get(row).is_some_and(|v| !v.is_empty())
}

impl Grid {
    // Editable tables place these controls alongside the WHERE expression.
    pub fn tools(&self, grid: WeakEntity<Self>, cx: &App) -> gpui::Div {
        let rows = self.table.read(cx).delegate();
        let selected = rows.selection.cell.is_some();
        let owner = grid.clone();
        let columns = action_icon("columns", "Choose visible columns", IconName::Columns3)
            .disabled(self.disabled)
            .dropdown_menu(move |mut menu, _, cx| {
                let Some(entity) = owner.upgrade() else {
                    return menu;
                };
                let rows = entity.read(cx).table.read(cx).delegate();
                for (i, name) in rows.data.columns.iter().enumerate() {
                    let grid = owner.clone();
                    let shown = rows.columns.contains(&i);
                    menu = menu.item(
                        PopupMenuItem::new(name.clone())
                            .checked(shown)
                            .disabled(shown && rows.columns.len() == 1)
                            .on_click(move |_, _, cx| {
                                let _ = grid.update(cx, |g, cx| g.layout(Some(i), cx));
                            }),
                    );
                }
                let grid = owner.clone();
                menu.item(
                    PopupMenuItem::new("Reset layout").on_click(move |_, _, cx| {
                        let _ = grid.update(cx, |g, cx| g.layout(None, cx));
                    }),
                )
            });
        let copy = action_icon(
            "copy-menu",
            "Copy",
            if self.copied.is_some() {
                IconName::Check
            } else {
                IconName::Copy
            },
        )
        .dropdown_menu(move |menu, _, _| copy_menu(menu, &grid, None, selected));
        let total = rows.data.rows.len();
        let count = rows.visible.len();
        h_flex()
            .gap_1()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .when(!self.editable || count != total, |bar| {
                bar.child(div().flex_none().px_1().child(if count == total {
                    format!("{total} rows")
                } else {
                    format!("{count}/{total}")
                }))
            })
            .child(
                div().id("search-loaded").w(px(168.)).min_w(px(100.)).child(
                    Input::new(&self.search)
                        .small()
                        .cleanable(true)
                        .prefix(Icon::new(IconName::Search).small())
                        .aria_label("Search loaded rows")
                        .disabled(self.disabled),
                ),
            )
            .child(columns)
            .child(copy)
    }
}

impl Render for Grid {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .when(!self.editable, |v| {
                v.child(
                    h_flex()
                        .id("grid-tools")
                        .flex_none()
                        .overflow_x_scroll()
                        .px_3()
                        .py_1()
                        .child(self.tools(cx.weak_entity(), cx)),
                )
            })
            .child(
                div().flex_1().min_h_0().overflow_hidden().child(
                    DataTable::new(&self.table)
                        .small()
                        .bordered(false)
                        .stripe(true)
                        .accessibility_label("Results"),
                ),
            )
    }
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
            primary_key_columns: vec!["id".into()],
            row_keys: vec![vec![SqlValue::Int("1".into())]],
            row_versions: vec!["version".into()],
            affected_rows: 0,
            truncated: false,
        });
        let mut grid = None;
        let handle = cx.add_window(|window, cx| {
            let view = cx.new(|cx| Grid::new(data, true, window, cx));
            view.update(cx, |view, cx| {
                view.set_metadata(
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
    fn tsv_preserves_quotes_and_newlines() {
        assert_eq!(tsv_cell("line\n\"next\""), "\"line\n\"\"next\"\"\"");
        assert_eq!(tsv_cell("NULL"), "NULL");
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

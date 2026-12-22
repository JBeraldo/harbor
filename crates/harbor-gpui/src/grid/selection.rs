use super::*;

#[derive(Default)]
pub(super) struct Selection {
    pub(super) cell: Option<(usize, usize)>,
    pub(super) rows: BTreeSet<usize>,
    anchor: Option<usize>,
}

impl Selection {
    pub(super) fn select(&mut self, row: usize, column: usize, visible: &[usize], mods: Modifiers) {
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

impl Grid {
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

    pub(super) fn on_table(&mut self, event: &TableEvent, window: &Window, cx: &mut Context<Self>) {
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
        if matches!(event, TableEvent::SelectCell(..))
            && self.table.read(cx).delegate().restoring.is_some()
        {
            let selected = self.table.update(cx, |table, cx| {
                let rows = table.delegate_mut();
                rows.selection = rows.restoring.take().unwrap();
                cx.notify();
                rows.selection.rows.iter().copied().collect()
            });
            cx.emit(GridEvent::Selection(selected));
            cx.notify();
            return;
        }
        let right = matches!(event, TableEvent::RightClickedCell(..));
        if matches!(event, TableEvent::DoubleClickedCell(..)) {
            if self.editable && self.can_edit(r, c, cx) {
                cx.emit(GridEvent::Edit(r, c));
            }
            return;
        }
        let (selected, modifiers) = self.table.update(cx, |table, cx| {
            let rows = table.delegate_mut();
            let modifiers = rows
                .click
                .take()
                .filter(|&(row, col, _)| !right && row == r && col == c)
                .map_or_else(|| window.modifiers(), |(_, _, mods)| mods);
            if right && rows.selection.rows.contains(&r) {
                rows.selection.cell = Some((r, c));
            } else {
                rows.selection.select(r, c, &rows.visible, modifiers);
            }
            cx.notify();
            (rows.selection.rows.iter().copied().collect(), modifiers)
        });
        self.copied = None;
        cx.emit(GridEvent::Selection(selected));
        if !right && !modifiers.control && !modifiers.platform && !modifiers.shift {
            cx.emit(GridEvent::Select(r, c));
        }
        cx.notify();
    }
}

impl Grid {
    pub fn record_position(&self, cx: &App) -> (Option<(usize, usize)>, usize) {
        let rows = self.table.read(cx).delegate();
        let current = rows
            .selection
            .cell
            .map(|(r, _)| r)
            .or_else(|| rows.selection.rows.first().copied());
        (
            current.and_then(|r| rows.visible.iter().position(|&v| v == r).map(|i| (r, i))),
            rows.visible.len(),
        )
    }

    pub fn select_record(&self, index: usize, cx: &mut App) {
        self.table.update(cx, |table, cx| {
            let rows = table.delegate_mut();
            if index >= rows.visible.len() || rows.columns.is_empty() {
                return;
            }
            let col = rows
                .selection
                .cell
                .and_then(|(_, c)| rows.columns.iter().position(|&id| id == c))
                .unwrap_or(0);
            rows.click = Some((rows.visible[index], rows.columns[col], Modifiers::default()));
            table.set_selected_cell(index, col, cx);
            if !table.visible_range().rows().contains(&index) {
                table.scroll_to_row(index, cx);
            }
        });
    }
}

// Retain selection and viewport anchors, never the page of result data.
#[derive(Clone)]
pub(crate) struct GridPosition {
    search: String,
    top: usize,
    left: usize,
    selected: Vec<(usize, Option<Vec<u8>>)>,
    cell: Option<(usize, String)>,
    anchor: Option<usize>,
}

impl Grid {
    pub fn position(&self, cx: &App) -> GridPosition {
        let table = self.table.read(cx);
        let rows = table.delegate();
        let mut budget = 256usize * 1024;
        let selected = rows
            .selection
            .rows
            .iter()
            .filter_map(|&r| {
                let key = rows
                    .data
                    .row_keys
                    .get(r)
                    .filter(|k| !k.is_empty())
                    .map(|k| serde_json::to_vec(k).expect("serializable row keys"));
                budget = budget.checked_sub(key.as_ref().map_or(0, Vec::len))?;
                Some((r, key))
            })
            .collect();
        GridPosition {
            search: self.search.read(cx).value().to_string(),
            top: table.visible_range().rows().start,
            left: table.visible_range().cols().start,
            selected,
            cell: rows
                .selection
                .cell
                .and_then(|(r, c)| Some((r, rows.data.columns.get(c)?.clone()))),
            anchor: rows.selection.anchor,
        }
    }

    pub fn restore_position(&self, pos: GridPosition, w: &mut Window, cx: &mut Context<Self>) {
        if self.search.read(cx).value().as_ref() != pos.search {
            self.search
                .update(cx, |s, cx| s.set_value(pos.search, w, cx));
        }
        // Allow the page refresh and local search to deliver ClearSelection first.
        let table = self.table.clone();
        cx.defer(move |cx| {
            table.update(cx, |table, cx| {
                let rows = table.delegate_mut();
                if rows.visible.is_empty() || rows.columns.is_empty() {
                    return;
                }
                // Index only the saved selection. Wide primary keys from
                // unrelated rows should not be kept while matching positions.
                let mut wanted = HashMap::new();
                let mut matches = Vec::new();
                for (old, key) in pos.selected {
                    if let Some(key) = key {
                        wanted.insert(key, old);
                    } else if rows.visible.contains(&old) {
                        matches.push((old, old));
                    }
                }
                for &r in &rows.visible {
                    if wanted.is_empty() {
                        break;
                    }
                    if let Some(key) = rows.data.row_keys.get(r)
                        && let Ok(bytes) = serde_json::to_vec(key)
                        && let Some(old) = wanted.remove(&bytes)
                    {
                        matches.push((old, r));
                    }
                }
                let mut selection = Selection::default();
                for (old, r) in matches {
                    selection.rows.insert(r);
                    if pos.anchor == Some(old) {
                        selection.anchor = Some(r);
                    }
                    if let Some((id, name)) = &pos.cell
                        && *id == old
                    {
                        selection.cell = rows
                            .data
                            .columns
                            .iter()
                            .position(|n| n == name)
                            .map(|c| (r, c));
                    }
                }
                let top = pos.top.min(rows.visible.len() - 1);
                let left = pos.left.min(rows.columns.len() - 1);
                if let Some(&r) = selection.rows.first() {
                    let (r, c) = selection.cell.unwrap_or((r, rows.columns[0]));
                    let index = rows.visible.iter().position(|&v| v == r).unwrap();
                    let col = rows.columns.iter().position(|&v| v == c).unwrap_or(0);
                    rows.restoring = Some(selection);
                    table.set_selected_cell(index, col, cx);
                }
                table.scroll_to_row(top, cx);
                table.scroll_to_col(left, cx);
            });
        });
    }
}

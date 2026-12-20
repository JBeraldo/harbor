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

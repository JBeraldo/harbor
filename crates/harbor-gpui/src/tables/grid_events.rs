//! Bind the result grid to its table and handle interactions from it.
use super::{Event, Grid, TableSpec, TableView};
use crate::grid::GridEvent;
use gpui_kit::{AppContext, Context, Entity, Window};
use harbor_core::database::{EqualityFilter, QueryResults, SqlValue};
use std::sync::Arc;

impl TableView {
    pub(super) fn update_grid(
        &self,
        data: Arc<QueryResults>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Grid> {
        let grid = if let Some(grid) = &self.grid {
            grid.update(cx, |grid, cx| grid.set_data(data, window, cx));
            grid.clone()
        } else {
            let grid = cx.new(|cx| {
                Grid::new(
                    data,
                    self.connection.info.engine,
                    self.connection.can_edit_rows(&self.spec),
                    window,
                    cx,
                )
            });
            cx.observe(&grid, |_, _, cx| cx.notify()).detach();
            cx.subscribe_in(&grid, window, |this, _, event, window, cx| {
                this.grid_event(event, window, cx)
            })
            .detach();
            grid
        };
        grid.update(cx, |g, cx| {
            g.set_metadata(
                (!self.spec.view).then(|| self.spec.table.clone()),
                self.metadata.clone(),
                cx,
            );
            g.set_sort(
                self.spec.sort_column.as_deref(),
                self.spec.sort_descending,
                cx,
            );
        });
        grid
    }

    fn grid_event(&mut self, event: &GridEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.locked() && !matches!(event, GridEvent::FinishEdit | GridEvent::CopyError(_)) {
            return;
        }
        match *event {
            GridEvent::FinishEdit => self.commit_cell(cx),
            GridEvent::CopyError(ref message) => {
                self.error.clone_from(message);
                cx.emit(Event::Message(message.clone()));
                cx.notify();
            }
            GridEvent::Filter(ref filter) => {
                let mut next = self.spec.clone();
                next.cell_filters.push(filter.clone());
                self.load(next, 0, true, window, cx);
            }
            GridEvent::Sort(c) => {
                let Some(column) = self.data.as_ref().and_then(|d| d.columns.get(c)) else {
                    return;
                };
                let mut next = self.spec.clone();
                let same = next.sort_column.as_ref() == Some(column);
                next.sort_column = (!(same && next.sort_descending)).then(|| column.clone());
                next.sort_descending = same && !next.sort_descending;
                next.filter = self.filter.read(cx).value().to_string();
                self.load(next, 0, true, window, cx);
            }
            GridEvent::Select(r, c) | GridEvent::Inspect(r, c) => {
                if self.record.open && matches!(event, GridEvent::Select(..)) {
                    self.inspection = None;
                    cx.notify();
                } else {
                    self.inspect(r, c, matches!(event, GridEvent::Inspect(..)), window, cx)
                }
            }
            GridEvent::Edit(r, c) => self.edit_cell(r, c, window, cx),
            GridEvent::SetNull(r, c) => self.stage(r, c, None, cx),
            GridEvent::SetEmpty(r, c) => self.stage(r, c, Some(String::new()), cx),
            GridEvent::Revert(r, c) => self.revert(r, c, cx),
            GridEvent::Duplicate(r) => self.insert(Some(r), None, window, cx),
            GridEvent::ToggleDelete(r) => self.toggle_delete(&[r], cx),
            GridEvent::Selection(ref rows) => {
                if rows.is_empty() || self.record.open {
                    self.inspection = None;
                }
                self.selected.clone_from(rows);
                cx.notify();
            }
            GridEvent::Follow(r, k) => self.follow(r, k, cx),
        }
    }

    fn follow(&self, row: usize, key: usize, cx: &mut Context<Self>) {
        if self.blocked() {
            return;
        }
        let Some(fk) = self.metadata.as_ref().and_then(|m| m.foreign_keys.get(key)) else {
            return;
        };
        let Some(values) = self
            .data
            .as_ref()
            .and_then(|d| d.foreign_key_values.get(row))
        else {
            return;
        };
        if fk.columns.is_empty() || fk.columns.len() != fk.referenced_columns.len() {
            return;
        }
        let filters = fk
            .columns
            .iter()
            .zip(&fk.referenced_columns)
            .map(|(name, column)| {
                let value = values.get(name)?;
                (!matches!(value, SqlValue::Null)).then(|| EqualityFilter {
                    column: column.clone(),
                    value: value.clone(),
                })
            })
            .collect::<Option<Vec<_>>>();
        if let Some(equality_filters) = filters {
            cx.emit(Event::FollowTable(
                cx.entity_id(),
                TableSpec {
                    database: fk.referenced_database.clone(),
                    schema: fk.referenced_schema.clone(),
                    table: fk.referenced_table.clone(),
                    equality_filters,
                    ..Default::default()
                },
            ));
        }
    }
}

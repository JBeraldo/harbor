//! Page requests, cursor updates and workspace history restoration.
use super::{Event, TableSpec, TableView};
use gpui_kit::{Context, Window};
use harbor_core::database::TablePageQuery;
use std::sync::Arc;

pub(crate) struct PageLocation {
    spec: TableSpec,
    offset: u64,
    trail: super::cursors::PageTrail,
    position: crate::grid::GridPosition,
}

impl TableView {
    pub(super) fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut next = self.spec.clone();
        next.filter = self.filter.read(cx).value().to_string();
        let reset = next.filter != self.spec.filter;
        self.load(next, if reset { 0 } else { self.offset }, reset, window, cx);
    }

    pub(super) fn load(
        &mut self,
        next: TableSpec,
        offset: u64,
        reset: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.blocked() {
            self.load_page(next, offset, reset, None, window, cx);
        }
    }

    pub(crate) fn can_restore_page(&self) -> bool {
        !self.blocked() && self.grid.is_some() && !self.spec.ddl && self.schema.is_none()
    }

    pub(crate) fn restore_page(
        &mut self,
        target: Arc<PageLocation>,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_restore_page() {
            return;
        }
        self.load_page(
            target.spec.clone(),
            target.offset,
            true,
            Some((target, forward)),
            window,
            cx,
        );
    }

    pub(super) fn load_page(
        &mut self,
        next: TableSpec,
        offset: u64,
        reset: bool,
        restore: Option<(Arc<PageLocation>, bool)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.deferred = false;
        let session = self.connection.session.clone();
        let cursor = if reset {
            None
        } else {
            self.cursors.get(offset)
        };
        let previous = self
            .grid
            .as_ref()
            .filter(|_| reset || offset != self.offset)
            .map(|grid| {
                Arc::new(PageLocation {
                    spec: self.spec.clone(),
                    offset: self.offset,
                    trail: self.trail.clone(),
                    position: grid.read(cx).position(cx),
                })
            });
        self.inspection = None;
        self.run(
            "Loading table data…",
            window,
            cx,
            move || {
                let page = session.read_page(
                    TablePageQuery {
                        database: &next.database,
                        schema: next.schema.as_deref(),
                        table: &next.table,
                        filter_expression: Some(next.filter.trim()).filter(|s| !s.is_empty()),
                        sort_column: next.sort_column.as_deref(),
                        sort_descending: next.sort_descending,
                        page_size: next.page_size,
                        offset,
                        equality_filters: &next.equality_filters,
                        cell_filters: &next.cell_filters,
                        cursor: cursor.as_deref(),
                    },
                    reset,
                )?;
                Ok((next, page))
            },
            move |this, (spec, page), window, cx| {
                let meta = page.metadata;
                let data = page.results;
                if reset {
                    this.cursors.clear();
                }
                if let Some((target, _)) = &restore {
                    this.trail.clone_from(&target.trail);
                } else {
                    this.trail.moved(this.offset, offset, spec.page_size as u64);
                }
                this.next_offset = page.next_offset;
                this.cursors.advance(offset, page.next_offset, page.cursor);
                this.offset = offset;
                this.spec = spec;
                this.selected.clear();
                this.filter_completions.update(cx, |list, _| {
                    list.delegate_mut().set_columns(
                        this.spec.table.clone(),
                        meta.columns
                            .iter()
                            .map(|column| column.name.clone())
                            .collect(),
                    );
                });
                this.metadata = Some(meta);
                let data = Arc::new(data);
                this.data = Some(data.clone());
                let grid = this.update_grid(data, window, cx);
                if let Some((target, _)) = &restore {
                    this.filter.update(cx, |filter, cx| {
                        filter.set_value(this.spec.filter.clone(), window, cx)
                    });
                    grid.update(cx, |grid, cx| {
                        grid.restore_position(target.position.clone(), window, cx)
                    });
                }
                this.grid = Some(grid);
                if let Some(previous) = previous {
                    cx.emit(Event::PageChanged {
                        table: cx.entity_id(),
                        previous,
                        restore,
                    });
                }
            },
        );
    }
}

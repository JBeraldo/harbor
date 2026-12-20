use crate::components::action_icon;
use gpui_kit::TestSupportExt;
use gpui_kit::{
    assets::IconName,
    component::{
        ActiveTheme, Icon, Selectable,
        menu::{DropdownMenu, PopupMenuItem},
    },
};
mod changes;
mod completion;
mod cursors;
mod recovery;
mod schema;
pub(crate) use recovery::RowDraft;
mod transfer;

use crate::{
    Connection, Event, TableSpec,
    grid::{Grid, GridEvent},
};
use changes::{ChangePanel, Changes, Inspection};
use completion::FilterCompletions;
use gpui_kit::{
    App, AppContext, Context, Entity, EventEmitter, IntoElement, Window,
    component::{
        Disableable, Sizable,
        button::{Button, ButtonVariants},
        h_flex,
        input::{Editor, EditorState, Input, InputEvent, InputState, Textarea, TextareaState},
        list::ListState,
        v_flex,
    },
    div,
    prelude::*,
    px, relative,
};
use harbor_core::{
    database::{EqualityFilter, PageCursor, QueryResults, SqlValue, TablePageQuery},
    error::DatabaseError,
    table::metadata::TableMetadata,
};
use schema::Schema;
use std::{collections::BTreeMap, sync::Arc};
use transfer::Csv;

use crate::components::{button as btn, hint, toolbar_row as row};

pub struct TableView {
    spec: TableSpec,
    connection: Connection,
    filter: Entity<InputState>,
    filter_completions: Entity<ListState<FilterCompletions>>,
    offset: u64,
    cursors: cursors::Cursors,
    busy: Option<&'static str>,
    error: String,
    metadata: Option<TableMetadata>,
    data: Option<Arc<QueryResults>>,
    grid: Option<Entity<Grid>>,
    selected: Vec<usize>,
    changes: Changes,
    recovered: Option<RowDraft>,
    inspection: Option<Inspection>,
    dock_right: bool,
    panel: Option<ChangePanel>,
    ddl: Option<Entity<EditorState>>,
    schema: Option<Schema>,
    session_busy: bool,
    csv: Option<Csv>,
}

impl EventEmitter<Event> for TableView {}

impl TableView {
    pub fn new(
        mut spec: TableSpec,
        connection: Connection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        if !matches!(spec.page_size, 50 | 100 | 250 | 500) {
            spec.page_size = 500;
        }
        let filter = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("WHERE expression")
                .default_value(spec.filter.clone())
        });
        let filter_completions = cx.new(|cx| {
            ListState::new(
                FilterCompletions::new(filter.clone(), connection.info.engine),
                window,
                cx,
            )
        });
        cx.subscribe_in(&filter, window, |this, _, event, window, cx| match event {
            InputEvent::PressEnter { .. } => this.refresh(window, cx),
            InputEvent::Change => cx.notify(),
            _ => {}
        })
        .detach();
        let mut view = Self {
            spec,
            connection,
            filter,
            filter_completions,
            offset: 0,
            cursors: Default::default(),
            busy: None,
            error: String::new(),
            metadata: None,
            data: None,
            grid: None,
            selected: vec![],
            changes: Changes::default(),
            recovered: None,
            inspection: None,
            dock_right: false,
            panel: None,
            ddl: None,
            schema: None,
            session_busy: false,
            csv: None,
        };
        if view.spec.ddl {
            view.show_ddl(window, cx);
        } else {
            view.refresh(window, cx);
        }
        view
    }

    pub fn spec(&self) -> TableSpec {
        self.spec.clone()
    }
    pub fn busy(&self) -> bool {
        self.busy.is_some()
    }
    pub fn dirty(&self) -> bool {
        self.changes.count() > 0 || self.recovered.is_some()
    }
    pub fn editing(&self) -> bool {
        matches!(
            self.panel,
            Some(ChangePanel::Cell(_) | ChangePanel::Insert(_))
        )
    }
    pub fn set_dock_right(&mut self, right: bool, cx: &mut Context<Self>) {
        if self.dock_right != right {
            self.dock_right = right;
            cx.notify();
        }
    }

    pub fn set_session_busy(&mut self, value: bool, cx: &mut Context<Self>) {
        if value != self.session_busy {
            self.session_busy = value;
            if let Some(grid) = &self.grid {
                grid.update(cx, |grid, cx| grid.set_disabled(self.locked(), cx));
            }
            cx.notify();
        }
    }
    fn locked(&self) -> bool {
        self.recovered.is_some()
            || self.session_busy
            || self.busy()
            || self.panel.is_some()
            || self.csv.is_some()
    }
    fn blocked(&self) -> bool {
        self.locked() || self.dirty()
    }
    fn changed(&self, cx: &mut Context<Self>) {
        if let Some(grid) = &self.grid {
            grid.update(cx, |grid, cx| grid.set_disabled(self.locked(), cx));
        }
        cx.emit(Event::ActivityChanged);
        cx.notify();
    }

    // One outstanding operation per table. The UI never blocks on the session mutex.
    fn run<T: Send + 'static>(
        &mut self,
        status: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
        task: impl FnOnce() -> Result<T, DatabaseError> + Send + 'static,
        done: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if self.busy() {
            return;
        }
        self.busy = Some(status);
        self.error.clear();
        self.changed(cx);
        crate::background::run(window, cx, task, move |this, result, window, cx| {
            this.busy = None;
            match result {
                Ok(value) => done(this, value, window, cx),
                Err(error) => {
                    let error = error.to_string();
                    cx.emit(Event::Message(error.clone()));
                    this.error = error;
                }
            }
            this.changed(cx);
        });
    }

    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut next = self.spec.clone();
        next.filter = self.filter.read(cx).value().to_string();
        let reset = next.filter != self.spec.filter;
        self.load(next, if reset { 0 } else { self.offset }, reset, window, cx);
    }

    fn load(
        &mut self,
        next: TableSpec,
        offset: u64,
        reset: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.blocked() {
            return;
        }
        let session = self.connection.session.clone();
        let cursor = if reset {
            None
        } else {
            self.cursors.get(offset)
        };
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
                Ok((next, page.metadata, page.results, page.cursor))
            },
            move |this, (spec, meta, data, cursor), window, cx| {
                if reset {
                    this.cursors.clear();
                }
                this.cursors.advance(offset, spec.page_size, cursor);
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
                let grid = if let Some(grid) = &this.grid {
                    grid.update(cx, |grid, cx| grid.set_data(data, window, cx));
                    grid.clone()
                } else {
                    let grid = cx.new(|cx| {
                        Grid::new(
                            data,
                            this.connection.info.engine,
                            this.connection.can_edit_rows(&this.spec),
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
                        (!this.spec.view).then(|| this.spec.table.clone()),
                        this.metadata.clone(),
                        cx,
                    );
                    g.set_sort(
                        this.spec.sort_column.as_deref(),
                        this.spec.sort_descending,
                        cx,
                    );
                });
                this.grid = Some(grid);
            },
        );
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
                self.inspect(r, c, matches!(event, GridEvent::Inspect(..)), window, cx)
            }
            GridEvent::Edit(r, c) => self.edit_cell(r, c, false, window, cx),
            GridEvent::SetNull(r, c) => self.stage(r, c, None, cx),
            GridEvent::SetEmpty(r, c) => self.stage(r, c, Some(String::new()), cx),
            GridEvent::Revert(r, c) => self.revert(r, c, cx),
            GridEvent::Duplicate(r) => self.insert(Some(r), None, window, cx),
            GridEvent::ToggleDelete(r) => self.toggle_delete(&[r], cx),
            GridEvent::Selection(ref rows) => {
                if rows.is_empty() {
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
            cx.emit(Event::OpenTable(TableSpec {
                database: fk.referenced_database.clone(),
                schema: fk.referenced_schema.clone(),
                table: fk.referenced_table.clone(),
                equality_filters,
                ..Default::default()
            }));
        }
    }

    pub fn show_ddl(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.blocked() {
            return;
        }
        self.schema = None;
        self.spec.ddl = true;
        let spec = self.spec.clone();
        let session = self.connection.session.clone();
        self.run(
            "Loading table definition…",
            window,
            cx,
            move || session.table_ddl(spec.namespace(), &spec.table),
            |this, ddl, window, cx| {
                this.ddl = Some(cx.new(|cx| {
                    EditorState::new(window, cx)
                        .language("sql")
                        .line_number(true)
                        .default_value(ddl)
                }));
            },
        );
    }

    pub fn show_data(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.blocked() {
            return;
        }
        self.schema = None;
        self.spec.ddl = false;
        self.error.clear();
        if self.data.is_none() {
            self.refresh(window, cx);
        } else {
            self.changed(cx);
        }
    }

    fn pagination(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.data.as_ref().map_or(0, |d| d.rows.len());
        let size = self.spec.page_size as u64;
        let blocked = self.blocked() || self.filter.read(cx).value().as_ref() != self.spec.filter;
        let start = if count == 0 { 0 } else { self.offset + 1 };
        row()
            .id("page-tools")
            .test_support()
            .overflow_x_scroll()
            .child(
                action_icon("prev", "Previous page", IconName::ChevronLeft)
                    .disabled(blocked || self.offset == 0)
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.load(
                            this.spec.clone(),
                            this.offset.saturating_sub(size),
                            false,
                            w,
                            cx,
                        )
                    })),
            )
            .child(hint(
                cx,
                format!(
                    "Page {} · rows {start}–{}",
                    self.offset / size + 1,
                    self.offset + count as u64
                ),
            ))
            .child(
                action_icon("next", "Next page", IconName::ChevronRight)
                    .disabled(blocked || !self.data.as_ref().is_some_and(|d| d.truncated))
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.load(this.spec.clone(), this.offset + size, false, w, cx)
                    })),
            )
            .child(div().flex_1())
            .child(hint(cx, "Rows per page"))
            .child(
                h_flex()
                    .flex_none()
                    .p(px(2.))
                    .rounded(px(10.))
                    .bg(cx.theme().foreground.opacity(0.065))
                    .children([50, 100, 250, 500].into_iter().map(|n| {
                        Button::new(("size", n))
                            .ghost()
                            .xsmall()
                            .w(px(36.))
                            .rounded(px(8.))
                            .label(n.to_string())
                            .disabled(blocked)
                            .selected(n == self.spec.page_size)
                            .when(n == self.spec.page_size, |b| {
                                b.bg(cx.theme().tab_active).text_color(cx.theme().link)
                            })
                            .on_click(cx.listener(move |this, _, w, cx| {
                                let mut spec = this.spec.clone();
                                spec.page_size = n;
                                this.load(spec, 0, true, w, cx);
                            }))
                    })),
            )
    }

    fn filters(&self, cx: &Context<Self>) -> impl IntoElement {
        let blocked = self.blocked();
        let value = self.filter.read(cx).value();
        let changed = value.as_ref() != self.spec.filter;
        row()
            .id("table-filters")
            .overflow_x_scroll()
            .pt_0()
            .pb_2()
            .gap_1()
            .child(
                div()
                    .id("where-input")
                    .test_support()
                    .flex_1()
                    .min_w(px(112.))
                    .child(
                        Input::new(&self.filter)
                            .list(&self.filter_completions)
                            .small()
                            .prefix(Icon::new(IconName::ListFilter).small().text_color(
                                if self.spec.filter.is_empty() {
                                    cx.theme().muted_foreground
                                } else {
                                    cx.theme().link
                                },
                            ))
                            .aria_label("WHERE filter expression")
                            .disabled(blocked),
                    ),
            )
            .when(!value.is_empty() || !self.spec.filter.is_empty(), |bar| {
                bar.child(
                    action_icon("clear", "Clear filter", IconName::X)
                        .disabled(blocked)
                        .on_click(cx.listener(|this, _, w, cx| {
                            this.filter
                                .update(cx, |state, cx| state.set_value("", w, cx));
                            this.refresh(w, cx);
                        })),
                )
            })
            .when(changed, |bar| {
                bar.child(
                    action_icon("filter", "Apply filter (Return)", IconName::ArrowRight)
                        .primary()
                        .disabled(blocked)
                        .on_click(cx.listener(|this, _, w, cx| this.refresh(w, cx))),
                )
            })
            .when_some(self.grid.as_ref(), |bar, grid| {
                bar.child(grid.read(cx).tools(grid.downgrade(), cx))
            })
    }

    fn table_header(&self, cx: &Context<Self>) -> impl IntoElement {
        let blocked = self.blocked();
        let ddl = self.spec.ddl;
        let structure = self.schema.is_some();
        let data = !ddl && !structure;
        let show_more = self.metadata.is_some();
        let transfers = !self.spec.view;
        let mode = |id, label: &'static str, icon, active| {
            action_icon(id, label, icon)
                .selected(active)
                .disabled(blocked)
                .when(active, |b| {
                    b.bg(cx.theme().tab_active)
                        .text_color(cx.theme().link)
                        .shadow_xs()
                })
        };
        let owner = cx.weak_entity();
        let more = action_icon(
            "table-more",
            if transfers {
                "Import, export and SQL actions"
            } else {
                "Generate SQL"
            },
            IconName::Ellipsis,
        )
        .disabled(self.locked())
        .dropdown_menu(move |menu, _, cx| {
            let mut menu =
                crate::components::action_menu(menu).accessibility_label("Table actions");
            let Some(view) = owner.upgrade() else {
                return menu;
            };
            let blocked = view.read(cx).blocked();
            if view.read(cx).dirty() {
                let table = owner.clone();
                menu = menu
                    .item(
                        PopupMenuItem::new("Review changes")
                            .icon(IconName::FileDiff)
                            .on_click(move |_, w, cx| {
                                let _ = table.update(cx, |this, cx| this.review(w, cx));
                            }),
                    )
                    .separator();
            }
            if transfers {
                for (label, icon, import, ext) in [
                    ("Import CSV…", IconName::Upload, true, "csv"),
                    ("Export CSV…", IconName::FileSpreadsheet, false, "csv"),
                    ("Export JSON…", IconName::FileBraces, false, "json"),
                    ("Export SQL inserts…", IconName::FileCode, false, "sql"),
                ] {
                    let table = owner.clone();
                    menu = menu.item(
                        PopupMenuItem::new(label)
                            .icon(icon)
                            .disabled(
                                blocked || (import && view.read(cx).connection.session.read_only()),
                            )
                            .on_click(move |_, w, cx| {
                                let _ = table.update(cx, |this, cx| {
                                    this.choose_transfer(import, ext, w, cx)
                                });
                            }),
                    );
                }
                menu = menu.separator();
            }
            for (label, insert) in [("Generate SELECT", false), ("Generate INSERT", true)] {
                if insert && view.read(cx).spec.view {
                    continue;
                }
                let table = owner.clone();
                menu = menu.item(
                    PopupMenuItem::new(label)
                        .icon(IconName::SquareTerminal)
                        .on_click(move |_, _, cx| {
                            let _ = table.update(cx, |this, cx| this.generate(insert, cx));
                        }),
                );
            }
            menu
        });
        row()
            .id("table-header")
            .h(px(48.))
            .overflow_x_scroll()
            .child(
                h_flex()
                    .flex_1()
                    .min_w(px(80.))
                    .gap_1()
                    .child(
                        Icon::new(IconName::Table2)
                            .small()
                            .text_color(cx.theme().link),
                    )
                    .child(
                        hint(cx, self.spec.qualifier().to_owned())
                            .max_w(relative(0.35))
                            .truncate(),
                    )
                    .child(
                        Icon::new(IconName::ChevronRight)
                            .xsmall()
                            .text_color(cx.theme().muted_foreground),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_size(px(14.))
                            .child(self.spec.table.clone()),
                    )
                    .when_some(self.busy, |bar, text| bar.child(hint(cx, text).flex_none())),
            )
            .when(data, |bar| {
                bar.when(self.connection.can_edit_rows(&self.spec), |b| {
                    b.child(self.row_actions(cx))
                })
                .child(
                    action_icon("refresh", "Refresh table", IconName::RefreshCw)
                        .disabled(blocked)
                        .on_click(cx.listener(|this, _, w, cx| this.refresh(w, cx))),
                )
            })
            .when(show_more, |bar| bar.child(more))
            .when(data || show_more, |bar| {
                bar.child(div().w(px(1.)).h(px(16.)).bg(cx.theme().border))
            })
            .child(
                h_flex()
                    .flex_none()
                    .p(px(2.))
                    .rounded(px(11.))
                    .bg(cx.theme().foreground.opacity(0.065))
                    .child(mode("data", "Table data", IconName::Table2, data).on_click(
                        cx.listener(move |this, _, w, cx| {
                            if !data {
                                this.show_data(w, cx)
                            }
                        }),
                    ))
                    .child(
                        mode("structure", "Structure", IconName::ListTree, structure).on_click(
                            cx.listener(move |this, _, w, cx| {
                                if !structure {
                                    this.show_structure(w, cx)
                                }
                            }),
                        ),
                    )
                    .child(
                        mode("ddl", "Table definition (DDL)", IconName::FileCode, ddl).on_click(
                            cx.listener(move |this, _, w, cx| {
                                if !ddl {
                                    this.show_ddl(w, cx)
                                }
                            }),
                        ),
                    ),
            )
    }

    fn cell_filter_chips(&self, cx: &Context<Self>) -> impl IntoElement {
        let blocked = self.blocked();
        h_flex().flex_wrap().gap_1().px_2().py_1().children(
            self.spec
                .cell_filters
                .iter()
                .enumerate()
                .map(|(i, filter)| {
                    use harbor_core::database::FilterOp;
                    let op = match filter.op {
                        FilterOp::Equal => "=",
                        FilterOp::NotEqual => "≠",
                        FilterOp::Contains => "contains",
                        FilterOp::IsNull => "IS NULL",
                        FilterOp::IsNotNull => "IS NOT NULL",
                    };
                    let value = match &filter.value {
                        SqlValue::Text(s) => format!(" {s:?}"),
                        SqlValue::Int(s) | SqlValue::UInt(s) | SqlValue::Double(s) => {
                            format!(" {s}")
                        }
                        _ => String::new(),
                    };
                    let label = format!("{} {op}{value}", filter.column);
                    Button::new(("remove-cell-filter", i))
                        .small()
                        .outline()
                        .child(div().max_w(px(260.)).truncate().child(label.clone()))
                        .icon(IconName::X)
                        .tooltip(format!("Remove filter · {label}"))
                        .disabled(blocked)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let mut next = this.spec.clone();
                            next.cell_filters.remove(i);
                            this.load(next, 0, true, window, cx);
                        }))
                }),
        )
    }

    fn data_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let blocked = self.blocked();
        let relation = !self.spec.equality_filters.is_empty();
        let inspector = self.inspection.as_ref().map(|i| self.inspector_view(i, cx));
        let mut area = h_flex().flex_1().min_h_0().min_w_0().items_stretch();
        let mut inspector = inspector;
        if self.dock_right {
            area = area.children(inspector.take());
        }
        area = area
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .children(self.grid.clone()),
            )
            .children(inspector);
        v_flex()
            .flex_1()
            .min_h_0()
            .child(self.filters(cx))
            .when(!self.spec.cell_filters.is_empty(), |v| v.child(self.cell_filter_chips(cx)))
            .when(relation, |v| {
                let columns = self.spec.equality_filters.iter().map(|f| f.column.as_str()).collect::<Vec<_>>().join(" + ");
                v.child(row().child(hint(cx, format!("Related row · {columns}")))
                    .child(action_icon("clear-fk", "Clear related-row filter", IconName::X)
                        .disabled(blocked)
                        .on_click(cx.listener(|this, _, w, cx| {
                            let mut spec = this.spec.clone();
                            spec.equality_filters.clear();
                            spec.filter = this.filter.read(cx).value().to_string();
                            this.load(spec, 0, true, w, cx);
                        }))))
            })
            .when(self.connection.can_edit_rows(&self.spec) && self.data.as_ref().is_some_and(|d| d.primary_key_columns.is_empty()), |v| {
                v.child(hint(cx, "No primary key. Existing rows are read-only. New rows can still be inserted."))
            })
            .when(self.dirty(), |v| v.child(self.pending_inserts(cx)))
            .child(area)
            .child(self.pagination(cx))
    }
}

impl Render for TableView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let blocked = self.blocked();
        let ddl = self.spec.ddl;
        let mut page = v_flex()
            .size_full()
            .min_w_0()
            .min_h_0()
            .when(self.editing(), |v| {
                v.capture_action(
                    cx.listener(|this, _: &gpui::component::input::Escape, _, cx| {
                        this.cancel_editor(cx);
                        cx.stop_propagation();
                    }),
                )
            })
            .when(self.inline_editor(), |v| {
                v.capture_action(cx.listener(
                    |this, _: &gpui::component::input::IndentInline, w, cx| {
                        this.move_field(false, w, cx)
                    },
                ))
                .capture_action(cx.listener(
                    |this, _: &gpui::component::input::OutdentInline, w, cx| {
                        this.move_field(true, w, cx)
                    },
                ))
            })
            .child(self.table_header(cx))
            .when(self.recovered.is_some() && self.panel.is_none(), |v| {
                v.child(self.recovery_bar(cx))
            })
            .when(!self.error.is_empty(), |v| {
                v.child(
                    div()
                        .px_3()
                        .py_1()
                        .text_color(cx.theme().danger)
                        .child(self.error.clone()),
                )
            });
        if let Some(csv) = &self.csv {
            page = page.child(self.csv_view(csv, cx));
        } else if let Some(panel) = &self.panel
            && !self.inline_editor()
        {
            page = page.child(self.panel_view(panel, cx));
        } else if let Some(schema) = &self.schema {
            page = page.child(self.schema_view(schema, cx));
        } else if ddl {
            page = page.child(
                row()
                    .child(hint(
                        cx,
                        if self.spec.view {
                            "View definition"
                        } else {
                            "Table definition"
                        },
                    ))
                    .child(
                        btn("refresh-ddl", "Refresh table definition")
                            .disabled(blocked)
                            .on_click(cx.listener(|this, _, w, cx| this.show_ddl(w, cx))),
                    ),
            );
            if let Some(ddl) = &self.ddl {
                page = page.child(
                    div().flex_1().min_h_0().child(
                        Editor::new(ddl)
                            .h(relative(1.))
                            .readonly(true)
                            .aria_label("Table definition"),
                    ),
                );
            }
        } else {
            page = page.child(self.data_view(cx));
        }
        page
    }
}

#[cfg(test)]
mod database_ui_tests;

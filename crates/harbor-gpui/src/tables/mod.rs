mod changes;
mod completion;
mod cursors;
mod grid_events;
mod paging;
mod recovery;
mod schema;
mod transfer;
mod view;

pub(crate) use paging::PageLocation;
pub(crate) use recovery::RowDraft;

use crate::{
    Connection, Event, TableSpec,
    components::{action_icon, button as btn, hint, toolbar_row as row},
    grid::Grid,
};
use changes::{ChangePanel, Changes, Inspection};
use completion::FilterCompletions;
use gpui_kit::{
    App, AppContext, Context, Entity, EventEmitter, IntoElement, TestSupportExt, Window,
    assets::IconName,
    component::{
        ActiveTheme, Disableable, Icon, Sizable,
        button::{Button, ButtonVariants},
        h_flex,
        input::{EditorState, Input, InputEvent, InputState, Textarea, TextareaState},
        list::ListState,
        menu::{DropdownMenu, PopupMenuItem},
        v_flex,
    },
    div,
    prelude::*,
    px, relative,
};
use harbor_core::{
    database::{PageCursor, QueryResults},
    error::DatabaseError,
    table::metadata::TableMetadata,
};
use schema::Schema;
use std::{collections::BTreeMap, sync::Arc};
use transfer::Csv;

pub struct TableView {
    spec: TableSpec,
    connection: Connection,
    filter: Entity<InputState>,
    filter_completions: Entity<ListState<FilterCompletions>>,
    offset: u64,
    next_offset: Option<u64>,
    trail: cursors::PageTrail,
    deferred: bool,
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
    record: changes::Record,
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
        spec: TableSpec,
        connection: Connection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self::deferred(spec, connection, window, cx);
        view.load_initial(window, cx);
        view
    }

    pub(crate) fn deferred(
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
        Self {
            spec,
            connection,
            filter,
            filter_completions,
            offset: 0,
            next_offset: None,
            trail: Default::default(),
            deferred: true,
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
            record: Default::default(),
            dock_right: false,
            panel: None,
            ddl: None,
            schema: None,
            session_busy: false,
            csv: None,
        }
    }

    // A recovered draft locks user actions but must not prevent the first
    // read. It stays attached to the view throughout loading and autosave.
    fn load_initial(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.deferred || self.session_busy {
            return;
        }
        if self.spec.ddl {
            self.load_ddl(window, cx);
        } else {
            self.load_page(self.spec.clone(), 0, false, None, window, cx);
        }
    }

    #[cfg(test)]
    pub(crate) fn awaiting_first_read(&self) -> bool {
        self.deferred
    }

    #[cfg(test)]
    pub(crate) fn loaded_ids(&self) -> Vec<usize> {
        self.data
            .as_ref()
            .unwrap()
            .rows
            .iter()
            .map(|row| row[0].parse().unwrap())
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn selected_rows(&self) -> &[usize] {
        &self.selected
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

    pub fn show_ddl(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.blocked() {
            return;
        }
        self.load_ddl(window, cx);
    }

    fn load_ddl(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.deferred = false;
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
}

#[cfg(test)]
mod database_ui_tests;

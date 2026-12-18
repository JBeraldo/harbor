use super::*;
use gpui_kit::{
    IntoElement, ParentElement, Render, SharedString, Styled,
    component::{
        ActiveTheme, Sizable, WindowExt,
        button::{Button, ButtonVariants},
        checkbox::Checkbox,
        h_flex, v_flex,
    },
    div,
    prelude::*,
    px,
};
use harbor_core::session::BackupOptions;
use std::{collections::BTreeSet, sync::Arc};

struct BackupPanel {
    postgres: bool,
    options: BackupOptions,
    tables: Option<Vec<String>>,
    selected: BTreeSet<String>,
    error: Option<String>,
}

impl Workspace {
    pub(super) fn open_backup(&mut self, db: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.activity(cx).busy() || self.activity(cx).table_dirty() || self.prompting {
            return;
        }
        let Some(conn) = self.connection.clone() else {
            return;
        };
        if conn.info.engine == harbor_core::connection::DatabaseEngine::Sqlite {
            self.database_file(
                database::Operation::Backup(db, BackupOptions::default()),
                window,
                cx,
            );
            return;
        }
        let postgres = conn.info.engine == harbor_core::connection::DatabaseEngine::Postgres;
        let panel = cx.new(|_| BackupPanel {
            postgres,
            options: BackupOptions::default(),
            tables: None,
            selected: BTreeSet::new(),
            error: None,
        });
        let session = conn.session.clone();
        let database = db.clone();
        let task = cx.background_spawn(async move {
            if postgres {
                let catalog = session.explorer_catalog(&database)?;
                let objects = catalog
                    .tables
                    .into_iter()
                    .chain(catalog.views)
                    .collect::<Vec<_>>();
                Ok((catalog.schema, objects))
            } else {
                session.list_tables(&database).map(|tables| (None, tables))
            }
        });
        let handle = panel.clone();
        cx.spawn_in(window, async move |_, cx| {
            let result = task.await;
            handle.update(cx, |panel, cx| {
                match result {
                    Ok((schema, tables)) => {
                        panel.options.schema = schema;
                        panel.selected = tables.iter().cloned().collect();
                        panel.tables = Some(tables);
                    }
                    Err(error) => {
                        panel.error = Some(format!("Could not load tables and views: {error}"))
                    }
                }
                cx.notify();
            });
        })
        .detach();
        let owner = cx.entity().downgrade();
        let expected = conn.session;
        window.open_dialog(cx, move |dialog, _, cx| {
            let handle = panel.clone();
            let owner = owner.clone();
            let expected = expected.clone();
            let db = db.clone();
            let title = format!("Back up · {db}");
            let footer = h_flex().w_full().justify_end().gap_2()
                .child(Button::new("backup-cancel").label("Cancel").on_click(|_, window, cx| window.close_dialog(cx)))
                .child(Button::new("backup-continue").primary().label("Choose file…").on_click(move |_, window, cx| {
                    let Some(workspace) = owner.upgrade() else { return; };
                    if workspace.read(cx).connection.as_ref().is_none_or(|connection| !Arc::ptr_eq(&connection.session, &expected)) || workspace.read(cx).activity(cx).busy() || workspace.read(cx).activity(cx).table_dirty() {
                        handle.update(cx, |panel, cx| { panel.error = Some("The connection changed or another operation is active. Close this dialog and try again.".into()); cx.notify(); });
                        return;
                    }
                    let options = handle.update(cx, |panel, cx| {
                        let Some(tables) = &panel.tables else { panel.error = Some("Wait for tables to load.".into()); cx.notify(); return None; };
                        if !panel.options.structure && !panel.options.data { panel.error = Some("Select structure, data, or both.".into()); cx.notify(); return None; }
                        if !tables.is_empty() && panel.selected.is_empty() { panel.error = Some("Select at least one table or view.".into()); cx.notify(); return None; }
                        let mut options = panel.options.clone();
                        options.tables = if panel.selected.len() == tables.len() { None } else { Some(panel.selected.iter().cloned().collect()) };
                        Some(options)
                    });
                    if let Some(options) = options {
                        window.close_dialog(cx);
                        workspace.update(cx, |workspace, cx| workspace.database_file(database::Operation::Backup(db.clone(), options), window, cx));
                    }
                }));
            crate::components::dialog_surface(dialog, cx).title(title).width(px(620.)).centered().footer(footer).child(panel.clone())
        });
    }
}

impl Render for BackupPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut options = v_flex().gap_2();
        for (id, label, checked) in [
            (
                "structure",
                "Table and view structure",
                self.options.structure,
            ),
            ("data", "Table data", self.options.data),
            (
                "routines",
                "Stored procedures and functions",
                self.options.routines,
            ),
            ("events", "Events", self.options.events),
            ("triggers", "Triggers", self.options.triggers),
            (
                "drop",
                "Add DROP TABLE statements",
                self.options.drop_tables,
            ),
            (
                "extended",
                "Combine rows in INSERT statements",
                self.options.extended_insert,
            ),
            (
                "transaction",
                "Use a single transaction for a consistent snapshot",
                self.options.single_transaction,
            ),
        ] {
            if self.postgres && !matches!(id, "structure" | "data" | "drop") {
                continue;
            }
            let label = if self.postgres && id == "drop" {
                "Drop existing objects before recreating them"
            } else {
                label
            };
            options = options.child(Checkbox::new(id).label(label).checked(checked).on_click(
                cx.listener(move |this, checked: &bool, _, cx| {
                    match id {
                        "structure" => this.options.structure = *checked,
                        "data" => this.options.data = *checked,
                        "routines" => this.options.routines = *checked,
                        "events" => this.options.events = *checked,
                        "triggers" => this.options.triggers = *checked,
                        "drop" => this.options.drop_tables = *checked,
                        "extended" => this.options.extended_insert = *checked,
                        "transaction" => this.options.single_transaction = *checked,
                        _ => {}
                    }
                    this.error = None;
                    cx.notify();
                }),
            ));
        }
        let mut list = v_flex().gap_1();
        if let Some(tables) = &self.tables {
            if self.postgres {
                list = list.child(format!("Showing schema {}. Select all to back up the entire database across all schemas.", self.options.schema.as_deref().unwrap_or_default()));
            }
            if tables.is_empty() {
                list = list.child("No tables or views in this database.");
            }
            for (index, table) in tables.iter().enumerate() {
                let name = table.clone();
                list = list.child(
                    Checkbox::new(SharedString::from(format!("backup-table-{index}")))
                        .label(SharedString::from(table.clone()))
                        .checked(self.selected.contains(table))
                        .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                            if *checked {
                                this.selected.insert(name.clone());
                            } else {
                                this.selected.remove(&name);
                            }
                            this.error = None;
                            cx.notify();
                        })),
                );
            }
        } else if self.error.is_none() {
            list = list.child("Loading tables and views…");
        }
        v_flex().gap_3()
            .child(div().font_weight(gpui_kit::FontWeight::SEMIBOLD).child("Contents"))
            .child(options)
            .child(h_flex().items_center().justify_between().child(div().font_weight(gpui_kit::FontWeight::SEMIBOLD).child("Tables and views"))
                .child(h_flex().gap_2()
                    .child(Button::new("backup-all").small().label("Select all").on_click(cx.listener(|this, _, _, cx| { if let Some(tables) = &this.tables { this.selected = tables.iter().cloned().collect(); } cx.notify(); })))
                    .child(Button::new("backup-none").small().label("Clear").on_click(cx.listener(|this, _, _, cx| { this.selected.clear(); cx.notify(); })))))
            .child(div().id("backup-table-list").max_h(px(180.)).overflow_y_scroll().child(list))
            .child(crate::components::hint(cx, if self.postgres {"Requires pg_dump. Selected tables may depend on objects outside the dump. Ownership and grants are excluded."}else{"Routines and events apply to the whole database. A single transaction protects transactional tables only."}))
            .when_some(self.error.clone(), |view, error| view.child(div().text_color(cx.theme().danger).child(error)))
    }
}

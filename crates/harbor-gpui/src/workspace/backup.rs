use super::*;
use crate::components::{dialog_action, dialog_footer, hint, open_dialog, text_action};
use gpui_kit::{
    IntoElement, ParentElement, Render, SharedString, Styled,
    component::{
        ActiveTheme, Disableable, WindowExt, button::ButtonVariants, checkbox::Checkbox, h_flex,
        v_flex,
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
    pub(super) fn open_backup(
        &mut self,
        source: SourceId,
        db: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let activity = self.activity_for(source, cx);
        if activity.busy() || activity.table_dirty() || self.prompting {
            return;
        }
        let Some(conn) = self.sources[&source].connection.clone() else {
            return;
        };
        if conn.info.engine.capabilities().backup
            == harbor_core::capabilities::BackupFormat::SqliteFile
        {
            self.database_file(
                source,
                database::Operation::Backup(db, BackupOptions::default()),
                window,
                cx,
            );
            return;
        }
        let postgres = conn.info.engine.capabilities().backup
            == harbor_core::capabilities::BackupFormat::PostgresDump;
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
        open_dialog(
            window,
            cx,
            format!("Back up {db}"),
            gpui_kit::assets::IconName::DatabaseBackup,
            px(720.),
            move |dialog, _, cx| {
                let handle = panel.clone();
                let owner = owner.clone();
                let expected = expected.clone();
                let db = db.clone();
                let state = panel.read(cx);
                let choose = dialog_action("backup-continue", "Choose file…")
                    .primary()
                    .disabled(state.tables.is_none() || state.validation_error().is_some())
                    .on_click(move |_, window, cx| {
                        let Some(workspace) = owner.upgrade() else {
                            return;
                        };
                        let current = workspace.read(cx);
                        let switched = current.sources.get(&source)
                            .and_then(|s| s.connection.as_ref())
                            .is_none_or(|c| !Arc::ptr_eq(&c.session, &expected));
                        if switched || {
                            let activity = current.activity_for(source, cx);
                            activity.busy() || activity.table_dirty()
                        } {
                            handle.update(cx, |panel, cx| {
                                panel.error = Some(
                                    "Connection or activity changed. Close this dialog and try again."
                                        .into(),
                                );
                                cx.notify();
                            });
                            return;
                        }
                        let Some(options) = handle.read(cx).export_options() else {
                            return;
                        };
                        window.close_dialog(cx);
                        workspace.update(cx, |workspace, cx| {
                            workspace.database_file(
                                source,
                                database::Operation::Backup(db.clone(), options),
                                window,
                                cx,
                            );
                        });
                    });
                let footer = dialog_footer(cx)
                    .child(
                        dialog_action("backup-cancel", "Cancel")
                            .ghost()
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(choose);
                dialog
                    .overlay_closable(false)
                    .on_ok(|_, _, _| false)
                    .footer(footer)
                    .child(panel.clone())
            },
        );
    }
}

impl BackupPanel {
    fn validation_error(&self) -> Option<&'static str> {
        if !self.options.structure && !self.options.data {
            Some("Select structure, data, or both.")
        } else if self.tables.as_ref().is_some_and(|t| !t.is_empty()) && self.selected.is_empty() {
            Some("Select at least one table or view.")
        } else {
            None
        }
    }

    fn export_options(&self) -> Option<BackupOptions> {
        if self.validation_error().is_some() {
            return None;
        }
        let tables = self.tables.as_ref()?;
        let mut options = self.options.clone();
        options.tables =
            (self.selected.len() != tables.len()).then(|| self.selected.iter().cloned().collect());
        Some(options)
    }
}

impl Render for BackupPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let heading =
            |title: &'static str| div().font_weight(gpui::FontWeight::SEMIBOLD).child(title);
        let mut options = v_flex()
            .flex_1()
            .min_w_0()
            .gap_3()
            .child(heading("Contents"));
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
            if id == "drop" {
                options = options.child(
                    heading("SQL options")
                        .pt_2()
                        .border_t_1()
                        .border_color(cx.theme().border),
                );
            }
            options = options.child(
                Checkbox::new(id)
                    .label(label)
                    .checked(checked)
                    .disabled(self.tables.is_none())
                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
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
                    })),
            );
        }
        let mut list = v_flex().gap_2();
        if let Some(tables) = &self.tables {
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
        let total = self.tables.as_ref().map_or(0, Vec::len);
        let count = self.selected.len();
        let select = text_action("backup-all", "Select all")
            .disabled(count == total)
            .on_click(cx.listener(|this, _, _, cx| {
                if let Some(tables) = &this.tables {
                    this.selected = tables.iter().cloned().collect();
                    this.error = None;
                    cx.notify();
                }
            }));
        let clear = text_action("backup-none", "Clear")
            .disabled(count == 0)
            .on_click(cx.listener(|this, _, _, cx| {
                this.selected.clear();
                this.error = None;
                cx.notify();
            }));
        let objects = v_flex()
            .flex_1()
            .min_w_0()
            .gap_2()
            .child(
                h_flex()
                    .justify_between()
                    .child(heading("Tables and views"))
                    .when(self.tables.is_some(), |r| {
                        r.child(hint(cx, format!("{count} of {total} selected")))
                    }),
            )
            .child(h_flex().justify_between().child(select).child(clear))
            .child(
                div()
                    .id("backup-table-list")
                    .h(px(208.))
                    .overflow_y_scroll()
                    .bg(cx.theme().sidebar)
                    .p_3()
                    .rounded(px(8.))
                    .child(list),
            )
            .when(self.postgres && self.tables.is_some(), |r| {
                let schema = self.options.schema.as_deref().unwrap_or_default();
                let scope = if count == total {
                    format!("Showing {schema}. All schemas will be backed up.")
                } else {
                    format!("Only selected objects in {schema} will be backed up.")
                };
                r.child(hint(cx, scope))
            });
        let detail = if self.postgres {
            "Requires pg_dump. Selected tables may depend on objects outside the dump. Ownership and grants are excluded."
        } else {
            "Routines and events apply to the whole database. A single transaction protects transactional tables only."
        };
        let error = self.error.as_deref().or_else(|| self.validation_error());
        v_flex()
            .gap_3()
            .pt_2()
            .child(h_flex().items_start().gap_5().child(options).child(objects))
            .child(hint(cx, detail))
            .when_some(error, |view, error| {
                view.child(div().text_color(cx.theme().danger).child(error.to_owned()))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_requires_loaded_objects_and_valid_contents() {
        let mut panel = BackupPanel {
            postgres: true,
            options: BackupOptions::default(),
            tables: None,
            selected: BTreeSet::new(),
            error: None,
        };
        assert!(panel.export_options().is_none());
        panel.tables = Some(vec!["orders".into(), "customers".into()]);
        assert!(panel.export_options().is_none());
        panel.selected.insert("orders".into());
        assert_eq!(
            panel.export_options().unwrap().tables,
            Some(vec!["orders".into()])
        );
        panel.selected.insert("customers".into());
        assert!(panel.export_options().unwrap().tables.is_none());
        panel.options.data = false;
        assert!(panel.export_options().unwrap().structure);
        panel.options.structure = false;
        assert!(panel.export_options().is_none());
        panel.options.data = true;
        assert!(panel.export_options().unwrap().data);
    }
}

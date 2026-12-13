use super::*;
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use harbor_core::{
    table::row_ops::generated,
    transfer::{self, CsvPreview, ExportRequest, ImportRequest, Progress, Tasks},
};
use mysql::{Conn, OptsBuilder, prelude::Queryable};
use std::{collections::HashSet, sync::Mutex, time::Duration};
use uuid::Uuid;

pub(super) struct Csv {
    path: String,
    preview: Option<CsvPreview>,
    mappings: Vec<Option<String>>,
    marker: Entity<InputState>,
    batch_size: usize,
    safe: bool,
    active: Option<Arc<Tasks>>,
    task_id: String,
    cancelling: bool,
    progress: Arc<Mutex<Option<Progress>>>,
    outcome: Option<String>,
    reload: bool,
}

fn mapping_error(meta: &TableMetadata, mappings: &[Option<String>]) -> Option<String> {
    let mut mapped = HashSet::new();
    for name in mappings.iter().flatten() {
        if !mapped.insert(name) {
            return Some(format!("{name} is mapped more than once."));
        }
    }
    if mapped.is_empty() {
        return Some("Map at least one destination column.".into());
    }
    meta.columns
        .iter()
        .find(|col| {
            !generated(col)
                && !col.nullable
                && col.default_value.is_none()
                && !col.extra.to_ascii_lowercase().contains("auto_increment")
                && !mapped.contains(&col.name)
        })
        .map(|col| format!("Map required column {}.", col.name))
}

impl TableView {
    pub(super) fn choose_csv(&mut self, import: bool, w: &mut Window, cx: &mut Context<Self>) {
        if self.blocked() || self.metadata.is_none() {
            return;
        }
        self.busy = Some("Choosing CSV file…");
        self.error.clear();
        self.changed(cx);
        let file = format!("{}.csv", self.spec.table);
        cx.spawn_in(w, async move |weak, cx| {
            let dialog = rfd::AsyncFileDialog::new().add_filter("CSV", &["csv"]);
            let chosen = if import {
                dialog.pick_file().await
            } else {
                dialog.set_file_name(file).save_file().await
            };
            let _ = weak.update_in(cx, |this, w, cx| {
                this.busy = None;
                this.changed(cx);
                let Some(file) = chosen else { return };
                let path = file.path().to_owned();
                if !path.is_absolute()
                    || !path
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("csv"))
                {
                    this.error = "Select a .csv file.".into();
                    return;
                }
                this.run(
                    "Preparing CSV…",
                    w,
                    cx,
                    move || {
                        let preview = import.then(|| transfer::preview_csv(&path)).transpose()?;
                        let path = path
                            .into_os_string()
                            .into_string()
                            .map_err(|_| "Choose a UTF-8 file path.")?;
                        Ok((path, preview))
                    },
                    |this, (path, preview), w, cx| {
                        let Some(meta) = &this.metadata else { return };
                        let mappings = preview.as_ref().map_or_else(Vec::new, |p| {
                            p.headers
                                .iter()
                                .map(|header| {
                                    meta.columns
                                        .iter()
                                        .find(|col| {
                                            !generated(col) && col.name.eq_ignore_ascii_case(header)
                                        })
                                        .map(|col| col.name.clone())
                                })
                                .collect()
                        });
                        let marker = cx.new(|cx| InputState::new(w, cx).default_value(r"\N"));
                        cx.subscribe(&marker, |_, _, _: &InputEvent, cx| cx.notify())
                            .detach();
                        this.csv = Some(Csv {
                            path,
                            preview,
                            mappings,
                            marker,
                            batch_size: 100,
                            safe: false,
                            task_id: String::new(),
                            active: None,
                            cancelling: false,
                            progress: Arc::default(),
                            outcome: None,
                            reload: false,
                        });
                    },
                );
            });
        })
        .detach();
    }

    fn start_csv(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        let (Some(csv), Some(meta)) = (&mut self.csv, &self.metadata) else {
            return;
        };
        if csv.outcome.is_some() {
            return;
        }
        let spec = self.spec.clone();
        let session = self.connection.session.clone();
        let marker = csv.marker.read(cx).value().to_string();
        let import = if let Some(preview) = &csv.preview {
            if marker.is_empty() || mapping_error(meta, &csv.mappings).is_some() {
                return;
            }
            Some(ImportRequest {
                database: spec.database.clone(),
                table: spec.table.clone(),
                path: csv.path.clone(),
                fingerprint: preview.fingerprint.clone(),
                mappings: csv.mappings.clone(),
                null_marker: marker,
                batch_size: csv.batch_size,
            })
        } else {
            None
        };
        let export = ExportRequest {
            database: spec.database,
            table: spec.table,
            path: csv.path.clone(),
            filter: spec.filter,
            sort_column: spec.sort_column,
            sort_descending: spec.sort_descending,
            equality_filters: spec.equality_filters,
            spreadsheet_safe: csv.safe,
        };
        let tasks = Arc::new(Tasks::default());
        let id = Uuid::new_v4().to_string();
        let job = match tasks.begin(id.clone(), session.options.clone()) {
            Ok(job) => job,
            Err(e) => {
                self.error = e;
                cx.notify();
                return;
            }
        };
        csv.active = Some(tasks.clone());
        csv.cancelling = false;
        let progress = csv.progress.clone();
        let executor = cx.background_executor().clone();
        cx.spawn(async move |weak, cx| {
            loop {
                executor.timer(Duration::from_millis(120)).await;
                let running = weak.update(cx, |this, cx| {
                    let active = this
                        .csv
                        .as_ref()
                        .and_then(|c| c.active.as_ref())
                        .is_some_and(|a| Arc::ptr_eq(a, &tasks));
                    if active && this.busy() {
                        cx.notify();
                        true
                    } else {
                        false
                    }
                });
                if !matches!(running, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
        csv.task_id = id;
        self.run(
            "Transferring CSV…",
            w,
            cx,
            move || {
                let update = |next| {
                    if let Ok(mut p) = progress.lock() {
                        *p = Some(next)
                    }
                };
                if let Some(request) = import {
                    let mut conn = Conn::new(session.options.clone()).map_err(|e| e.to_string())?;
                    job.attach(&conn);
                    transfer::import_csv(&mut conn, &request, &job.cancel, update)
                } else {
                    let mut guard = session.lock_connection()?;
                    job.attach(&guard.conn);
                    let outcome =
                        transfer::export_table(&mut guard.conn, &export, &job.cancel, update);
                    // Keep the session lock until an in-flight cancellation has completed.
                    drop(job);
                    outcome
                }
            },
            |this, outcome, _, _| {
                if let Some(csv) = &mut this.csv {
                    csv.active = None;
                    csv.reload = csv.preview.is_some() && outcome.rows > 0;
                    let mut message = if csv.preview.is_some() {
                        format!("{} rows committed.", outcome.rows)
                    } else if outcome.cancelled || outcome.error.is_some() {
                        "No file was saved.".into()
                    } else {
                        format!("{} rows exported.", outcome.rows)
                    };
                    if outcome.cancelled {
                        message.push_str(" Cancelled.");
                    }
                    if let Some(e) = outcome.error {
                        message.push(' ');
                        message.push_str(&e);
                    }
                    csv.outcome = Some(message);
                }
            },
        );
    }

    fn cancel_csv(&mut self, cx: &mut Context<Self>) {
        let Some(csv) = &mut self.csv else { return };
        let Some(tasks) = csv.active.clone() else {
            return;
        };
        let id = csv.task_id.clone();
        csv.cancelling = true;
        cx.notify();
        cx.background_spawn(async move {
            tasks.cancel_with(&id, |options, connection_id| {
                let timeout = Some(Duration::from_secs(3));
                let opts = OptsBuilder::from_opts(options)
                    .db_name(None::<String>)
                    .init(Vec::<String>::new())
                    .tcp_connect_timeout(timeout)
                    .read_timeout(timeout)
                    .write_timeout(timeout);
                if let Ok(mut conn) = Conn::new(opts) {
                    let _ = conn.query_drop(format!("KILL QUERY {connection_id}"));
                }
            });
        })
        .detach();
    }

    fn mapping_button(
        &self,
        csv: &Csv,
        i: usize,
        disabled: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let owner = cx.weak_entity();
        Button::new(("csv-map", i))
            .small()
            .label(
                csv.mappings[i]
                    .clone()
                    .unwrap_or_else(|| "Ignore column".into()),
            )
            .disabled(disabled)
            .dropdown_menu(move |mut menu, _, cx| {
                let Some(view) = owner.upgrade() else {
                    return menu;
                };
                let Some(meta) = &view.read(cx).metadata else {
                    return menu;
                };
                for name in std::iter::once(None).chain(
                    meta.columns
                        .iter()
                        .filter(|c| !generated(c))
                        .map(|c| Some(c.name.clone())),
                ) {
                    let owner = owner.clone();
                    menu = menu.item(
                        PopupMenuItem::new(name.clone().unwrap_or_else(|| "Ignore column".into()))
                            .on_click(move |_, _, cx| {
                                let _ = owner.update(cx, |this, cx| {
                                    if !this.busy()
                                        && let Some(mapping) =
                                            this.csv.as_mut().and_then(|c| c.mappings.get_mut(i))
                                    {
                                        *mapping = name.clone();
                                        cx.notify();
                                    }
                                });
                            }),
                    );
                }
                menu
            })
    }

    pub(super) fn csv_view(&self, csv: &Csv, cx: &mut Context<Self>) -> gpui::Div {
        let disabled = self.busy() || csv.outcome.is_some();
        let mut body = v_flex()
            .flex_1()
            .min_h_0()
            .gap_3()
            .p_3()
            .child(csv.path.clone());
        let mut invalid = false;
        if let Some(preview) = &csv.preview {
            body=body.child(hint(cx, format!("{} rows · first {} shown · earlier committed batches remain if a later batch fails.",preview.total_rows,preview.rows.len())))
                .child(row().child("NULL marker").child(div().w(px(90.)).child(Input::new(&csv.marker).small().disabled(disabled).aria_label("CSV NULL marker")))
                    .child(hint(cx, "Rows per transaction")).children([50,100,500,1000].into_iter().map(|n|Button::new(("batch",n)).small()
                        .label(n.to_string()).disabled(disabled).when(csv.batch_size==n,|b|b.primary()).on_click(cx.listener(move|this,_,_,cx|{
                            if let Some(csv)=&mut this.csv {csv.batch_size=n;cx.notify();}
                        })))))
                .child(v_flex().id("csv-preview").flex_1().min_h_0().overflow_y_scroll().gap_2()
                    .children(preview.headers.iter().enumerate().map(|(i,h)|{
                        let samples=preview.rows.iter().filter_map(|r|r.get(i)).map(String::as_str).collect::<Vec<_>>().join("   ·   ");
                        v_flex().flex_none().gap_1().child(row().child(h.clone()).child("→").child(self.mapping_button(csv,i,disabled,cx)))
                            .child(hint(cx, samples))
                    })));
            let error = if csv.marker.read(cx).value().is_empty() {
                Some("Enter a NULL marker.".into())
            } else {
                self.metadata
                    .as_ref()
                    .and_then(|m| mapping_error(m, &csv.mappings))
            };
            if let Some(error) = error {
                invalid = true;
                body = body.child(hint(cx, error));
            }
        } else {
            body=body.child(hint(cx, "Export all matching rows, with full values and all columns. Formula protection prefixes potentially active cells with an apostrophe."))
                .child(h_flex().child(btn("csv-safe",if csv.safe{"✓ Protect spreadsheet formulas"}else{"Protect spreadsheet formulas"})
                    .when(csv.safe,|b|b.primary()).disabled(disabled).on_click(cx.listener(|this,_,_,cx|{
                        if let Some(csv)=&mut this.csv{csv.safe = !csv.safe;cx.notify();}
                    }))));
        }
        if self.busy() {
            if let Ok(p) = csv.progress.lock()
                && let Some(p) = p.as_ref()
            {
                body = body.child(hint(
                    cx,
                    format!(
                        "{} · {}{} rows",
                        p.phase,
                        p.rows,
                        p.total.map_or_else(String::new, |n| format!(" / {n}"))
                    ),
                ));
            }
            body.child(
                row().child(
                    btn(
                        "cancel-csv",
                        if csv.cancelling {
                            "Cancelling…"
                        } else {
                            "Cancel transfer"
                        },
                    )
                    .disabled(csv.cancelling)
                    .on_click(cx.listener(|this, _, _, cx| this.cancel_csv(cx))),
                ),
            )
        } else {
            body.children(csv.outcome.clone()).child(
                row()
                    .child(
                        btn("close-csv", "Close").on_click(cx.listener(|this, _, w, cx| {
                            let reload = this.csv.take().is_some_and(|csv| csv.reload);
                            this.error.clear();
                            if reload {
                                this.data = None;
                                this.grid = None;
                                this.inspection = None;
                                if this.schema.is_none() && !this.spec.ddl {
                                    this.load(this.spec.clone(), this.offset, true, w, cx);
                                }
                            }
                            this.changed(cx);
                        })),
                    )
                    .when(csv.outcome.is_none(), |v| {
                        v.child(
                            btn(
                                "run-csv",
                                csv.preview.as_ref().map_or_else(
                                    || "Export all matching rows".into(),
                                    |p| format!("Import {} rows", p.total_rows),
                                ),
                            )
                            .primary()
                            .disabled(invalid)
                            .on_click(cx.listener(|this, _, w, cx| this.start_csv(w, cx))),
                        )
                    }),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use harbor_core::table::metadata::ColumnInfo;
    #[test]
    fn mappings_enforce_required_columns_and_unique_targets() {
        let mut meta = TableMetadata::default();
        meta.columns.push(ColumnInfo {
            name: "id".into(),
            column_type: "int".into(),
            nullable: false,
            default_value: None,
            extra: String::new(),
        });
        assert!(mapping_error(&meta, &[Some("name".into())]).is_some());
        assert!(mapping_error(&meta, &[Some("id".into()), Some("id".into())]).is_some());
        assert!(mapping_error(&meta, &[Some("id".into()), None]).is_none());
    }
}

#[cfg(test)]
mod database_ui_tests {
    use super::*;
    use crate::Connection;
    use gpui_kit::{
        TestAppContext,
        base::Root,
        test::{TestAppContextExt, TestWindowExt},
    };
    use harbor_core::{
        connection::{ConnectionInfo, DatabaseEngine},
        table::metadata::TableMetadataCache,
        workspace_state::{DatabaseSession, SessionConnection},
    };
    use std::time::Duration;

    #[gpui_kit::test]
    #[ignore = "requires MYSQL_TEST_URL pointing to a disposable MySQL or MariaDB database"]
    async fn imports_and_exports_csv_using_the_table_controls(cx: &mut TestAppContext) {
        let options = mysql::Opts::from_url(&std::env::var("MYSQL_TEST_URL").unwrap()).unwrap();
        let mut conn = mysql::Conn::new(options.clone()).unwrap();
        let table = format!("gpui_csv_{}", Uuid::new_v4().simple());
        conn.query_drop(format!(
            "CREATE TABLE `{table}` (id INT PRIMARY KEY, body TEXT) ENGINE=InnoDB"
        ))
        .unwrap();
        let db = options.get_db_name().unwrap().to_owned();
        let connection = Connection {
            profile_id: "integration".into(),
            info: Arc::new(ConnectionInfo {
                profile_name: "Integration".into(),
                host: options.get_ip_or_hostname().into_owned(),
                port: options.get_tcp_port(),
                engine: DatabaseEngine::MySql,
                databases: vec![db.clone()],
                selected_database: Some(db.clone()),
            }),
            session: Arc::new(DatabaseSession {
                connection: Mutex::new(SessionConnection {
                    conn,
                    table_metadata: TableMetadataCache::default(),
                }),
                options: options.clone(),
            }),
            queries: Arc::default(),
            database: Some(db.clone()),
        };
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source.csv");
        let dest = directory.path().join("export.csv");
        std::fs::write(&source, "id,body\n1,=SUM(A1)\n2,ordinary\n").unwrap();
        let preview = transfer::preview_csv(&source).unwrap();
        cx.update(crate::init);
        let mut view = None;
        let handle = cx.add_window(|window, cx| {
            let entity = cx.new(|cx| {
                TableView::new(
                    crate::TableSpec {
                        database: db,
                        table: table.clone(),
                        ..Default::default()
                    },
                    connection,
                    window,
                    cx,
                )
            });
            view = Some(entity.clone());
            Root::new(entity, window, cx)
        });
        let view = view.unwrap();
        cx.wait_for(handle.into(), Duration::from_secs(5), |_, cx| {
            view.read(cx).data.is_some() || !view.read(cx).error.is_empty()
        })
        .await;
        cx.update_window(handle.into(), |_, window, cx| {
            view.update(cx, |table, cx| {
                assert!(table.error.is_empty(), "{}", table.error);
                let marker = cx.new(|cx| InputState::new(window, cx).default_value(r"\N"));
                table.csv = Some(Csv {
                    path: source.to_str().unwrap().into(),
                    preview: Some(preview),
                    mappings: vec![Some("id".into()), Some("body".into())],
                    marker,
                    batch_size: 100,
                    safe: false,
                    active: None,
                    task_id: String::new(),
                    cancelling: false,
                    progress: Arc::default(),
                    outcome: None,
                    reload: false,
                });
                table.changed(cx);
            });
            window.render_frame(cx);
            window.click("run-csv", cx);
        })
        .unwrap();
        cx.wait_for(handle.into(), Duration::from_secs(5), |_, cx| {
            view.read(cx)
                .csv
                .as_ref()
                .is_some_and(|csv| csv.outcome.is_some())
                || !view.read(cx).error.is_empty()
        })
        .await;
        cx.update_window(handle.into(), |_, window, cx| {
            assert!(view.read(cx).error.is_empty(), "{}", view.read(cx).error);
            assert!(
                view.read(cx)
                    .csv
                    .as_ref()
                    .unwrap()
                    .outcome
                    .as_ref()
                    .unwrap()
                    .contains("2 rows committed")
            );
            window.click("close-csv", cx);
        })
        .unwrap();
        cx.wait_for(handle.into(), Duration::from_secs(5), |_, cx| {
            !view.read(cx).busy() && view.read(cx).data.is_some()
        })
        .await;
        cx.update_window(handle.into(), |_, window, cx| {
            view.update(cx, |table, cx| {
                let marker = cx.new(|cx| InputState::new(window, cx).default_value(r"\N"));
                table.csv = Some(Csv {
                    path: dest.to_str().unwrap().into(),
                    preview: None,
                    mappings: vec![],
                    marker,
                    batch_size: 100,
                    safe: true,
                    active: None,
                    task_id: String::new(),
                    cancelling: false,
                    progress: Arc::default(),
                    outcome: None,
                    reload: false,
                });
                table.changed(cx);
            });
            window.render_frame(cx);
            window.click("run-csv", cx);
        })
        .unwrap();
        cx.wait_for(handle.into(), Duration::from_secs(5), |_, cx| {
            view.read(cx)
                .csv
                .as_ref()
                .is_some_and(|csv| csv.outcome.is_some())
                || !view.read(cx).error.is_empty()
        })
        .await;
        cx.update(|cx| assert!(view.read(cx).error.is_empty(), "{}", view.read(cx).error));
        let content = std::fs::read_to_string(dest).unwrap();
        assert!(content.contains("'=SUM(A1)"), "{content}");
        assert!(content.contains("ordinary"), "{content}");
        let mut verify = mysql::Conn::new(options).unwrap();
        let count: Option<u64> = verify
            .query_first(format!("SELECT COUNT(*) FROM `{table}`"))
            .unwrap();
        assert_eq!(count, Some(2));
        verify.query_drop(format!("DROP TABLE `{table}`")).unwrap();
    }
}

use super::*;

pub(super) enum Operation {
    Backup(String, harbor_core::session::BackupOptions),
    Restore,
}

impl Workspace {
    fn database_busy(
        &mut self,
        source: SourceId,
        busy: bool,
        message: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sources.get_mut(&source).unwrap().database_busy = busy;
        self.status = if self.sources.len() > 1 {
            format!("{} · {message}", self.source_label(source))
        } else {
            message
        };
        self.handle(Event::ActivityChanged, window, cx);
    }

    pub(super) fn transaction_action(
        &mut self,
        command: TransactionCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let source = self.active_source();
        if self.activity_for(source, cx).busy() || self.prompting {
            return;
        }
        let Some(conn) = self.sources[&source].connection.clone() else {
            return;
        };
        let session = conn.session;
        let sql = session.transaction_sql(command);
        if !command.allowed(session.policy()) {
            return;
        }
        self.database_busy(source, true, format!("{sql}…"), window, cx);
        crate::background::run(
            window,
            cx,
            move || {
                session
                    .begin_query(Uuid::new_v4().to_string())?
                    .transaction(command)
            },
            move |this, result, w, cx| {
                let message = match result {
                    Ok(()) => format!("{sql} completed · Refresh open tables"),
                    Err(e) => e.to_string(),
                };
                this.database_busy(source, false, message, w, cx);
            },
        );
    }

    pub(super) fn database_file(
        &mut self,
        source: SourceId,
        operation: Operation,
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
        let sqlite = conn.info.engine.capabilities().backup
            == harbor_core::capabilities::BackupFormat::SqliteFile;
        let (db, restore, options) = match operation {
            Operation::Backup(db, options) => (db, false, options),
            Operation::Restore => {
                let Some(db) = conn.database.clone() else {
                    return;
                };
                (db, true, harbor_core::session::BackupOptions::default())
            }
        };
        if restore && conn.session.policy().restore == Decision::Block {
            return;
        }
        self.database_busy(source, true, "Choosing backup file…".into(), window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let dialog = rfd::AsyncFileDialog::new();
            let dialog = if sqlite {
                dialog.add_filter("SQLite database", &["sqlite", "sqlite3", "db"])
            } else {
                dialog.add_filter("SQL", &["sql"])
            };
            let chosen = if restore {
                dialog.pick_file().await
            } else {
                let name = if sqlite { "backup.sqlite" } else { "backup.sql" };
                dialog.set_file_name(name).save_file().await
            };
            let mut status = "Cancelled".to_string();
            if let Some(file) = chosen {
                let path = file.path().to_path_buf();
                let target = if sqlite {
                    format!("{} · {}", conn.info.profile_name, conn.info.host)
                } else {
                    format!("{} · {}:{} / {}", conn.info.profile_name, conn.info.host, conn.info.port, db)
                };
                let confirmed = if restore {
                    let (title, warning) = if sqlite {
                        ("Restore a trusted SQLite backup?", "This replaces all tables and data in the open SQLite database.")
                    } else {
                        ("Restore a trusted SQL dump?", "This runs SQL on a separate connection. A dump can overwrite data, affect other databases, execute local commands and leave partial changes on failure.")
                    };
                    let mut detail = format!("{}\n{target}\n{warning}", path.display());
                    if conn.session.policy().restore == Decision::Confirm {
                        detail.push_str("\nTransaction state is unknown. An open transaction may conflict with the restore.");
                    }
                    let answer = this.update_in(cx, |_, w, cx| {
                        crate::components::confirm(
                            w,
                            title,
                            Some(&detail),
                            "Restore",
                            cx,
                        )
                    });
                    let Ok(answer) = answer else { return };
                    answer.await
                } else {
                    true
                };
                if confirmed {
                    let _ = this.update(cx, |this, cx| {
                        this.status = if restore {
                            "Restoring…"
                        } else {
                            "Backing up…"
                        }
                        .into();
                        cx.notify();
                    });
                    let result = cx
                        .background_spawn(async move {
                            if restore {
                                conn.session.database_file(&db, &path, true)
                            } else {
                                conn.session.backup_database(&db, &path, &options)
                            }
                        })
                        .await;
                    status = match result {
                        Ok(()) if restore => {
                            "Restore complete · Refresh the explorer and open tables".into()
                        }
                        Ok(()) => format!("Backup complete · {target}"),
                        Err(error) => {
                            let error = error.to_string();
                            let title = if restore && sqlite {
                                "Restore failed"
                            } else if restore {
                                "Restore failed. Partial changes may remain."
                            } else {
                                "Backup failed"
                            };
                            let _ = this.update_in(cx, |_, w, cx| {
                                let _answer = w.prompt(
                                    PromptLevel::Warning,
                                    title,
                                    Some(&error),
                                    &["Close"],
                                    cx,
                                );
                            });
                            error
                        }
                    };
                }
            }
            let _ = this.update_in(cx, |this, w, cx| this.database_busy(source, false, status, w, cx));
        })
        .detach();
    }
}

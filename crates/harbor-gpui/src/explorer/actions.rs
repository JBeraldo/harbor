use super::*;

#[derive(Clone)]
pub(super) enum Object {
    Database(String),
    Table(String, String),
    View(String, String),
    Trigger(String, String),
    Function(String, String),
    Procedure(String, String),
    Event(String, String),
    Column(String, String, String),
    Index(String, String, String),
    Constraint(String, String, String, String),
}

impl Object {
    pub(super) fn kind_and_name(&self) -> (&'static str, &str) {
        match self {
            Self::Database(name) => ("database", name),
            Self::Table(_, name) => ("table", name),
            Self::View(_, name) => ("view", name),
            Self::Trigger(_, name) => ("trigger", name),
            Self::Function(_, name) => ("function", name),
            Self::Procedure(_, name) => ("procedure", name),
            Self::Event(_, name) => ("event", name),
            Self::Column(_, _, name) => ("column", name),
            Self::Index(_, _, name) => ("index", name),
            Self::Constraint(_, _, name, _) => ("constraint", name),
        }
    }

    fn database(&self) -> &str {
        match self {
            Self::Database(db)
            | Self::Table(db, _)
            | Self::View(db, _)
            | Self::Trigger(db, _)
            | Self::Function(db, _)
            | Self::Procedure(db, _)
            | Self::Event(db, _)
            | Self::Column(db, _, _)
            | Self::Index(db, _, _)
            | Self::Constraint(db, _, _, _) => db,
        }
    }

    fn drop_sql(&self, engine: DatabaseEngine) -> Option<String> {
        let pair = |db: &str, name: &str| engine.qualified_name(db, name);
        let quote_ident = |name: &str| engine.quote_identifier(name);
        if !engine.is_mysql_family() {
            match self {
                Self::Database(_) | Self::Procedure(..) | Self::Function(..) | Self::Event(..) => {
                    return None;
                }
                Self::Trigger(..) if engine == DatabaseEngine::Postgres => return None,
                Self::Index(db, _, name) => return Some(format!("DROP INDEX {};", pair(db, name))),
                Self::Constraint(db, table, name, _) => {
                    return (engine == DatabaseEngine::Postgres).then(|| {
                        format!(
                            "ALTER TABLE {} DROP CONSTRAINT {};",
                            pair(db, table),
                            quote_ident(name)
                        )
                    });
                }
                _ => {}
            }
        }
        Some(match self {
            Self::Database(db) => format!("DROP DATABASE {};", quote_ident(db)),
            Self::Table(db, name) => format!("DROP TABLE {};", pair(db, name)),
            Self::View(db, name) => format!("DROP VIEW {};", pair(db, name)),
            Self::Trigger(db, name) => format!("DROP TRIGGER {};", pair(db, name)),
            Self::Function(db, name) => format!("DROP FUNCTION {};", pair(db, name)),
            Self::Procedure(db, name) => format!("DROP PROCEDURE {};", pair(db, name)),
            Self::Event(db, name) => format!("DROP EVENT {};", pair(db, name)),
            Self::Column(db, table, name) => format!(
                "ALTER TABLE {} DROP COLUMN {};",
                pair(db, table),
                quote_ident(name)
            ),
            Self::Index(db, table, name) if name == "PRIMARY" => {
                format!("ALTER TABLE {} DROP PRIMARY KEY;", pair(db, table))
            }
            Self::Index(db, table, name) => format!(
                "ALTER TABLE {} DROP INDEX {};",
                pair(db, table),
                quote_ident(name)
            ),
            Self::Constraint(db, table, name, kind) => {
                let clause = match kind.as_str() {
                    "PRIMARY KEY" => "DROP PRIMARY KEY".to_owned(),
                    "UNIQUE" => format!("DROP INDEX {}", quote_ident(name)),
                    "FOREIGN KEY" => format!("DROP FOREIGN KEY {}", quote_ident(name)),
                    "CHECK" => {
                        format!("DROP {} {}", engine.drop_check_keyword(), quote_ident(name))
                    }
                    _ => return None,
                };
                format!("ALTER TABLE {} {clause};", pair(db, table))
            }
        })
    }
}

pub(super) fn menu(
    menu: PopupMenu,
    owner: &WeakEntity<Explorer>,
    object: Object,
    busy: bool,
    engine: Option<DatabaseEngine>,
) -> PopupMenu {
    let (kind, name) = object.kind_and_name();
    let name = name.to_owned();
    let mut menu = action_menu(menu)
        .accessibility_label(format!("Actions for {kind} {name}"))
        .item(
            PopupMenuItem::new(format!("Copy {kind} name"))
                .icon(IconName::Copy)
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(name.clone()));
                }),
        );
    let Some(engine) = engine else {
        return menu;
    };
    if (engine.is_mysql_family() && alter::available(&object))
        || (!engine.is_mysql_family() && matches!(object, Object::Table(..) | Object::Column(..)))
    {
        let target = object.clone();
        menu = menu.separator().item(
            item(
                owner,
                format!("Alter {kind}…"),
                IconName::Pencil,
                move |this, window, cx| alter::open(this, target.clone(), engine, window, cx),
            )
            .disabled(busy),
        );
    }
    let Some(drop_sql) = object.drop_sql(engine) else {
        return menu;
    };
    menu = menu.separator();
    if let Object::Table(db, table) = &object {
        let (label, command) = if engine == DatabaseEngine::Sqlite {
            ("Delete all rows…", "DELETE FROM")
        } else {
            ("Truncate table…", "TRUNCATE TABLE")
        };
        let sql = format!("{command} {};", engine.qualified_name(db, table));
        let target = object.clone();
        menu = menu.item(
            item(owner, label, IconName::Eraser, move |this, window, cx| {
                this.confirm_action(target.clone(), sql.clone(), window, cx)
            })
            .danger()
            .disabled(busy),
        );
    }
    menu.item(
        item(
            owner,
            format!("Drop {kind}…"),
            IconName::Trash,
            move |this, window, cx| {
                this.confirm_action(object.clone(), drop_sql.clone(), window, cx)
            },
        )
        .danger()
        .disabled(busy),
    )
}

impl Explorer {
    pub(super) fn confirm_action(
        &mut self,
        object: Object,
        sql: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.selecting || self.locked || !self.connect_allowed {
            return;
        }
        let Some(connection) = self.connection.as_ref().cloned() else {
            return;
        };
        if connection.session.read_only() {
            return;
        }
        self.selecting = true;
        cx.emit(Event::ActivityChanged);
        let title = "Execute this statement?";
        let detail =
            format!("{sql}\n\nThis cannot be undone and may commit the current transaction.");
        let dropped_database =
            matches!(&object, Object::Database(_)) && sql.starts_with("DROP DATABASE ");
        let answer = crate::components::confirm(window, title, Some(&detail), "Execute", cx);
        cx.spawn_in(window, async move |owner, cx| {
            let confirmed = answer.await;
            let _ = owner.update_in(cx, |this, _, cx| {
                if !confirmed
                    || this
                        .connection
                        .as_ref()
                        .is_none_or(|current| !Arc::ptr_eq(&current.session, &connection.session))
                {
                    this.selecting = false;
                    cx.emit(Event::ActivityChanged);
                    return;
                }
                let job = match connection
                    .session
                    .begin_query(uuid::Uuid::new_v4().to_string())
                {
                    Ok(job) => job,
                    Err(error) => {
                        this.selecting = false;
                        cx.emit(Event::ActivityChanged);
                        cx.emit(Event::Message(error.to_string()));
                        return;
                    }
                };
                let task = cx.background_spawn(async move { job.execute(&sql) });
                cx.spawn(async move |owner, cx| {
                    let result = task.await;
                    let _ = owner.update(cx, |this, cx| {
                        this.selecting = false;
                        cx.emit(Event::ActivityChanged);
                        if this.connection.as_ref().is_none_or(|current| {
                            !Arc::ptr_eq(&current.session, &connection.session)
                        }) {
                            return;
                        }
                        match result {
                            Err(error) => {
                                cx.emit(Event::Message(format!("Statement failed: {error}")))
                            }
                            Ok(response) => {
                                let succeeded = response.batch.error.is_none();
                                if let Some(error) = response.batch.error {
                                    cx.emit(Event::Message(format!("Statement failed: {error}")));
                                } else {
                                    cx.emit(Event::Message("Statement completed.".into()));
                                }
                                match response.database {
                                    Ok(db)
                                        if this
                                            .connection
                                            .as_ref()
                                            .is_some_and(|c| c.database != db) =>
                                    {
                                        cx.emit(Event::Database(db))
                                    }
                                    Err(error) => {
                                        cx.emit(Event::DatabaseUnknown);
                                        cx.emit(Event::Message(format!(
                                            "Could not determine current database: {error}"
                                        )));
                                    }
                                    _ => {}
                                }
                                if succeeded {
                                    if let Object::Database(db) = &object
                                        && dropped_database
                                    {
                                        if let Some(current) = this.connection.as_mut() {
                                            Arc::make_mut(&mut current.info)
                                                .databases
                                                .retain(|name| name != db);
                                        }
                                        this.catalogs.remove(db);
                                    } else {
                                        let database =
                                            if connection.info.engine == DatabaseEngine::Postgres {
                                                connection
                                                    .database
                                                    .as_deref()
                                                    .unwrap_or(object.database())
                                            } else {
                                                object.database()
                                            };
                                        this.load(database.to_owned(), false, cx);
                                    }
                                }
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui_kit::test]
    fn locked_object_menu_can_copy_the_name_but_cannot_modify_data(cx: &mut gpui::TestAppContext) {
        use gpui_kit::{base::Root, test::TestWindowExt};
        cx.update(crate::init);
        let handle = cx.add_window(|window, cx| {
            let explorer = cx.new(|cx| Explorer::new(window, cx));
            explorer.update(cx, |explorer, _| explorer.skip_startup());
            let popup = PopupMenu::build(window, cx, |popup, _, _| {
                menu(
                    popup,
                    &explorer.downgrade(),
                    Object::Table("main".into(), "order items".into()),
                    true,
                    Some(DatabaseEngine::Sqlite),
                )
            });
            Root::new(popup, window, cx)
        });
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            let mut menu = w.within("popup-menu");
            for label in ["Alter table…", "Delete all rows…", "Drop table…"] {
                assert_eq!(menu.find_by_label(label).disabled(), Some(true));
            }
            let copy = menu.find_by_label("Copy table name");
            menu.click(copy.path().last().unwrap().clone(), cx);
            assert_eq!(
                cx.read_from_clipboard()
                    .and_then(|item| item.text())
                    .as_deref(),
                Some("order items")
            );
        })
        .unwrap();
    }

    #[test]
    fn statements_quote_identifiers_and_use_constraint_type() {
        assert_eq!(
            Object::Column("d`b".into(), "t".into(), "c`x".into())
                .drop_sql(DatabaseEngine::MySql)
                .unwrap(),
            "ALTER TABLE `d``b`.`t` DROP COLUMN `c``x`;"
        );
        let check = Object::Constraint("db".into(), "t".into(), "ck".into(), "CHECK".into());
        assert_eq!(
            check.drop_sql(DatabaseEngine::MySql).unwrap(),
            "ALTER TABLE `db`.`t` DROP CHECK `ck`;"
        );
        assert_eq!(
            check.drop_sql(DatabaseEngine::MariaDb).unwrap(),
            "ALTER TABLE `db`.`t` DROP CONSTRAINT `ck`;"
        );
        assert_eq!(
            check.drop_sql(DatabaseEngine::Postgres).unwrap(),
            r#"ALTER TABLE "db"."t" DROP CONSTRAINT "ck";"#
        );
        assert!(check.drop_sql(DatabaseEngine::Sqlite).is_none());
        assert_eq!(
            Object::Index("main".into(), "t".into(), "a\"b".into())
                .drop_sql(DatabaseEngine::Sqlite)
                .unwrap(),
            r#"DROP INDEX "main"."a""b";"#
        );
        assert!(!alter::available(&Object::Trigger(
            "db".into(),
            "tr".into()
        )));
    }
}

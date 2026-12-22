use super::*;

pub(super) use harbor_core::explorer::Object;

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
    if harbor_core::explorer::alter::can_alter(&object, engine) {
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
    if let Some(sql) = object.clear_rows_sql(engine) {
        let label = if engine.capabilities().truncate_table {
            "Truncate table…"
        } else {
            "Delete all rows…"
        };

        let target = object.clone();
        menu = menu.item(
            item(owner, label, IconName::Eraser, move |this, window, cx| {
                this.confirm_action(target.clone(), sql.clone(), false, window, cx)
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
                this.confirm_action(object.clone(), drop_sql.clone(), true, window, cx)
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
        dropping: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.selecting || self.locked || !self.mutations_allowed {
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
                                        && dropping
                                    {
                                        if let Some(current) = this.connection.as_mut() {
                                            Arc::make_mut(&mut current.info)
                                                .databases
                                                .retain(|name| name != db);
                                        }
                                        this.catalogs.remove(db);
                                    } else {
                                        let database = if connection
                                            .info
                                            .engine
                                            .capabilities()
                                            .separate_schema
                                        {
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
}

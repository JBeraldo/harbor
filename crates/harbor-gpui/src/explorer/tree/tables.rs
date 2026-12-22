use super::*;
impl Explorer {
    pub(super) fn table_row(
        &self,
        db: &str,
        name: &str,
        view: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let pair = (db.to_owned(), name.to_owned());
        let selected = self.selected.as_ref() == Some(&pair);
        let clicked = pair.clone();
        let keyed = pair.clone();
        let owner = cx.weak_entity();
        let busy = self.locked || self.selecting;
        let mutation_busy = busy
            || !self.mutations_allowed
            || self
                .connection
                .as_ref()
                .is_some_and(|c| c.session.read_only());
        let engine = self.connection.as_ref().map(|c| c.info.engine);
        let catalog = &self.catalogs[db];
        let qualifier = catalog.objects.schema.as_deref().unwrap_or(db);
        let select = engine.map(|engine| {
            harbor_core::schema::TableTarget {
                qualifier,
                table: name,
            }
            .select_all(engine)
        });
        let target_namespace = qualifier.to_owned();
        let pin = (db.to_owned(), qualifier.to_owned(), name.to_owned());
        let pinned = self.pinned.contains(&pin);
        let expanded = catalog.expanded_tables.contains(name);
        let toggle = pair.clone();
        let base = row(cx, SharedString::from(format!("table:{pair:?}")), 3.)
            .test_support()
            .when(selected, |r| {
                r.bg(cx.theme().list_active).text_color(cx.theme().link)
            })
            .child(
                Button::new(SharedString::from(format!("expand-table:{pair:?}")))
                    .small()
                    .ghost()
                    .icon(chevron(expanded))
                    .accessibility_label(format!(
                        "{} {name}",
                        if expanded { "Collapse" } else { "Expand" }
                    ))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(catalog) = this.catalogs.get_mut(&toggle.0) {
                            if !catalog.expanded_tables.remove(&toggle.1) {
                                catalog.expanded_tables.insert(toggle.1.clone());
                            }
                            cx.notify();
                        }
                        cx.stop_propagation();
                    })),
            )
            .child(icon(IconName::Table2).text_color(cx.theme().link))
            .child(div().truncate().child(name.to_owned()))
            .when(pinned && !view, |r| r.child(div().text_xs().child("★")))
            .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                if ev.click_count() >= 2 || matches!(ev, ClickEvent::Keyboard(_)) {
                    this.table(clicked.0.clone(), clicked.1.clone(), false, cx)
                } else {
                    this.selected = Some(clicked.clone());
                    cx.notify();
                }
            }))
            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, _, cx| {
                if matches!(ev.keystroke.key.as_str(), "enter" | "f4") {
                    this.table(keyed.0.clone(), keyed.1.clone(), false, cx);
                    cx.stop_propagation();
                }
            }))
            .context_menu(move |menu, _, _| {
                let data = pair.clone();
                let ddl = pair.clone();
                let diagram = pair.clone();
                let object = if view {
                    actions::Object::View(target_namespace.clone(), pair.1.clone())
                } else {
                    actions::Object::Table(target_namespace.clone(), pair.1.clone())
                };
                let menu = menu.item(
                    item(
                        &owner,
                        if view {
                            "Open view data"
                        } else {
                            "Open table data"
                        },
                        IconName::Table2,
                        move |this, _, cx| this.table(data.0.clone(), data.1.clone(), false, cx),
                    )
                    .disabled(busy),
                );
                let menu = menu.when_some(select.clone(), |menu, sql| {
                    menu.item(
                        item(
                            &owner,
                            "Open SELECT in SQL console",
                            IconName::SquareTerminal,
                            move |_, _, cx| cx.emit(Event::NewConsole(sql.clone())),
                        )
                        .disabled(busy),
                    )
                });
                let menu = menu
                    .item(
                        item(
                            &owner,
                            if view {
                                "Show view definition"
                            } else {
                                "Show table definition"
                            },
                            IconName::FileCode,
                            move |this, _, cx| this.table(ddl.0.clone(), ddl.1.clone(), true, cx),
                        )
                        .disabled(busy),
                    )
                    .when(!view, |menu| {
                        menu.item(
                            item(
                                &owner,
                                "View table diagram",
                                IconName::Network,
                                move |this, w, cx| {
                                    this.diagram(diagram.0.clone(), Some(diagram.1.clone()), w, cx)
                                },
                            )
                            .disabled(busy),
                        )
                    });
                let pin = pin.clone();
                let menu = menu.when(!view, |menu| {
                    menu.separator().item(item(
                        &owner,
                        if pinned {
                            "Unpin table"
                        } else {
                            "Pin table to top"
                        },
                        if pinned {
                            IconName::StarOff
                        } else {
                            IconName::Star
                        },
                        move |this, _, cx| {
                            if !this.pinned.remove(&pin) {
                                this.pinned.insert(pin.clone());
                            }
                            if let Some(conn) = this.connection.as_ref() {
                                let result = (|| -> std::io::Result<()> {
                                    let file = tempfile::NamedTempFile::new_in(config_dir())?;
                                    serde_json::to_writer(&file, &this.pinned)?;
                                    file.persist(
                                        visibility_path(&conn.profile_id)
                                            .with_extension("pins.json"),
                                    )?;
                                    Ok(())
                                })();
                                if let Err(e) = result {
                                    cx.emit(Event::Message(format!(
                                        "Could not save pinned tables: {e}"
                                    )));
                                }
                            }
                            cx.notify();
                        },
                    ))
                });
                actions::menu(menu, &owner, object, mutation_busy, engine)
            });
        let mut group = v_flex().w_full().child(base);
        if expanded {
            let columns = catalog
                .objects
                .columns
                .get(name)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let triggers = catalog
                .objects
                .triggers
                .get(name)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let indexes = catalog
                .objects
                .indexes
                .get(name)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let constraints = catalog
                .objects
                .constraints
                .get(name)
                .map(Vec::as_slice)
                .unwrap_or_default();
            group = group.child(
                self.table_group(
                    db,
                    name,
                    "Columns",
                    columns
                        .iter()
                        .map(|(n, t)| {
                            (
                                format!("{n}  {t}"),
                                None,
                                actions::Object::Column(qualifier.into(), name.into(), n.clone()),
                            )
                        })
                        .collect(),
                    cx,
                ),
            );

            group = group
                .child(
                    self.table_group(
                        db,
                        name,
                        "Indexes",
                        indexes
                            .iter()
                            .map(|n| {
                                (
                                    n.clone(),
                                    None,
                                    actions::Object::Index(
                                        qualifier.into(),
                                        name.into(),
                                        n.clone(),
                                    ),
                                )
                            })
                            .collect(),
                        cx,
                    ),
                )
                .child(
                    self.table_group(
                        db,
                        name,
                        "Constraints",
                        constraints
                            .iter()
                            .map(|(n, kind)| {
                                (
                                    n.clone(),
                                    None,
                                    actions::Object::Constraint(
                                        qualifier.into(),
                                        name.into(),
                                        n.clone(),
                                        kind.clone(),
                                    ),
                                )
                            })
                            .collect(),
                        cx,
                    ),
                )
                .child(
                    self.table_group(
                        db,
                        name,
                        "Triggers",
                        triggers
                            .iter()
                            .map(|n| {
                                (
                                    n.clone(),
                                    engine.and_then(|e| {
                                        actions::Object::Trigger(qualifier.into(), n.clone())
                                            .definition_sql(e)
                                    }),
                                    actions::Object::Trigger(qualifier.into(), n.clone()),
                                )
                            })
                            .collect(),
                        cx,
                    ),
                );
        }
        group
    }

    fn table_group(
        &self,
        db: &str,
        table: &str,
        label: &'static str,
        items: Vec<(String, Option<String>, actions::Object)>,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let key = (table.to_owned(), label);
        let opened = self.catalogs[db].expanded_table_groups.contains(&key);
        let database = db.to_owned();
        let owner = cx.weak_entity();
        let busy = self.locked
            || self.selecting
            || !self.mutations_allowed
            || self
                .connection
                .as_ref()
                .is_some_and(|c| c.session.read_only());
        let item_color = match label {
            "Columns" => cx.theme().link,
            "Indexes" => cx.theme().success,
            "Constraints" => cx.theme().warning,
            "Triggers" => cx.theme().danger,
            _ => cx.theme().muted_foreground,
        };
        let engine = self.connection.as_ref().map(|c| c.info.engine);
        let view = self.catalogs[db]
            .objects
            .views
            .iter()
            .any(|name| name == table);
        v_flex()
            .w_full()
            .child(
                row(
                    cx,
                    SharedString::from(format!("table-group:{db:?}:{table:?}:{label}")),
                    4.,
                )
                .child(chevron(opened))
                .child(icon(IconName::Folder).text_color(cx.theme().link))
                .child(format!("{label}  {}", items.len()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(catalog) = this.catalogs.get_mut(&database) {
                        if !catalog.expanded_table_groups.remove(&key) {
                            catalog.expanded_table_groups.insert(key.clone());
                        }
                        cx.notify();
                    }
                })),
            )
            .when(opened, |group| {
                group.children(
                    items
                        .into_iter()
                        .enumerate()
                        .map(|(index, (name, sql, object))| {
                            let owner = owner.clone();
                            row(
                                cx,
                                SharedString::from(format!(
                                    "table-item:{db:?}:{table:?}:{label}:{index}"
                                )),
                                5.,
                            )
                            .child(
                                icon(if label == "Columns" {
                                    IconName::Columns3
                                } else {
                                    IconName::Table2
                                })
                                .text_color(item_color),
                            )
                            .child(div().truncate().child(name))
                            .on_click(cx.listener(move |_, event: &ClickEvent, _, cx| {
                                if (event.click_count() >= 2
                                    || matches!(event, ClickEvent::Keyboard(_)))
                                    && let Some(sql) = &sql
                                {
                                    cx.emit(Event::NewConsole(sql.clone()));
                                }
                            }))
                            .context_menu(move |menu, _, _| {
                                // A view's columns can be copied, but never altered as table columns.
                                let ddl_engine = if view { None } else { engine };
                                actions::menu(menu, &owner, object.clone(), busy, ddl_engine)
                            })
                        }),
                )
            })
    }
}

mod tables;
use super::*;

impl Explorer {
    fn database_row(
        &self,
        db: &str,
        is_active: bool,
        filter: &str,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let catalog = self.catalogs.get(db);
        let expanded = if filter.is_empty() {
            catalog.is_some_and(|c| c.expanded)
        } else {
            !self.search_collapsed.contains(&format!("db:{db}"))
        };
        let owner = cx.weak_entity();
        let busy = self.locked || self.selecting;
        let mutation_busy = busy
            || !self.mutations_allowed
            || self
                .connection
                .as_ref()
                .is_some_and(|c| c.session.read_only());
        let engine = self.connection.as_ref().map(|c| c.info.engine);
        let can_switch = engine.is_some_and(|e| e.capabilities().switch_database);
        let postgres = engine.is_some_and(|e| e.capabilities().separate_schema);
        let key = db.to_owned();
        let select = db.to_owned();
        let context = db.to_owned();
        let base = h_flex()
            .w_full()
            .flex_shrink_0()
            .pl_3()
            .child(
                Button::new(SharedString::from(format!("toggle:{db}")))
                    .small()
                    .ghost()
                    .accessibility_label(format!(
                        "{} {db}",
                        if expanded { "Collapse" } else { "Expand" }
                    ))
                    .icon(chevron(expanded))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle(&key, cx))),
            )
            .child(
                row(cx, SharedString::from(format!("use:{db}")), 0.)
                    .flex_1()
                    .min_w_0()
                    .child(icon(IconName::Database).text_color(cx.theme().link))
                    .child(div().flex_1().truncate().child(db.to_owned()))
                    .when(is_active, |r| {
                        r.child(div().text_xs().text_color(cx.theme().success).child("SQL"))
                    })
                    .on_click(cx.listener(move |this, _, w, cx| {
                        if !can_switch {
                            this.toggle(&select, cx);
                        } else {
                            this.select_database(select.clone(), w, cx);
                        }
                    }))
                    .context_menu(move |menu, _, _| {
                        let toggle = context.clone();
                        let select = context.clone();
                        let refresh = context.clone();
                        let chart = context.clone();
                        let backup = context.clone();
                        let object = actions::Object::Database(context.clone());
                        let menu = menu.item(item(
                            &owner,
                            if expanded {
                                "Collapse database"
                            } else {
                                "Expand database"
                            },
                            if expanded {
                                IconName::ChevronsDownUp
                            } else {
                                IconName::ChevronsUpDown
                            },
                            move |this, _, cx| this.toggle(&toggle, cx),
                        ));
                        let menu = menu
                            .when(can_switch, |menu| {
                                menu.item(
                                    item(
                                        &owner,
                                        "Use database for SQL",
                                        IconName::Database,
                                        move |this, w, cx| {
                                            this.select_database(select.clone(), w, cx)
                                        },
                                    )
                                    .checked(is_active)
                                    .disabled(busy),
                                )
                            })
                            .item(
                                item(
                                    &owner,
                                    "Refresh database objects",
                                    IconName::RefreshCw,
                                    move |this, _, cx| this.load(refresh.clone(), false, cx),
                                )
                                .disabled(busy),
                            )
                            .separator()
                            .item(
                                item(
                                    &owner,
                                    "View schema diagram",
                                    IconName::Network,
                                    move |this, w, cx| this.diagram(chart.clone(), None, w, cx),
                                )
                                .disabled(busy),
                            )
                            .when(engine.is_some(), |menu| {
                                menu.item(
                                    item(
                                        &owner,
                                        "Back up database…",
                                        IconName::DatabaseBackup,
                                        move |_, _, cx| {
                                            cx.emit(Event::BackupDatabase(backup.clone()))
                                        },
                                    )
                                    .disabled(busy),
                                )
                            });
                        actions::menu(menu, &owner, object, mutation_busy, engine)
                    }),
            );
        let group = v_flex().w_full().flex_shrink_0().child(base);
        if !expanded {
            return group;
        }
        let db_name = db.to_owned();
        let reload = Button::new(SharedString::from(format!("load:{db}")))
            .small()
            .ghost()
            .label(if catalog.is_some() {
                "Retry"
            } else {
                "Load database objects"
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.catalogs.entry(db_name.clone()).or_default().expanded = true;
                this.load(db_name.clone(), false, cx)
            }));
        let Some(catalog) = catalog else {
            return group.child(reload);
        };
        if catalog.loading {
            return group.child(div().pl_8().child("Loading database objects…"));
        }
        if let Some(err) = &catalog.error {
            return group
                .child(
                    div()
                        .pl_8()
                        .text_color(cx.theme().danger)
                        .child(err.clone()),
                )
                .child(reload);
        }
        let group = group.when_some(catalog.objects.schema.as_ref(), |group, schema| {
            group.child(
                div()
                    .pl_8()
                    .text_color(cx.theme().muted_foreground)
                    .child(schema.clone()),
            )
        });
        let opened = if filter.is_empty() {
            !catalog.collapsed_folder
        } else {
            !self.search_collapsed.contains(&format!("tables:{db}"))
        };
        let folder = db.to_owned();
        let group = group.child(
            row(cx, SharedString::from(format!("folder:{db}")), 2.)
                .child(chevron(opened))
                .child(icon(IconName::Folder).text_color(cx.theme().link))
                .child(format!("Tables  {}", catalog.objects.tables.len()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.toggle_search_collapse(format!("tables:{folder}"), cx) {
                        cx.notify();
                        return;
                    }
                    if let Some(node) = this.catalogs.get_mut(&folder) {
                        node.collapsed_folder = !node.collapsed_folder;
                        cx.notify();
                    }
                })),
        );
        let all = filter.is_empty()
            || db.to_lowercase().contains(filter)
            || catalog
                .objects
                .schema
                .as_ref()
                .is_some_and(|schema| schema.to_lowercase().contains(filter));
        let limit = 200 + catalog.extra;
        let mut tables = catalog
            .objects
            .tables
            .iter()
            .filter(|t| all || t.to_lowercase().contains(filter))
            .collect::<Vec<_>>();
        let schema = catalog.objects.schema.as_deref().unwrap_or(db);
        tables.sort_by_key(|name| {
            !self
                .pinned
                .contains(&(db.to_owned(), schema.to_owned(), (*name).to_string()))
        });
        let more = db.to_owned();
        let group = group
            .when(opened, |group| {
                group.children(
                    tables
                        .iter()
                        .take(limit)
                        .map(|t| self.table_row(db, t, false, cx)),
                )
            })
            .when(opened && tables.is_empty(), |group| {
                group.child(
                    div()
                        .pl_10()
                        .child(if all { "No tables" } else { "No tables match" }),
                )
            })
            .when(opened && tables.len() > limit, |group| {
                group.child(
                    row(cx, SharedString::from(format!("more:{db}")), 3.)
                        .child("Show more")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(node) = this.catalogs.get_mut(&more) {
                                node.extra += 200;
                                cx.notify();
                            }
                        })),
                )
            });
        let views_opened = if filter.is_empty() {
            !catalog.collapsed_views
        } else {
            !self.search_collapsed.contains(&format!("views:{db}"))
        };
        let folder = db.to_owned();
        let views = catalog
            .objects
            .views
            .iter()
            .filter(|name| all || name.to_lowercase().contains(filter))
            .take(limit + 1)
            .collect::<Vec<_>>();
        let more_views = db.to_owned();
        let mut triggers: Vec<String> = catalog
            .objects
            .triggers
            .values()
            .flatten()
            .cloned()
            .collect();
        if postgres {
            triggers.sort();
            triggers.dedup();
        }
        let events = engine.is_some_and(|e| e.capabilities().events);
        let group = group
            .child(
                row(cx, SharedString::from(format!("views:{db}")), 2.)
                    .child(chevron(views_opened))
                    .child(icon(IconName::Folder).text_color(cx.theme().link))
                    .child(format!("Views  {}", catalog.objects.views.len()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.toggle_search_collapse(format!("views:{folder}"), cx) {
                            cx.notify();
                            return;
                        }
                        if let Some(node) = this.catalogs.get_mut(&folder) {
                            node.collapsed_views = !node.collapsed_views;
                            cx.notify();
                        }
                    })),
            )
            .when(views_opened, |group| {
                group.children(
                    views
                        .iter()
                        .take(limit)
                        .map(|name| self.table_row(db, name, true, cx)),
                )
            })
            .when(views_opened && views.is_empty(), |group| {
                group.child(
                    div()
                        .pl_10()
                        .child(if all { "No views" } else { "No views match" }),
                )
            })
            .when(views_opened && views.len() > limit, |group| {
                group.child(
                    row(cx, SharedString::from(format!("more-views:{db}")), 3.)
                        .child("Show more")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(node) = this.catalogs.get_mut(&more_views) {
                                node.extra += 200;
                                cx.notify();
                            }
                        })),
                )
            });
        let group =
            group.child(self.object_group(db, "Triggers", "TRIGGER", &triggers, filter, cx));
        if !engine.is_some_and(|e| e.capabilities().routines) {
            return group;
        }
        group
            .child(self.object_group(
                db,
                "Functions",
                "FUNCTION",
                &catalog.objects.functions,
                filter,
                cx,
            ))
            .child(self.object_group(
                db,
                "Procedures",
                "PROCEDURE",
                &catalog.objects.procedures,
                filter,
                cx,
            ))
            .when(events, |g| {
                g.child(self.object_group(
                    db,
                    "Events",
                    "EVENT",
                    &catalog.objects.events,
                    filter,
                    cx,
                ))
            })
    }

    fn object_group(
        &self,
        db: &str,
        label: &'static str,
        kind: &'static str,
        items: &[String],
        filter: &str,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let opened = if filter.is_empty() {
            self.catalogs[db].expanded_objects.contains(label)
        } else {
            !self
                .search_collapsed
                .contains(&format!("group:{db}:{label}"))
        };
        let database = db.to_owned();
        let all = filter.is_empty() || db.to_lowercase().contains(filter);
        let owner = cx.weak_entity();
        let busy = self.locked
            || self.selecting
            || !self.mutations_allowed
            || self
                .connection
                .as_ref()
                .is_some_and(|c| c.session.read_only());
        let item_color = match kind {
            "TRIGGER" => cx.theme().danger,
            "FUNCTION" => cx.theme().success,
            "PROCEDURE" => cx.theme().warning,
            _ => cx.theme().link,
        };
        let engine = self.connection.as_ref().map(|c| c.info.engine);
        v_flex()
            .w_full()
            .child(
                row(
                    cx,
                    SharedString::from(format!("object-group:{db:?}:{label}")),
                    2.,
                )
                .child(chevron(opened))
                .child(icon(IconName::Folder).text_color(cx.theme().link))
                .child(format!("{label}  {}", items.len()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.toggle_search_collapse(format!("group:{database}:{label}"), cx) {
                        cx.notify();
                        return;
                    }
                    if let Some(catalog) = this.catalogs.get_mut(&database) {
                        if !catalog.expanded_objects.remove(label) {
                            catalog.expanded_objects.insert(label);
                        }
                        cx.notify();
                    }
                })),
            )
            .when(opened, |group| {
                group.children(
                    items
                        .iter()
                        .filter(|name| all || name.to_lowercase().contains(filter))
                        .map(|name| {
                            let owner = owner.clone();
                            let qualifier =
                                self.catalogs[db].objects.schema.as_deref().unwrap_or(db);
                            let object = match kind {
                                "TRIGGER" => {
                                    actions::Object::Trigger(qualifier.to_owned(), name.clone())
                                }
                                "FUNCTION" => {
                                    actions::Object::Function(qualifier.to_owned(), name.clone())
                                }
                                "PROCEDURE" => {
                                    actions::Object::Procedure(qualifier.to_owned(), name.clone())
                                }
                                _ => actions::Object::Event(qualifier.to_owned(), name.clone()),
                            };
                            let sql = engine.and_then(|e| object.definition_sql(e));
                            row(
                                cx,
                                SharedString::from(format!("object:{db:?}:{kind}:{name:?}")),
                                3.,
                            )
                            .child(icon(IconName::Table2).text_color(item_color))
                            .child(div().truncate().child(name.clone()))
                            .on_click(cx.listener(move |_, event: &ClickEvent, _, cx| {
                                if (event.click_count() >= 2
                                    || matches!(event, ClickEvent::Keyboard(_)))
                                    && let Some(sql) = &sql
                                {
                                    cx.emit(Event::NewConsole(sql.clone()));
                                }
                            }))
                            .context_menu(move |menu, _, _| {
                                actions::menu(menu, &owner, object.clone(), busy, engine)
                            })
                        }),
                )
            })
    }

    pub(super) fn tree(&self, connection: &Connection, cx: &Context<Self>) -> impl IntoElement {
        let owner = cx.weak_entity();
        let filter = self.search.read(cx).value().trim().to_lowercase();
        let show = if filter.is_empty() {
            !self.collapsed
        } else {
            !self.search_collapsed.contains("root")
        };
        let active = connection.database.clone();
        let busy = self.locked || self.selecting;
        let databases = connection.info.databases.clone();
        let hidden = self.hidden.clone();
        let count = databases.iter().filter(|db| !hidden.contains(*db)).count();
        let source = row(cx, "source", 0.)
            .child(chevron(show))
            .child(icon(IconName::Database))
            .child(
                div().flex_1().truncate().child(
                    self.heading
                        .clone()
                        .unwrap_or_else(|| connection.info.profile_name.clone()),
                ),
            )
            .when(self.embedded, |row| {
                row.child(
                    tool(
                        "source-console",
                        "New SQL console on this connection",
                        IconName::SquarePen,
                    )
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.stop_propagation();
                        cx.emit(Event::NewConsole(String::new()));
                    })),
                )
                .child(
                    tool("disconnect", "Disconnect", IconName::Power)
                        .disabled(busy)
                        .on_click(cx.listener(|_, _, _, cx| {
                            cx.stop_propagation();
                            cx.emit(Event::RequestDisconnect);
                        })),
                )
            })
            .on_click(cx.listener(|this, _, _, cx| {
                if this.toggle_search_collapse("root".into(), cx) {
                    cx.notify();
                    return;
                }
                this.collapsed = !this.collapsed;
                cx.notify()
            }))
            .context_menu(move |menu, window, cx| {
                let active = active.clone();
                let unavailable = active.is_none() || busy;
                let databases = databases.clone();
                let target = owner.clone();
                action_menu(menu)
                    .accessibility_label("Connection actions")
                    .item(
                        item(
                            &owner,
                            "New SQL console",
                            IconName::SquarePen,
                            |_, _, cx| cx.emit(Event::NewConsole(String::new())),
                        )
                        .action(Box::new(crate::workspace::NewConsole)),
                    )
                    .item(
                        item(
                            &owner,
                            "Refresh database objects",
                            IconName::RefreshCw,
                            move |this, _, cx| {
                                if let Some(db) = &active {
                                    this.load(db.clone(), false, cx)
                                }
                            },
                        )
                        .disabled(unavailable),
                    )
                    .separator()
                    .submenu_with_icon(
                        Some(IconName::Database.into()),
                        format!("Visible databases ({count}/{})", databases.len()),
                        window,
                        cx,
                        move |menu, _, menu_cx| {
                            let mut menu = choice_menu(menu);
                            let submenu = menu_cx.weak_entity();
                            for db in &databases {
                                menu = menu.item(visibility_item(&target, &submenu, db.clone()));
                            }
                            menu
                        },
                    )
                    .item(item(
                        &owner,
                        "Connections…",
                        IconName::Server,
                        |_, _, cx| cx.emit(Event::Manage),
                    ))
                    .separator()
                    .item(
                        item(&owner, "Disconnect", IconName::Power, |_, _, cx| {
                            cx.emit(Event::RequestDisconnect)
                        })
                        .disabled(busy),
                    )
            });
        let databases = &connection.info.databases;
        let visible = databases
            .iter()
            .filter(|name| !self.hidden.contains(*name))
            .collect::<Vec<_>>();
        let matches = visible
            .into_iter()
            .filter(|db| {
                filter.is_empty()
                    || db.to_lowercase().contains(&filter)
                    || self.catalogs.get(*db).is_some_and(|c| {
                        c.objects
                            .schema
                            .as_ref()
                            .is_some_and(|schema| schema.to_lowercase().contains(&filter))
                            || c.objects
                                .tables
                                .iter()
                                .chain(&c.objects.views)
                                .chain(&c.objects.functions)
                                .chain(&c.objects.procedures)
                                .chain(&c.objects.events)
                                .chain(c.objects.triggers.values().flatten())
                                .any(|t| t.to_lowercase().contains(&filter))
                    })
            })
            .collect::<Vec<_>>();
        v_flex()
            .when(!self.embedded, |d| d.flex_1().min_h_0())
            .child(
                v_flex()
                    .id("database-tree")
                    .when(!self.embedded, |d| d.flex_1().min_h_0().overflow_y_scroll())
                    .child(source)
                    .when(show, |root| {
                        root.children(matches.iter().map(|db| {
                            self.database_row(
                                db,
                                connection.database.as_ref() == Some(*db),
                                &filter,
                                cx,
                            )
                        }))
                        .when(matches.is_empty(), |root| {
                            root.child(div().px_3().child(if filter.is_empty() {
                                "No databases available."
                            } else {
                                "No loaded objects match."
                            }))
                        })
                    }),
            )
    }
}

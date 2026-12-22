use super::*;
impl Explorer {
    pub fn select_database(&mut self, database: String, _: &mut Window, cx: &mut Context<Self>) {
        if self
            .connection
            .as_ref()
            .is_some_and(|c| c.info.engine.capabilities().switch_database)
        {
            self.load(database, true, cx);
        }
    }

    pub(super) fn load(&mut self, db: String, select: bool, cx: &mut Context<Self>) {
        let Some(conn) = self.connection.as_ref() else {
            return;
        };
        if self.selecting || (self.locked && select) {
            return;
        }
        let catalog = self.catalogs.entry(db.clone()).or_default();
        if catalog.loading && !select {
            return;
        }
        catalog.loading = true;
        catalog.error = None;
        if select {
            catalog.expanded = true;
            self.selecting = true;
            cx.emit(Event::ActivityChanged);
        }
        cx.notify();
        let session = conn.session.clone();
        let task = cx.background_spawn(async move {
            let selection = if select {
                session.select_database(&db).map(|_| ())
            } else {
                Ok(())
            };
            let result = if selection.is_ok() {
                Some(
                    session
                        .explorer_catalog(&db)
                        .map(|objects| (objects.retained_bytes(), objects)),
                )
            } else {
                None
            };
            (session, db, selection, result)
        });
        cx.spawn(async move |this, cx| {
            let (session, db, selection, result) = task.await;
            let _ = this.update(cx, |this, cx| {
                if select {
                    this.selecting = false;
                    cx.emit(Event::ActivityChanged);
                }
                let Some(conn) = this.connection.as_mut() else {
                    return;
                };
                if !Arc::ptr_eq(&conn.session, &session) {
                    return;
                }
                let catalog = this.catalogs.entry(db.clone()).or_default();
                catalog.loading = false;
                if let Err(e) = selection {
                    cx.emit(Event::Message(e.to_string()));
                    cx.notify();
                    return;
                }
                if select {
                    conn.database = Some(db.clone());
                    this.selected = None;
                    cx.emit(Event::Database(Some(db.clone())));
                }
                let Some(result) = result else { return };
                match result {
                    Ok((bytes, objects)) => {
                        catalog.bytes = bytes;
                        catalog.last_used = Some(std::time::Instant::now());
                        catalog.objects = objects;
                        catalog.error = None;
                    }
                    Err(e) => {
                        if catalog.objects.tables.is_empty() {
                            catalog.error = Some(e.to_string());
                        }
                        cx.emit(Event::Message(e.to_string()));
                    }
                }
                this.trim_catalogs(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn toggle_search_collapse(&mut self, key: String, cx: &App) -> bool {
        if self.search.read(cx).value().trim().is_empty() {
            return false;
        }
        if !self.search_collapsed.remove(&key) {
            self.search_collapsed.insert(key);
        }
        true
    }

    pub(super) fn toggle(&mut self, db: &str, cx: &mut Context<Self>) {
        if self.toggle_search_collapse(format!("db:{db}"), cx) {
            cx.notify();
            return;
        }
        if let Some(catalog) = self.catalogs.get_mut(db) {
            catalog.expanded = !catalog.expanded;
            catalog.last_used = Some(std::time::Instant::now());
        } else if !self.selecting {
            self.catalogs.entry(db.into()).or_default().expanded = true;
            self.load(db.into(), false, cx);
        }
        self.trim_catalogs(cx);
        cx.notify();
    }

    pub(super) fn visibility(&mut self, db: String, visible: bool, cx: &mut Context<Self>) {
        let Some(conn) = self.connection.as_ref() else {
            return;
        };
        if visible {
            self.hidden.remove(&db);
        } else {
            self.hidden.insert(db);
        }
        let path = visibility_path(&conn.profile_id);
        self.trim_catalogs(cx);
        let save = || -> std::io::Result<()> {
            let file = tempfile::NamedTempFile::new_in(config_dir())?;
            serde_json::to_writer(&file, &self.hidden)?;
            file.persist(path)?;
            Ok(())
        };
        if let Err(e) = save() {
            cx.emit(Event::Message(format!(
                "Could not save database visibility: {e}"
            )));
        }
        cx.notify();
    }
}

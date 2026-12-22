use super::*;

// Explorer identity is stable even when a profile is edited or opened twice.
pub(super) type SourceId = gpui::EntityId;

pub(super) struct Source {
    pub history: navigation::History,
    pub explorer: Entity<Explorer>,
    pub connection: Option<Connection>,
    pub known: bool,
    pub database_busy: bool,
    pub pending: Option<SavedSource>,
}

impl Source {
    pub(super) fn snapshot(&self, active: &str) -> SavedSource {
        let mut saved = SavedSource {
            profile_name: self.name().to_owned(),
            active: active.to_owned(),
            ..Default::default()
        };
        if let Some(connection) = &self.connection {
            saved.profile_id.clone_from(&connection.profile_id);
            saved.table_target = Some(connection.session.recovery_target());
        } else if let Some(pending) = &self.pending {
            saved.profile_id.clone_from(&pending.profile_id);
            saved.table_target.clone_from(&pending.table_target);
            if !pending.tables.is_empty() {
                saved.active.clone_from(&pending.active);
                saved.tables.clone_from(&pending.tables);
            }
        }
        saved
    }

    pub fn name(&self) -> &str {
        self.connection
            .as_ref()
            .map(|c| c.info.profile_name.as_str())
            .or_else(|| {
                self.pending
                    .as_ref()
                    .map(|s| s.profile_name.as_str())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or("Offline")
    }
}

impl Workspace {
    pub(super) fn active_source(&self) -> SourceId {
        self.active_tab()
            .map(Tab::source)
            .unwrap_or_else(|| *self.sources.first_key_value().unwrap().0)
    }

    pub(super) fn source_label(&self, id: SourceId) -> String {
        let source = &self.sources[&id];
        let name = source.name();
        let mut label = name.to_string();
        let previous = self
            .sources
            .range(..id)
            .filter(|(_, s)| s.name() == name)
            .count();
        if previous > 0 {
            label.push_str(&format!(" ({})", previous + 1));
        }
        if source.connection.is_none() && name != "Offline" {
            label.push_str(" · Offline");
        }
        label
    }

    pub(super) fn current(&self) -> &Source {
        &self.sources[&self.active_source()]
    }

    pub(super) fn add_source(
        &mut self,
        startup: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> SourceId {
        let search = self.explorer_search.clone();
        let explorer = cx.new(|cx| Explorer::with_search(search, true, window, cx));
        let id = explorer.entity_id();
        if !startup {
            explorer.update(cx, |e, _| e.skip_startup());
        }
        Self::listen(id, &explorer, window, cx);
        self.sources.insert(
            id,
            Source {
                history: Default::default(),
                explorer,
                connection: None,
                known: true,
                database_busy: false,
                pending: None,
            },
        );
        id
    }

    pub(super) fn restore_source(
        &mut self,
        id: SourceId,
        mut state: SavedSource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let initial = state
            .documents
            .iter()
            .find(|d| d.draft.is_some())
            .map(|d| d.id.clone())
            .unwrap_or_else(|| state.active.clone());
        for mut doc in std::mem::take(&mut state.documents) {
            let sql = doc.draft.take().unwrap_or_else(|| doc.saved.clone());
            self.add_document(id, doc, sql, window, cx);
        }
        if self.tabs.iter().any(|tab| tab.id() == initial) {
            self.active = initial;
        }
        self.sources.get_mut(&id).unwrap().pending = Some(state);
    }

    pub(super) fn connect(
        &mut self,
        origin: SourceId,
        conn: Connection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Reattach offline tabs only to their own profile. A second login to
        // a live profile gets its own transaction and its own explorer.
        let available = |s: &Source| {
            s.connection.is_none()
                && s.pending
                    .as_ref()
                    .is_some_and(|p| p.profile_id == conn.profile_id)
        };
        let id = if available(&self.sources[&origin]) {
            origin
        } else if let Some((&id, _)) = self.sources.iter().find(|(_, s)| available(s)) {
            id
        } else if self.sources[&origin].connection.is_none()
            && self.sources[&origin]
                .pending
                .as_ref()
                .is_none_or(|p| p.profile_id.is_empty())
        {
            origin
        } else {
            self.add_source(false, window, cx)
        };
        self.sources[&id]
            .explorer
            .update(cx, |e, cx| e.connected(conn, cx));
    }

    pub(super) fn change_connection(
        &mut self,
        source: SourceId,
        conn: Option<Connection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let order = self.tab_order();
        let owner = self.sources.get_mut(&source).unwrap();
        owner.history = Default::default();
        let old = std::mem::replace(&mut owner.connection, conn);
        owner.known = true;
        self.tabs
            .retain(|tab| tab.source() != source || matches!(tab, Tab::Sql { .. }));
        if let Some(conn) = &owner.connection {
            self.beside = None;
            self.renaming = None;
            self.status = format!("Connected to {}", conn.info.profile_name);
            let state = owner
                .pending
                .take()
                .filter(|state| state.matches_connection(conn));
            self.update_consoles(source, window, cx);
            if let Some(state) = state {
                for (id, spec) in state.tables {
                    self.open_table(source, spec, Some(id), window, cx);
                }
                self.sort_tabs(&order);
                if self.tabs.iter().any(|t| t.id() == state.active) {
                    self.active = state.active;
                }
            }
            if self.active_tab().is_none_or(|tab| tab.source() != source) {
                if let Some(tab) = self.tabs.iter().find(|tab| tab.source() == source) {
                    self.active = tab.id().into();
                } else {
                    self.new_console(source, String::new(), window, cx);
                }
            }
        } else {
            self.disconnected(source, old, window, cx);
        }
        self.sync_controls(cx);
        self.schedule_save(cx);
    }

    fn disconnected(
        &mut self,
        source: SourceId,
        old: Option<Connection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dirty = self
            .tabs
            .iter()
            .any(|t| t.source() == source && t.dirty(cx));
        if let Some(conn) = old {
            self.status = format!("Disconnected · {}", conn.info.profile_name);
            if dirty {
                self.sources.get_mut(&source).unwrap().pending = Some(SavedSource {
                    profile_name: conn.info.profile_name.clone(),
                    profile_id: conn.profile_id,
                    table_target: Some(conn.session.recovery_target()),
                    ..Default::default()
                });
            }
        }
        if self.sources.len() > 1 && !dirty {
            self.tabs.retain(|t| t.source() != source);
            self.sources.remove(&source);
        } else {
            self.update_consoles(source, window, cx);
        }
        if self.active_tab().is_none() {
            self.renaming = None;
            self.active = self
                .beside
                .take()
                .filter(|id| self.tabs.iter().any(|t| t.id() == id))
                .or_else(|| self.tabs.first().map(|t| t.id().into()))
                .unwrap_or_default();
        } else if self
            .beside
            .as_ref()
            .is_some_and(|id| !self.tabs.iter().any(|t| t.id() == id))
        {
            self.beside = None;
        }
    }

    pub(super) fn update_consoles(
        &self,
        source: SourceId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let owner = &self.sources[&source];
        for tab in self.tabs.iter().filter(|t| t.source() == source) {
            if let Tab::Sql { view, .. } = tab {
                view.update(cx, |v, cx| {
                    v.set_connection(owner.connection.clone(), window, cx);
                    v.set_database_known(owner.known, cx);
                });
            }
        }
    }
}

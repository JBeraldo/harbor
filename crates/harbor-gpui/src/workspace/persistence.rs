use super::*;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

#[derive(Default)]
pub(super) struct Saves {
    debounce: Option<gpui::Task<()>>,
    writer: Writer,
    pending: Option<Action>,
    changed: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Action {
    Close,
    ToggleRecovery,
}

impl Saves {
    pub(super) fn pending(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn closing(&self) -> bool {
        self.pending == Some(Action::Close)
    }
}

// Jobs may start out of order on the background executor. Only the worker
// touches the lock, including while serializing and syncing the file.
#[derive(Default)]
struct Writer {
    next: u64,
    latest: Arc<Mutex<u64>>,
}

impl Writer {
    fn prepare(
        &mut self,
        path: PathBuf,
        session: Session,
    ) -> impl FnOnce() -> Result<(), String> + Send + 'static {
        self.next += 1;
        let revision = self.next;
        let latest = self.latest.clone();
        move || {
            let mut last = latest.lock().map_err(|_| "Workspace writer unavailable")?;
            if revision <= *last {
                return Ok(());
            }
            *last = revision;
            session.write(&path)
        }
    }
}

impl Workspace {
    pub(super) fn snapshot(&self, closing: bool, cx: &App) -> Session {
        let mut session = Session {
            profile_id: self
                .connection
                .as_ref()
                .map(|c| c.profile_id.clone())
                .unwrap_or_default(),
            table_target: self
                .connection
                .as_ref()
                .map(|c| c.session.recovery_target()),
            active: self.active.clone(),
            recover: self.recover,
            recover_rows: self.recover_rows,
            layout: self.layout.clone(),
            ..Default::default()
        };
        // Closing discards only drafts the user could see and confirm.
        if self.recover_rows {
            session.staged.clone_from(&self.waiting_drafts);
        }
        session.tab_order = self.tabs.iter().map(|tab| tab.id().to_owned()).collect();
        for tab in &self.tabs {
            match tab {
                Tab::Sql { doc, view } => session.documents.push(doc.snapshot(
                    &view.read(cx).editor.read(cx).value(),
                    self.recover && !closing,
                )),
                Tab::Table { id, view } => {
                    let spec = view.read(cx).spec();
                    if spec.equality_filters.is_empty() {
                        session.tables.push((id.clone(), spec));
                        if self.recover_rows
                            && !closing
                            && let Some(draft) = view.read(cx).row_draft()
                        {
                            let key = if session.staged.contains_key(id) {
                                Uuid::new_v4().to_string()
                            } else {
                                id.clone()
                            };
                            session.staged.insert(key, draft);
                        }
                    }
                }
            }
        }
        if self.connection.is_none()
            && let Some(pending) = &self.pending
        {
            session.profile_id = pending.profile_id.clone();
            session.table_target.clone_from(&pending.table_target);
            let mut order = pending.tab_order.clone();
            for id in &session.tab_order {
                if !order.contains(id) {
                    order.push(id.clone());
                }
            }
            session.tab_order = order;
            session.active = pending.active.clone();
            session.tables = pending.tables.clone();
        }
        session
    }

    fn write_snapshot(&mut self, cx: &mut Context<Self>) -> gpui::Task<Result<(), String>> {
        let Some(path) = self.session_path.clone() else {
            return gpui::Task::ready(Ok(()));
        };
        let session = self.snapshot(self.saves.closing(), cx);
        let write = self.saves.writer.prepare(path, session);
        cx.background_spawn(async move { write() })
    }

    pub(super) fn flush_on_quit(
        &mut self,
        cx: &mut Context<Self>,
    ) -> impl Future<Output = ()> + use<> {
        self.saves.debounce = None;
        let work = self.write_snapshot(cx);
        async move {
            if let Err(error) = work.await {
                eprintln!("Could not save workspace before quitting: {error}");
            }
        }
    }

    pub(super) fn schedule_save(&mut self, cx: &mut Context<Self>) {
        if self.session_path.is_none() {
            return;
        }
        if self.saves.pending() {
            self.saves.changed = true;
            return;
        }
        self.saves.debounce = Some(cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(200))
                .await;
            let Ok(work) = view.update(cx, |this, cx| this.write_snapshot(cx)) else {
                return;
            };
            if let Err(error) = work.await {
                let _ = view.update(cx, |this, cx| {
                    this.status = format!("Could not save workspace: {error}");
                    cx.notify();
                });
            }
        }));
    }

    pub(super) fn toggle_drafts(&mut self, cx: &mut Context<Self>) {
        self.toggle_recovery(false, cx);
    }

    pub(super) fn request_row_recovery(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saves.pending() || self.prompting || self.session_path.is_none() {
            return;
        }
        if self.recover_rows && self.waiting_drafts.is_empty() {
            return self.toggle_recovery(true, cx);
        }
        let (title, detail, action) = if self.recover_rows {
            (
                "Delete unopened table drafts?",
                "Turning recovery off also deletes locally stored changes from other connections.",
                "Delete drafts",
            )
        } else {
            (
                "Save staged table values on this device?",
                concat!(
                    "Harbor will save row keys and changes from regular table tabs in the workspace file. ",
                    "The file is unencrypted. Anyone with access to it can read these values."
                ),
                "Enable recovery",
            )
        };
        self.prompting = true;
        let answer = crate::components::confirm(window, title, Some(detail), action, cx);
        cx.spawn(async move |view, cx| {
            let confirmed = answer.await;
            let _ = view.update(cx, |this, cx| {
                this.prompting = false;
                if confirmed {
                    this.toggle_recovery(true, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle_recovery(&mut self, rows: bool, cx: &mut Context<Self>) {
        if self.saves.pending() || self.prompting {
            return;
        }
        self.saves.debounce = None;
        self.saves.pending = Some(Action::ToggleRecovery);
        if rows {
            self.recover_rows = !self.recover_rows;
        } else {
            self.recover = !self.recover;
        }
        let work = self.write_snapshot(cx);
        cx.spawn(async move |view, cx| {
            let result = work.await;
            let _ = view.update(cx, |this, cx| {
                this.saves.pending = None;
                this.status = match result {
                    Ok(()) if rows && this.recover_rows => {
                        "Saving staged table values locally for recovery.".into()
                    }
                    Ok(()) if rows => {
                        this.waiting_drafts.clear();
                        "Table recovery off. Stored table drafts removed.".into()
                    }
                    Ok(()) if this.recover => "Saving unsaved SQL locally for recovery.".into(),
                    Ok(()) => "Draft recovery off. Stored drafts removed.".into(),
                    Err(error) => {
                        if rows {
                            this.recover_rows = !this.recover_rows;
                        } else {
                            this.recover = !this.recover;
                        }
                        format!("Could not update recovery settings: {error}")
                    }
                };
                if std::mem::take(&mut this.saves.changed) {
                    this.schedule_save(cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn save_and_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.session_path.is_none() {
            window.remove_window();
            return;
        }
        self.saves.debounce = None;
        self.saves.pending = Some(Action::Close);
        self.prompting = true;
        let work = self.write_snapshot(cx);
        cx.spawn_in(window, async move |view, cx| {
            let result = work.await;
            let _ = view.update_in(cx, |this, window, cx| {
                this.prompting = false;
                let changed = std::mem::take(&mut this.saves.changed);
                if result.is_ok() && !changed && !this.busy(cx) {
                    window.remove_window();
                    return;
                }
                this.saves.pending = None;
                this.status = match result {
                    Err(e) => format!("Could not save workspace: {e}"),
                    Ok(()) => {
                        "The workspace changed while saving. Close it again when ready.".into()
                    }
                };
                this.schedule_save(cx);
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui_kit::test]
    fn only_draft_events_debounce_row_recovery(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init);
        let dir = tempfile::tempdir().unwrap();
        cx.add_window(|window, cx| {
            let workspace = cx.new(|cx| Workspace::new(false, window, cx));
            workspace.update(cx, |workspace, cx| {
                workspace.session_path = Some(dir.path().join("session.json"));
                workspace.handle(Event::RowDraftChanged, window, cx);
                assert!(workspace.saves.debounce.is_none());
                workspace.recover_rows = true;
                workspace.handle(Event::Message("Ready".into()), window, cx);
                workspace.handle(Event::ActivityChanged, window, cx);
                assert!(workspace.saves.debounce.is_none());
                workspace.handle(Event::RowDraftChanged, window, cx);
                assert!(workspace.saves.debounce.is_some());
            });
            gpui_kit::base::Root::new(workspace, window, cx)
        });
    }

    #[test]
    fn late_autosave_cannot_restore_discarded_drafts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        let mut writer = Writer::default();
        let snapshot = |draft| Session {
            recover: true,
            documents: vec![Document {
                draft,
                ..Default::default()
            }],
            ..Default::default()
        };
        let autosave = writer.prepare(path.clone(), snapshot(Some("unsaved".into())));
        let close = writer.prepare(path.clone(), snapshot(None));
        close().unwrap();
        autosave().unwrap();
        assert!(Session::load(&path).unwrap().documents[0].draft.is_none());
    }
}

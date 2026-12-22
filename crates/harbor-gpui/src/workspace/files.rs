use super::*;
use std::path::Path;

fn write_sql_atomically(path: &Path, sql: &str) -> std::io::Result<()> {
    use std::io::Write;
    let target = if path
        .symlink_metadata()
        .is_ok_and(|m| m.file_type().is_symlink())
    {
        path.canonicalize()?
    } else {
        path.to_path_buf()
    };
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let permissions = match std::fs::metadata(&target) {
        Ok(m) => Some(m.permissions()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    if let Some(permissions) = permissions {
        file.as_file().set_permissions(permissions)?;
    }
    file.write_all(sql.as_bytes())?;
    file.as_file().sync_all()?;
    file.persist(&target).map_err(|e| e.error)?;
    Ok(())
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

async fn choose_save_path(default_path: Option<&Path>, name: &str) -> Option<std::path::PathBuf> {
    let mut dialog = rfd::AsyncFileDialog::new().add_filter("SQL", &["sql"]);
    if let Some(path) = default_path {
        if let Some(parent) = path.parent() {
            dialog = dialog.set_directory(parent);
        }
        dialog = dialog.set_file_name(file_name(path));
    } else {
        dialog = dialog.set_file_name(name);
    }
    dialog.save_file().await.map(|f| f.path().to_path_buf())
}

impl Workspace {
    pub(super) fn open_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.file_busy || !self.may_switch(cx) {
            return;
        }
        let source = self.active_source();
        self.file_busy = true;
        self.sync_controls(cx);
        cx.notify();
        cx.spawn_in(window, async move |owner, cx| {
            let chosen = rfd::AsyncFileDialog::new()
                .add_filter("SQL", &["sql"])
                .pick_file()
                .await;
            let file = if let Some(handle) = chosen {
                let path = handle.path().to_owned();
                Some(
                    cx.background_spawn(async move {
                        std::fs::read_to_string(&path).map(|sql| (path, sql))
                    })
                    .await,
                )
            } else {
                None
            };
            let _ = owner.update_in(cx, |this, window, cx| {
                this.file_busy = false;
                this.sync_controls(cx);
                match file {
                    Some(Ok((path, sql))) => {
                        if !this.may_switch(cx) {
                            return;
                        }
                        let name = file_name(&path);
                        this.status = format!("Opened {name}");
                        this.add_document(
                            source,
                            Document {
                                id: Uuid::new_v4().to_string(),
                                name,
                                path: Some(path),
                                saved: sql.clone(),
                                draft: None,
                            },
                            sql,
                            window,
                            cx,
                        );
                    }
                    Some(Err(error)) => this.status = format!("Could not open SQL file: {error}"),
                    None => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn save_file(&mut self, save_as: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.file_busy || self.prompting {
            return;
        }
        let Some(Tab::Sql { doc, .. }) = self.active_tab() else {
            return;
        };
        let name = doc.name.clone();
        let id = doc.id.clone();
        let default_path = doc.path.clone();
        let baseline = doc.saved.clone();
        let current = if save_as { None } else { default_path.clone() };
        self.file_busy = true;
        self.sync_controls(cx);
        cx.notify();
        cx.spawn_in(window, async move |owner, cx| {
            let mut target = if current.is_some() {
                current
            } else {
                choose_save_path(default_path.as_deref(), &name).await
            };
            let mut result = None;
            while let Some(path) = target.take() {
                if default_path.as_ref() == Some(&path) {
                    let check_path = path.clone();
                    let expected = baseline.clone();
                    let changed = cx.background_spawn(async move {
                        match std::fs::read(&check_path) {
                            Ok(bytes) => Ok(bytes != expected.as_bytes()),
                            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
                            Err(error) => Err(error),
                        }
                    }).await;
                    match changed {
                        Err(error) => { result = Some(Err(error)); break; }
                        Ok(true) => {
                            let answer = owner.update_in(cx, |_, window, cx| {
                                window.prompt(
                                    PromptLevel::Warning,
                                    "SQL file changed outside Harbor",
                                    Some("The file was changed or removed since it was opened or last saved."),
                                    &["Cancel", "Save a Copy", "Overwrite"],
                                    cx,
                                )
                            });
                            match answer {
                                Ok(answer) => match answer.await {
                                    Ok(1) => {
                                        target = choose_save_path(default_path.as_deref(), &name).await;
                                        continue;
                                    }
                                    Ok(2) => {}
                                    _ => break,
                                },
                                Err(_) => break,
                            }
                        }
                        Ok(false) => {}
                    }
                }
                let snapshot = owner.update_in(cx, |this, _, cx| this.sql_snapshot(&id, cx)).ok().flatten();
                if let Some(snapshot) = snapshot {
                    result = Some(cx.background_spawn(async move {
                        write_sql_atomically(&path, &snapshot).map(|()| (path, snapshot))
                    }).await);
                }
                break;
            }
            let _ = owner.update_in(cx, |this, _, cx| {
                this.file_busy = false;
                this.sync_controls(cx);
                match result {
                    Some(Ok((path, saved))) => {
                        if let Some(Tab::Sql { doc, .. }) =
                            this.tabs.iter_mut().find(|t| t.id() == id)
                        {
                            doc.name = file_name(&path);
                            doc.path = Some(path);
                            doc.saved = saved;
                            this.status = format!("Saved {}", doc.name);
                            this.schedule_save(cx);
                        }
                    }
                    Some(Err(error)) => this.status = format!("Could not save SQL file: {error}"),
                    None => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn sql_snapshot(&self, id: &str, cx: &App) -> Option<String> {
        match self.tabs.iter().find(|tab| tab.id() == id)? {
            Tab::Sql { view, .. } => Some(view.read(cx).editor.read(cx).value().to_string()),
            Tab::Table { .. } => None,
        }
    }

    pub(super) fn rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Tab::Sql { doc, .. }) = self.active_tab() else {
            return;
        };
        let input = cx.new(|cx| InputState::new(window, cx).default_value(doc.name.clone()));
        cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.finish_rename(cx);
            }
        })
        .detach();
        input.update(cx, |v, cx| v.focus(window, cx));
        self.renaming = Some(input);
        cx.notify();
    }

    pub(super) fn finish_rename(&mut self, cx: &mut Context<Self>) {
        let Some(input) = &self.renaming else {
            return;
        };
        let name = input.read(cx).value().trim().to_owned();
        if name.is_empty() {
            self.status = "Enter a console name.".into();
        } else if let Some(Tab::Sql { doc, .. }) =
            self.tabs.iter_mut().find(|t| t.id() == self.active)
        {
            doc.name = name;
            self.renaming = None;
            self.schedule_save(cx);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{TestAppContext, base::Root};

    #[test]
    fn atomic_sql_save_preserves_permissions_and_symlinks() {
        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("query.sql");
        std::fs::write(&target, "old").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::{PermissionsExt, symlink};
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o640)).unwrap();
            let link = directory.path().join("link.sql");
            symlink(&target, &link).unwrap();
            write_sql_atomically(&link, "new").unwrap();
            assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
            assert_eq!(
                target.metadata().unwrap().permissions().mode() & 0o777,
                0o640
            );
        }
        #[cfg(not(unix))]
        write_sql_atomically(&target, "new").unwrap();
        assert_eq!(std::fs::read_to_string(target).unwrap(), "new");
    }

    #[gpui_kit::test]
    async fn saving_an_existing_file_writes_sql_and_marks_that_snapshot_saved(
        cx: &mut TestAppContext,
    ) {
        use gpui_kit::component::WindowExt;
        use gpui_kit::test::{TestAppContextExt, TestWindowExt};
        use std::time::Duration;
        cx.update(crate::init);
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("query.sql");
        std::fs::write(&path, "old").unwrap();
        let mut workspace = None;
        let handle = cx.add_window(|window, cx| {
            let view = cx.new(|cx| Workspace::new(false, window, cx));
            workspace = Some(view.clone());
            Root::new(view, window, cx)
        });
        let workspace = workspace.unwrap();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.close_all_dialogs(cx);
            workspace.update(cx, |this, cx| {
                let Tab::Sql { doc, view, .. } = this.tabs.first_mut().unwrap() else {
                    panic!("expected console")
                };
                doc.path = Some(path.clone());
                doc.saved = "old".into();
                view.read(cx)
                    .editor
                    .clone()
                    .update(cx, |editor, cx| editor.set_value("SELECT 42", window, cx));
                this.save_file(false, window, cx);
                assert!(this.file_busy);
            });
        })
        .unwrap();
        cx.wait_for(handle.into(), Duration::from_secs(5), |_, cx| {
            !workspace.read(cx).file_busy
        })
        .await;
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "SELECT 42");
        cx.update(|cx| {
            let workspace = workspace.read(cx);
            let Tab::Sql { doc, .. } = workspace.tabs.first().unwrap() else {
                panic!("expected console")
            };
            assert_eq!(doc.saved, "SELECT 42");
            assert!(!workspace.tabs[0].dirty(cx));
        });
    }

    #[gpui_kit::test]
    fn save_snapshot_reads_the_requested_console_after_another_tab_is_selected(
        cx: &mut TestAppContext,
    ) {
        cx.update(crate::init);
        let mut workspace = None;
        let handle = cx.add_window(|window, cx| {
            let view = cx.new(|cx| Workspace::new(false, window, cx));
            workspace = Some(view.clone());
            Root::new(view, window, cx)
        });
        let workspace = workspace.unwrap();
        cx.update_window(handle.into(), |_, window, cx| {
            workspace.update(cx, |this, cx| {
                let first = this.active.clone();
                let Tab::Sql { view, .. } = this.active_tab().unwrap() else {
                    panic!("expected SQL console")
                };
                view.read(cx)
                    .editor
                    .clone()
                    .update(cx, |editor, cx| editor.set_value("SELECT 1", window, cx));
                this.new_console(this.active_source(), "SELECT 2".into(), window, cx);
                let Tab::Sql { view, .. } = this.tabs.iter().find(|tab| tab.id() == first).unwrap()
                else {
                    unreachable!()
                };
                view.read(cx)
                    .editor
                    .clone()
                    .update(cx, |editor, cx| editor.set_value("SELECT 3", window, cx));
                assert_eq!(this.sql_snapshot(&first, cx).as_deref(), Some("SELECT 3"));
                assert_eq!(
                    this.sql_snapshot(&this.active, cx).as_deref(),
                    Some("SELECT 2")
                );
            });
        })
        .unwrap();
    }
}

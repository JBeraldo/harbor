use super::{App, Decision, Tab, Workspace};

#[derive(Debug, PartialEq, Eq)]
pub(super) struct WorkspacePolicy {
    pub switch: Decision,
    pub reason: Option<&'static str>,
}

impl WorkspacePolicy {
    fn new(busy: bool, dirty: bool, transaction: Decision) -> Self {
        let reason = if busy {
            Some("Wait for the current operation to finish.")
        } else if transaction == Decision::Block {
            Some("Commit or roll back before disconnecting.")
        } else if dirty {
            Some("Apply or discard table edits before switching connections.")
        } else {
            None
        };
        Self {
            switch: if reason.is_some() {
                Decision::Block
            } else {
                transaction
            },
            reason,
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Activity {
    file_busy: bool,
    database_busy: bool,
    explorer_busy: bool,
    busy_tabs: usize,
    pub(super) editing: bool,
    dirty_table: bool,
}

impl Activity {
    pub(super) fn busy(self) -> bool {
        self.file_busy || self.database_busy || self.explorer_busy || self.busy_tabs != 0
    }

    pub(super) fn table_dirty(self) -> bool {
        self.dirty_table || self.editing
    }

    pub(super) fn lock_explorer(self) -> bool {
        self.database_busy || self.busy_tabs != 0 || self.editing
    }

    pub(super) fn lock_console(self, own_busy: bool) -> bool {
        // A running console must retain its own cancellation controls.
        self.database_busy || self.explorer_busy || self.busy_tabs > usize::from(own_busy)
    }
}

impl Workspace {
    pub(super) fn activity(&self, cx: &App) -> Activity {
        let mut activity = Activity {
            file_busy: self.file_busy,
            database_busy: self.database_busy,
            explorer_busy: self.explorer.read(cx).busy(),
            ..Default::default()
        };
        for tab in &self.tabs {
            activity.busy_tabs += usize::from(tab.busy(cx));
            if let Tab::Table { view, .. } = tab {
                let table = view.read(cx);
                activity.editing |= table.editing();
                activity.dirty_table |= table.dirty();
            }
        }
        activity
    }

    pub(super) fn policy(&self, cx: &App) -> WorkspacePolicy {
        self.policy_for(self.activity(cx))
    }

    pub(super) fn policy_for(&self, activity: Activity) -> WorkspacePolicy {
        WorkspacePolicy::new(
            activity.busy(),
            activity.table_dirty(),
            self.connection
                .as_ref()
                .map_or(Decision::Allow, |c| c.session.policy().switch),
        )
    }
}

#[test]
fn locks_distinguish_the_running_console_from_its_peers() {
    let mut state = Activity {
        busy_tabs: 1,
        ..Default::default()
    };
    assert!(state.lock_explorer());
    assert!(!state.lock_console(true));
    assert!(state.lock_console(false));
    state.busy_tabs = 2;
    assert!(state.lock_console(true));
    state.busy_tabs = 0;
    state.explorer_busy = true;
    assert!(state.lock_console(false));
    assert!(!state.lock_explorer());
    state.editing = true;
    assert!(state.lock_explorer());
}

#[test]
fn busy_or_dirty_workspaces_cannot_switch_even_with_confirmation() {
    use Decision::*;
    for state in [Allow, Confirm, Block] {
        assert_eq!(WorkspacePolicy::new(false, false, state).switch, state);
        assert_eq!(WorkspacePolicy::new(true, false, state).switch, Block);
        assert_eq!(WorkspacePolicy::new(false, true, state).switch, Block);
    }
}

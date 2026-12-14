use super::{App, Decision, Workspace};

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

impl Workspace {
    pub(super) fn policy(&self, cx: &App) -> WorkspacePolicy {
        WorkspacePolicy::new(
            self.busy(cx),
            self.table_dirty(cx),
            self.connection
                .as_ref()
                .map_or(Decision::Allow, |c| c.session.policy().switch),
        )
    }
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

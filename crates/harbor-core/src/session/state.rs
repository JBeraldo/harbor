#[derive(Clone, Copy)]
pub(super) enum SessionState {
    Ready(TransactionState),
    Lost,
}

#[derive(Clone, Copy, Default, Debug)]
pub struct TransactionState {
    pub active: Option<bool>,
    pub autocommit: Option<bool>,
    /// The server requires rollback (possibly to a savepoint) before more work.
    pub failed: bool,
}

impl TransactionState {
    pub fn label(self) -> &'static str {
        if self.failed {
            return "Transaction failed · Roll back or return to a savepoint";
        }
        match (self.active, self.autocommit) {
            (Some(true), Some(false)) => "Transaction open · Manual",
            (Some(true), _) => "Transaction open",
            (Some(false), Some(true)) => "Autocommit on",
            (Some(false), Some(false)) => "Autocommit off · Idle",
            (None, Some(true)) => "Transaction unknown · Autocommit on",
            (None, Some(false)) => "Transaction unknown · Autocommit off",
            _ => "Transaction unknown",
        }
    }
}

#[test]
fn transaction_policy_distinguishes_unknown_from_idle() {
    use Decision::*;
    for (active, switch, close, begin, restore) in [
        (None, Confirm, Confirm, Block, Confirm),
        (Some(false), Allow, Allow, Allow, Allow),
        (Some(true), Block, Confirm, Block, Block),
    ] {
        let state = TransactionState {
            active,
            autocommit: Some(true),
            failed: false,
        };
        let policy = state.policy(false);
        assert_eq!(policy.switch, switch);
        assert_eq!(policy.close, close);
        assert_eq!(policy.begin, begin);
        assert_eq!(policy.restore, restore);
        assert_eq!(state.policy(true).restore, Block);
        assert_eq!(state.policy(true).begin, Block);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Confirm,
    Block,
}

#[test]
fn failed_transaction_allows_only_rollback() {
    let state = TransactionState {
        active: Some(true),
        autocommit: Some(true),
        failed: true,
    };
    let policy = state.policy(false);
    assert!(!TransactionCommand::Commit.allowed(policy));
    assert!(!TransactionCommand::Begin.allowed(policy));
    assert!(TransactionCommand::Rollback.allowed(policy));
    assert_eq!(policy.switch, Decision::Block);
    assert_eq!(policy.restore, Decision::Block);
    assert_eq!(policy.close, Decision::Confirm);
    assert!(state.label().contains("failed"));
}

#[derive(Clone, Copy, Debug)]
pub enum TransactionCommand {
    Begin,
    Commit,
    Rollback,
}

impl TransactionCommand {
    pub fn allowed(self, policy: TransactionPolicy) -> bool {
        (match self {
            Self::Begin => policy.begin,
            Self::Commit => policy.commit,
            Self::Rollback => policy.rollback,
        }) == Decision::Allow
    }
}

#[derive(Clone, Copy, Debug)]
pub struct TransactionPolicy {
    pub switch: Decision,
    pub close: Decision,
    pub begin: Decision,
    pub restore: Decision,
    pub commit: Decision,
    pub rollback: Decision,
}

impl TransactionState {
    pub fn policy(self, read_only: bool) -> TransactionPolicy {
        use Decision::*;
        let switch = match self.active {
            Some(true) => Block,
            Some(false) => Allow,
            None => Confirm,
        };
        let finish = if self.active == Some(false) {
            Block
        } else {
            Allow
        };
        TransactionPolicy {
            switch,
            close: if switch == Allow { Allow } else { Confirm },
            begin: if !read_only && switch == Allow {
                Allow
            } else {
                Block
            },
            restore: if read_only { Block } else { switch },
            commit: if self.failed { Block } else { finish },
            rollback: finish,
        }
    }
}

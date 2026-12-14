use mysql::{Conn, prelude::Queryable};

#[derive(Clone, Copy)]
pub(super) enum SessionState {
    Ready(TransactionState),
    Lost,
}

// SQL errors such as denied access to Performance Schema leave the connection usable.
pub(super) fn interrupted(error: &mysql::Error) -> bool {
    matches!(
        error,
        mysql::Error::IoError(_)
            | mysql::Error::CodecError(_)
            | mysql::Error::TlsError(_)
            | mysql::Error::DriverError(
                mysql::DriverError::PacketOutOfSync | mysql::DriverError::UnexpectedPacket
            )
    )
}
#[derive(Clone, Copy, Default, Debug)]
pub struct TransactionState {
    pub active: Option<bool>,
    pub autocommit: Option<bool>,
}

impl TransactionState {
    pub fn label(self) -> &'static str {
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
    pub(super) fn read(conn: &mut Conn) -> mysql::Result<Self> {
        let Some((auto, maria)) = conn.query_first::<(bool, bool), _>(
            "SELECT @@session.autocommit, VERSION() LIKE '%MariaDB%'",
        )?
        else {
            return Ok(Self::default());
        };
        let sql = if maria {
            "SELECT @@in_transaction"
        } else {
            // Do not report idle if transaction instrumentation is unavailable.
            "SELECT EXISTS(SELECT 1 FROM performance_schema.events_transactions_current e
             WHERE e.THREAD_ID=t.THREAD_ID AND e.STATE='ACTIVE' AND e.AUTOCOMMIT='NO')
             FROM performance_schema.threads t WHERE t.PROCESSLIST_ID=CONNECTION_ID()
             AND t.INSTRUMENTED='YES'
             AND EXISTS (SELECT 1 FROM performance_schema.setup_instruments WHERE NAME='transaction' AND ENABLED='YES')
             AND (SELECT COUNT(*) FROM performance_schema.setup_consumers WHERE NAME IN ('global_instrumentation','thread_instrumentation','events_transactions_current') AND ENABLED='YES')=3"
        };
        let active = match conn.query_first(sql) {
            Err(e) if interrupted(&e) => return Err(e),
            other => other.ok().flatten(),
        };
        Ok(Self {
            autocommit: Some(auto),
            active,
        })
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

#[derive(Clone, Copy, Debug)]
pub enum TransactionCommand {
    Begin,
    Commit,
    Rollback,
}

impl TransactionCommand {
    pub fn sql(self) -> &'static str {
        match self {
            Self::Begin => "START TRANSACTION",
            Self::Commit => "COMMIT",
            Self::Rollback => "ROLLBACK",
        }
    }

    pub fn allowed(self, policy: TransactionPolicy) -> bool {
        (match self {
            Self::Begin => policy.begin,
            Self::Commit | Self::Rollback => policy.finish,
        }) == Decision::Allow
    }
}

#[derive(Clone, Copy, Debug)]
pub struct TransactionPolicy {
    pub switch: Decision,
    pub close: Decision,
    pub begin: Decision,
    pub restore: Decision,
    pub finish: Decision,
}

impl TransactionState {
    pub fn policy(self, read_only: bool) -> TransactionPolicy {
        use Decision::*;
        let switch = match self.active {
            Some(true) => Block,
            Some(false) => Allow,
            None => Confirm,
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
            finish: if self.active == Some(false) {
                Block
            } else {
                Allow
            },
        }
    }
}

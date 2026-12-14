use crate::{error::DatabaseError, query::control};
use mysql::Opts;
use std::sync::Arc;

pub(crate) use control::Job;

#[derive(Default)]
pub struct Tasks {
    slot: Arc<control::Queries>,
}

impl Tasks {
    pub(crate) fn begin(&self, id: String, options: Opts) -> Result<Job, DatabaseError> {
        self.slot.begin_transfer(id, options).map_err(|e| match e {
            DatabaseError::Busy => {
                DatabaseError::Operation("Another CSV transfer is running".into())
            }
            other => other,
        })
    }

    pub fn cancel(&self, id: &str) {
        // Only signals the worker. No database I/O on the calling thread.
        let _ = self.slot.cancel(id);
    }
}

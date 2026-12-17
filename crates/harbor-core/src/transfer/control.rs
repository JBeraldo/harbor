use crate::{error::DatabaseError, query::control};
use std::sync::Arc;

pub(crate) use control::Job;

#[derive(Default)]
pub struct Tasks {
    slot: Arc<control::Queries>,
}

impl Tasks {
    pub(crate) fn begin(&self, id: String) -> Result<Job, DatabaseError> {
        self.slot.begin(id, None).map_err(|e| match e {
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

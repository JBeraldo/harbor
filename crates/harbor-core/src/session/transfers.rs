use super::*;

impl DatabaseSession {
    pub fn begin_transfer(
        self: &Arc<Self>,
        tasks: &Arc<Tasks>,
        id: String,
    ) -> Result<Transfer, DatabaseError> {
        self.ensure_connected()?;
        let job = tasks.begin(id, self.options.clone())?;
        Ok(Transfer {
            session: self.clone(),
            job,
        })
    }
}

pub struct Transfer {
    session: Arc<DatabaseSession>,
    job: transfer::Job,
}

impl Transfer {
    pub fn import(
        self,
        request: &ImportRequest,
        update: impl FnMut(Progress),
    ) -> Result<Outcome, DatabaseError> {
        self.session.require_write()?;
        let mut conn =
            Conn::new(self.session.options.clone()).map_err(DatabaseError::Connection)?;
        self.job.attach(conn.connection_id())?;
        let outcome = transfer::import_csv(&mut conn, request, self.job.cancellation(), update);
        drop(self.job);
        outcome
    }

    pub fn export(
        self,
        request: &ExportRequest,
        update: impl FnMut(Progress),
    ) -> Result<Outcome, DatabaseError> {
        let mut live = self.session.lock()?;
        self.job.attach(live.conn.connection_id())?;
        let outcome =
            transfer::export_table(&mut live.conn, request, self.job.cancellation(), update);
        self.session.observe_error(outcome.as_ref().err());
        // Join the cancellation worker before issuing any follow-up SQL.
        drop(self.job);
        if self.session.transaction().autocommit == Some(false) {
            self.session.refresh_state(&mut live.conn);
        }

        outcome
    }
}

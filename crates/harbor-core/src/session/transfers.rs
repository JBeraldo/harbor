use super::*;

impl DatabaseSession {
    pub fn begin_transfer(
        self: &Arc<Self>,
        tasks: &Arc<Tasks>,
        id: String,
    ) -> Result<Transfer, DatabaseError> {
        self.ensure_connected()?;
        let job = tasks.begin(id)?;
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
        mut update: impl FnMut(Progress),
    ) -> Result<Outcome, DatabaseError> {
        self.session.require_write()?;
        let mut conn = self.session.driver.open_import()?;
        self.job.attach(conn.interrupt())?;
        let outcome = conn.import(request, self.job.cancellation(), &mut update);
        drop(self.job);
        outcome
    }

    pub fn export(
        self,
        request: &ExportRequest,
        mut update: impl FnMut(Progress),
    ) -> Result<Outcome, DatabaseError> {
        let mut live = self.session.lock()?;
        self.job.attach(live.interrupt())?;
        let outcome = live.export(request, self.job.cancellation(), &mut update);
        self.session.observe_error(outcome.as_ref().err());
        // Join the cancellation worker before issuing any follow-up SQL.
        drop(self.job);
        if self.session.transaction().autocommit == Some(false) {
            self.session.refresh_state(live.as_mut());
        }

        outcome
    }
}

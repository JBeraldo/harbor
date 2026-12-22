use super::*;

impl Query {
    pub fn with_preview_budget(mut self, budget: database::PreviewBudget) -> Self {
        self.budget = budget;
        self
    }

    pub fn run_to_file(
        self,
        sql: &str,
        path: &std::path::Path,
        safe: bool,
    ) -> Result<u64, DatabaseError> {
        if !self.session.driver.streamable_query(sql)? {
            return Err("Choose one SELECT query for streaming export.".into());
        }
        let mut file = tempfile::NamedTempFile::new_in(path.parent().ok_or("Choose a file")?)?;
        let mut live = self.session.lock()?;
        self.job.attach(live.interrupt())?;
        let result = live.stream(sql, path, file.as_file_mut(), safe, self.job.cancellation());
        let finished = self.job.finish();
        self.session.observe_error(result.as_ref().err());
        self.session.refresh_state(live.as_mut());
        drop(live);
        finished?;
        let count = result?;
        file.as_file().sync_all()?;
        file.persist(path).map_err(|e| e.error)?;
        Ok(count)
    }

    pub fn transaction(self, command: TransactionCommand) -> Result<(), DatabaseError> {
        let sql = self.session.transaction_sql(command);
        let response = self.execute_inner(sql, Some(command))?;
        if let Some(error) = response.batch.error {
            return Err(error);
        }
        response.database.map(|_| ())
    }

    pub fn execute(self, sql: &str) -> Result<QueryResponse, DatabaseError> {
        self.execute_inner(sql, None)
    }

    fn execute_inner(
        self,
        sql: &str,
        command: Option<TransactionCommand>,
    ) -> Result<QueryResponse, DatabaseError> {
        if self.session.read_only() && !self.session.driver.read_only_query(sql) {
            return Err(
                "Read-only connection. Run a single read query without side effects.".into(),
            );
        }
        let mut live = self.session.lock()?;
        if self.session.transaction().failed
            && (matches!(command, Some(TransactionCommand::Commit))
                || self.session.driver.starts_with_commit(sql))
        {
            return Err(DatabaseError::Transaction(
                "Cannot commit a failed transaction. Roll back or return to a savepoint first.",
            ));
        }
        if command.is_some_and(|cmd| !cmd.allowed(self.session.policy())) {
            return Err(DatabaseError::Transaction(
                "Transaction command unavailable in the current session state.",
            ));
        }
        self.job.attach(live.interrupt())?;
        let start = std::time::Instant::now();
        let mut batch = live.execute(sql, self.budget.bytes());
        self.session.observe_error(batch.error.as_ref());
        if let Err(error) = self.job.finish() {
            batch.error = Some(error);
        }
        crate::diagnostics::query(start, &batch);
        if batch.error.is_some() || !self.session.driver.preserves_schema(sql) {
            live.invalidate_metadata();
            self.session.catalog.invalidate();
        }
        // Earlier statements may have selected a different database even on error.
        let database = if self.session.disconnected() {
            Err(DatabaseError::Disconnected)
        } else {
            live.current_database()
        };
        self.session.observe_error(database.as_ref().err());
        self.session.refresh_state(live.as_mut());
        Ok(QueryResponse { batch, database })
    }
}

impl DatabaseSession {
    pub fn begin_query(self: &Arc<Self>, id: String) -> Result<Query, DatabaseError> {
        self.ensure_connected()?;
        let job = self.queries.begin(id, Some(self.driver.query_timeout()))?;
        Ok(Query {
            session: self.clone(),
            job,
            budget: database::PreviewBudget::default(),
        })
    }

    pub fn cancel_query(&self, id: &str) -> Result<(), DatabaseError> {
        Ok(self.queries.cancel(id)?)
    }
}

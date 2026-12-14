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
        if !crate::sql::read_only_query(sql)
            || !crate::sql::tokens(sql, true)?
                .first()
                .is_some_and(|w| w.eq_ignore_ascii_case("SELECT") || w.eq_ignore_ascii_case("WITH"))
        {
            return Err("Choose one SELECT query for streaming export.".into());
        }
        let mut file = tempfile::NamedTempFile::new_in(path.parent().ok_or("Choose a file")?)?;
        let mut live = self.session.lock()?;
        self.job.attach(live.conn.connection_id())?;
        let result = live
            .conn
            .exec_iter(sql, ())
            .map_err(DatabaseError::from)
            .and_then(|query| {
                transfer::stream::write_rows(
                    query,
                    path,
                    "query_result",
                    file.as_file_mut(),
                    safe,
                    |_| {
                        if self
                            .job
                            .cancellation()
                            .load(std::sync::atomic::Ordering::Relaxed)
                        {
                            Err("Query export interrupted".into())
                        } else {
                            Ok(())
                        }
                    },
                )
                .map_err(DatabaseError::from)
            });
        let finished = self.job.finish();
        self.session.observe_error(result.as_ref().err());
        self.session.refresh_state(&mut live.conn);
        drop(live);
        finished?;
        let count = result?;
        file.as_file().sync_all()?;
        file.persist(path).map_err(|e| e.error)?;
        Ok(count)
    }

    pub fn transaction(self, command: TransactionCommand) -> Result<(), DatabaseError> {
        let response = self.execute_inner(command.sql(), Some(command))?;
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
        if self.session.read_only() && !crate::sql::read_only_query(sql) {
            return Err(
                "Read-only connection. Run a single read query without side effects.".into(),
            );
        }
        let mut live = self.session.lock()?;
        if command.is_some_and(|cmd| !cmd.allowed(self.session.policy())) {
            return Err(DatabaseError::Transaction(
                "Transaction command unavailable in the current session state.",
            ));
        }
        self.job.attach(live.conn.connection_id())?;
        let start = std::time::Instant::now();
        let mut batch = database::run_with_budget(&mut live.conn, sql, self.budget.bytes());
        self.session.observe_error(batch.error.as_ref());
        if let Err(error) = self.job.finish() {
            batch.error = Some(error);
        }
        crate::diagnostics::query(start, &batch);
        if batch.error.is_some() || !crate::sql::preserves_schema(sql) {
            live.table_metadata.clear();
            self.session.catalog.invalidate();
        }
        // Earlier statements may have selected a different database even on error.
        let database = if self.session.disconnected() {
            Err(DatabaseError::Disconnected)
        } else {
            live.conn
                .query_first::<Option<String>, _>("SELECT DATABASE()")
                .map_err(DatabaseError::from)
                .and_then(|db| {
                    db.ok_or_else(|| "The server did not return the current database".into())
                })
        };
        self.session.observe_error(database.as_ref().err());
        self.session.refresh_state(&mut live.conn);
        Ok(QueryResponse { batch, database })
    }
}

impl DatabaseSession {
    pub fn begin_query(self: &Arc<Self>, id: String) -> Result<Query, DatabaseError> {
        self.ensure_connected()?;
        let job = self.queries.begin(id, self.options.clone())?;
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

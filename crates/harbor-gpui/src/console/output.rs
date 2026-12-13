use super::*;
use harbor_core::query::control::Job;

struct Response {
    batch: QueryBatch,
    database: Result<Option<String>, String>,
}

fn execute(
    session: &harbor_core::workspace_state::DatabaseSession,
    job: Job,
    sql: &str,
) -> Result<Response, String> {
    let mut connection = session.lock_connection()?;
    let batch = connection.execute(job, sql)?;
    // Statements preceding a batch error may already have changed the active schema.
    let database = connection
        .conn
        .query_first::<Option<String>, _>("SELECT DATABASE()")
        .map_err(|e| e.to_string())
        .and_then(|db| db.ok_or_else(|| "The server did not return the current database".into()));
    Ok(Response { batch, database })
}

fn message(batch: &QueryBatch) -> String {
    let mut parts: Vec<String> = batch.error.iter().cloned().collect();
    for (i, result) in batch.results.iter().enumerate() {
        parts.push(if result.columns.is_empty() {
            format!(
                "Statement {}: {} row(s) affected",
                i + 1,
                result.affected_rows
            )
        } else {
            format!(
                "Result {}: {} row(s){}",
                i + 1,
                result.rows.len(),
                if result.truncated {
                    " (first 500 shown)"
                } else {
                    ""
                }
            )
        });
    }
    if batch.omitted_results > 0 {
        parts.push(format!(
            "{} additional result(s) omitted",
            batch.omitted_results
        ));
    }
    if parts.is_empty() {
        return "Query completed".into();
    }
    parts.join(" · ")
}

impl Console {
    pub(super) fn run(&mut self, sql: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(connection) = self.connection.clone() else {
            return;
        };
        let id = Uuid::new_v4().to_string();
        let job = match connection
            .queries
            .begin(id.clone(), connection.session.options.clone())
        {
            Ok(job) => job,
            Err(e) => return self.warn(e, cx),
        };
        let mut context = connection.info.profile_name.clone();
        if let Some(db) = connection.database {
            context.push_str(&format!(" / Start: {db}"));
        }
        self.execution = Some(Execution {
            sql: sql.clone(),
            context,
            started: chrono::Local::now().format("%H:%M:%S").to_string(),
            message: "Running query…".into(),
            ..Default::default()
        });
        self.panel = None;
        self.running = Some(id);
        self.show_output = true;
        self.show_grid = self.results.is_some();
        if let Some(previous) = &mut self.results {
            previous.previous = true;
        }
        cx.emit(Event::Message("Running query…".into()));
        cx.emit(Event::Changed);
        cx.notify();
        let task = cx.background_spawn(async move {
            let history = Self::history_store().record(sql.clone());
            let start = Instant::now();
            let response = execute(&connection.session, job, &sql);
            (history, response, start.elapsed().as_millis())
        });
        cx.spawn_in(window, async move |this, cx| {
            let (history, response, duration) = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.running = None;
                this.cancelling = false;
                match history {
                    Ok(history) => this.history = history,
                    Err(e) => this.warning = Some(format!("Could not record history: {e}")),
                }
                this.finished(response, duration, window, cx);
                cx.emit(Event::Changed);
                cx.notify();
            });
        })
        .detach();
    }

    fn finished(
        &mut self,
        response: Result<Response, String>,
        duration: u128,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(execution) = &mut self.execution else {
            return;
        };
        execution.duration = Some(duration);
        self.show_grid = false;
        match response {
            Err(error) => {
                execution.message = error;
                execution.failed = true;
            }
            Ok(Response {
                mut batch,
                database,
            }) => {
                match database {
                    Ok(db) => {
                        if self.connection.as_ref().is_some_and(|c| c.database != db) {
                            cx.emit(Event::Database(db));
                        }
                    }
                    Err(error) => {
                        self.database_known = false;
                        cx.emit(Event::DatabaseUnknown);
                        let warning = format!("Could not determine the current database: {error}");
                        batch.error = Some(match batch.error {
                            Some(e) => format!("{e} · {warning}"),
                            None => warning,
                        });
                    }
                }
                execution.message = message(&batch);
                execution.failed = batch.error.is_some();
                if !batch.results.is_empty() {
                    self.results = None;
                    self.inspector = None;
                    if let Some(index) = batch.results.iter().position(|r| !r.columns.is_empty()) {
                        let sets: Vec<_> = batch.results.into_iter().map(Arc::new).collect();
                        let grid = cx.new(|cx| Grid::new(sets[index].clone(), false, window, cx));
                        cx.subscribe_in(&grid, window, |this, _, event: &GridEvent, window, cx| {
                            match *event {
                                GridEvent::Selection(ref rows) if rows.is_empty() => {
                                    this.inspector = None;
                                    cx.notify();
                                }
                                GridEvent::Inspect(row, col) => {
                                    this.inspect(row, col, true, window, cx)
                                }
                                GridEvent::Select(row, col) => {
                                    this.inspect(row, col, false, window, cx)
                                }
                                _ => {}
                            }
                        })
                        .detach();
                        self.results = Some(Results {
                            context: execution.context.clone(),
                            sets,
                            files: batch.exports.into_iter().map(|f| f.map(Arc::new)).collect(),
                            index,
                            grid,
                            previous: false,
                        });
                        self.show_grid = !execution.failed;
                    }
                }
            }
        }
        cx.emit(Event::Message(if execution.failed {
            execution.message.clone()
        } else {
            "Query completed".into()
        }));
    }

    pub(super) fn cancel(&mut self, cx: &mut Context<Self>) {
        if let (Some(connection), Some(id)) = (&self.connection, &self.running) {
            match connection.queries.cancel(id) {
                Ok(()) => self.cancelling = true,
                Err(e) => self.warn(format!("Could not cancel query: {e}"), cx),
            }
            cx.notify();
        }
    }

    pub(super) fn choose_result(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(result) = &mut self.results else {
            return;
        };
        if index != result.index {
            self.inspector = None;
            result.index = index;
            result.grid.update(cx, |grid, cx| {
                grid.set_data(result.sets[index].clone(), window, cx)
            });
        }
        self.show_grid = true;
        cx.notify();
    }

    fn inspect(
        &mut self,
        row: usize,
        col: usize,
        explicit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.inspector = None;
        cx.notify();
        let Some(result) = &self.results else { return };
        let data = &result.sets[result.index];
        if data.binary_columns.get(col).copied().unwrap_or(false) {
            return;
        }
        let Some(source) = data.rows.get(row).and_then(|r| r.get(col)) else {
            return;
        };
        let value = (!data.null_cells[row][col]).then(|| source.clone());
        let truncated = data.truncated_cells[row][col];
        let json = data.json_columns.get(col).copied().unwrap_or(false);
        if !explicit
            && !json
            && (truncated || !value.as_deref().is_some_and(inspector::json_container))
        {
            return;
        }
        let view = cx.new(|cx| {
            Inspector::new(
                data.columns[col].clone(),
                value,
                json,
                truncated,
                window,
                cx,
            )
        });
        cx.subscribe(&view, |this, _, _: &CloseInspector, cx| {
            this.inspector = None;
            cx.notify();
        })
        .detach();
        self.inspector = Some(view);
    }

    pub(super) fn export(&mut self, cx: &mut Context<Self>) {
        if self.exporting {
            return;
        }
        let Some(source) = self
            .results
            .as_ref()
            .and_then(|r| r.files.get(r.index))
            .and_then(Clone::clone)
        else {
            return self.warn("The full result is unavailable for export. It may exceed the 64 MiB temporary storage limit.",cx);
        };
        self.exporting = true;
        cx.emit(Event::Changed);
        cx.notify();
        let safe = self.spreadsheet_safe;
        let dialog = rfd::AsyncFileDialog::new()
            .add_filter("CSV", &["csv"])
            .set_file_name("query-result.csv")
            .save_file();
        cx.spawn(async move |this, cx| {
            let result = if let Some(file) = dialog.await {
                Some(
                    cx.background_spawn(async move {
                        export_query_result(source.path(), file.path(), safe)
                    })
                    .await,
                )
            } else {
                None
            };
            let _ = this.update(cx, |this, cx| {
                this.exporting = false;
                match result {
                    Some(Ok(())) => cx.emit(Event::Message("Query result exported".into())),
                    Some(Err(e)) => this.warn(format!("Export failed: {e}"), cx),
                    None => {}
                }
                cx.emit(Event::Changed);
                cx.notify();
            });
        })
        .detach();
    }
}

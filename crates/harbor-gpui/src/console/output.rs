use super::*;
use harbor_core::{error::DatabaseError, session::QueryResponse};

fn message(batch: &QueryBatch, warning: Option<String>) -> String {
    let mut parts: Vec<String> = batch.error.iter().map(ToString::to_string).collect();
    parts.extend(warning);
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
                    " (preview limited)"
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
        let job = match connection.session.begin_query(id.clone()) {
            Ok(job) => job.with_preview_budget(crate::appearance::settings(cx).preview_budget),
            Err(e) => return self.warn(e.to_string(), cx),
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
        self.running = Some(id.clone());
        self.show_output = true;
        self.show_grid = self.results.is_some();
        if let Some(previous) = &mut self.results {
            previous.previous = true;
        }
        cx.emit(Event::Message("Running query…".into()));
        cx.emit(Event::ActivityChanged);
        cx.notify();
        let store = self.history_store.clone();
        crate::background::run(
            window,
            cx,
            move || {
                let history = store.record(sql.clone());
                let start = Instant::now();
                let response = job.execute(&sql);
                (history, response, start.elapsed().as_millis())
            },
            move |this, (history, response, duration), window, cx| {
                if this.running.as_ref() != Some(&id) {
                    return;
                }
                this.running = None;
                this.cancelling = false;
                match history {
                    Ok(history) => this.history = history,
                    Err(e) => this.warning = Some(format!("Could not record history: {e}")),
                }
                this.finished(response, duration, window, cx);
                cx.emit(Event::ActivityChanged);
                cx.notify();
            },
        );
    }

    fn finished(
        &mut self,
        response: Result<QueryResponse, DatabaseError>,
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
                execution.message = error.to_string();
                execution.failed = true;
            }
            Ok(QueryResponse { batch, database }) => {
                let warning = match database {
                    Ok(db) => {
                        if self.connection.as_ref().is_some_and(|c| c.database != db) {
                            cx.emit(Event::Database(db));
                        }
                        None
                    }
                    Err(error) => {
                        self.database_known = false;
                        cx.emit(Event::DatabaseUnknown);
                        Some(format!("Could not determine the current database: {error}"))
                    }
                };
                execution.failed = batch.error.is_some() || warning.is_some();
                execution.message = message(&batch, warning);
                if !batch.results.is_empty() {
                    self.results = None;
                    self.inspector = None;
                    if let Some(index) = batch.results.iter().position(|r| !r.columns.is_empty()) {
                        let sets: Vec<_> = batch.results.into_iter().map(Arc::new).collect();
                        let Some(engine) = self.connection.as_ref().map(|c| c.info.engine) else {
                            return;
                        };
                        let grid =
                            cx.new(|cx| Grid::new(sets[index].clone(), engine, false, window, cx));
                        cx.subscribe_in(&grid, window, |this, _, event: &GridEvent, window, cx| {
                            match *event {
                                GridEvent::CopyError(ref message) => this.warn(message.clone(), cx),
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
            match connection.session.cancel_query(id) {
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

    pub(super) fn stream(&mut self, ext: &'static str, cx: &mut Context<Self>) {
        if self.busy() || self.locked || !self.database_known {
            return;
        }
        let Some(conn) = self.connection.clone() else {
            return;
        };
        let sql = self.selected_sql(cx);
        if !conn.info.engine.capabilities().query_export || !conn.session.streamable_query(&sql) {
            return self.warn("Choose one read-only SELECT or WITH query.", cx);
        }
        let safe = self.spreadsheet_safe;
        self.exporting = true;
        cx.emit(Event::ActivityChanged);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let file = rfd::AsyncFileDialog::new()
                .add_filter(ext.to_uppercase(), &[ext])
                .set_file_name(format!("query-result.{ext}"))
                .save_file()
                .await;
            let id = Uuid::new_v4().to_string();
            let job = this.update(cx, |this, cx| {
                this.exporting = false;
                cx.emit(Event::ActivityChanged);
                cx.notify();
                let file = file?;
                if !file
                    .path()
                    .extension()
                    .is_some_and(|v| v.eq_ignore_ascii_case(ext))
                {
                    this.warn(format!("Select a .{ext} file."), cx);
                    return None;
                }
                match conn.session.begin_query(id.clone()) {
                    Ok(job) => {
                        this.running = Some(id.clone());
                        cx.emit(Event::Message("Streaming query to file…".into()));
                        Some((job, file))
                    }
                    Err(e) => {
                        this.warn(e.to_string(), cx);
                        None
                    }
                }
            });
            let Ok(Some((job, file))) = job else { return };
            let result = cx
                .background_spawn(async move { job.run_to_file(&sql, file.path(), safe) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.running.as_ref() != Some(&id) {
                    return;
                }
                this.running = None;
                this.cancelling = false;
                match result {
                    Ok(n) => cx.emit(Event::Message(format!("Exported {n} rows"))),
                    Err(e) => this.warn(e.to_string(), cx),
                }
                cx.emit(Event::ActivityChanged);
                cx.notify();
            });
        })
        .detach();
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
        cx.emit(Event::ActivityChanged);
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
                cx.emit(Event::ActivityChanged);
                cx.notify();
            });
        })
        .detach();
    }
}

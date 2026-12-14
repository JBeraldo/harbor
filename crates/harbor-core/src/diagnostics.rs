//! Opt-in, fixed-schema events. Never serialize SQL, server messages, paths or credentials.
use serde::Serialize;
use std::{io::Write, sync::OnceLock, time::Instant};

#[derive(Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum Event {
    Query {
        elapsed_ms: u128,
        results: usize,
        rows: usize,
        limited: bool,
        failed: bool,
    },
    CancelRequest {
        delivered: bool,
    },
    Connection {
        elapsed_ms: u128,
        connected: bool,
    },
    LockWait {
        elapsed_ms: u128,
    },
}

fn emit(event: Event) {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    if *ENABLED.get_or_init(|| std::env::var("HARBOR_DIAGNOSTICS").as_deref() == Ok("1"))
        && let Ok(line) = serde_json::to_string(&event)
    {
        let _ = writeln!(std::io::stderr().lock(), "{line}");
    }
}

pub(crate) fn cancellation(delivered: bool) {
    emit(Event::CancelRequest { delivered });
}

pub(crate) fn query(start: Instant, batch: &crate::database::QueryBatch) {
    emit(Event::Query {
        elapsed_ms: start.elapsed().as_millis(),
        results: batch.results.len(),
        rows: batch.results.iter().map(|r| r.rows.len()).sum(),
        limited: batch.omitted_results != 0 || batch.results.iter().any(|r| r.truncated),
        failed: batch.error.is_some(),
    });
}

pub(crate) fn connection(start: Instant, connected: bool) {
    emit(Event::Connection {
        elapsed_ms: start.elapsed().as_millis(),
        connected,
    });
}

pub(crate) fn lock_wait(start: Instant) {
    let elapsed_ms = start.elapsed().as_millis();
    if elapsed_ms >= 10 {
        emit(Event::LockWait { elapsed_ms });
    }
}

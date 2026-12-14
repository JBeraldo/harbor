//! End-to-end request latency, including time spent waiting for other callers.
use mysql::{Conn, Opts, prelude::Queryable};
use std::{
    sync::{
        Barrier, Mutex,
        mpsc::{SyncSender, sync_channel},
    },
    thread,
    time::{Duration, Instant},
};

const CALLERS: usize = 4;
const REQUESTS: usize = 250;
const ROUNDS: usize = 5;

fn read(conn: &mut Conn) -> u8 {
    conn.query_first("SELECT 1").unwrap().unwrap()
}

fn measure<F: Fn() -> u8 + Send>(make_caller: impl Fn() -> F) -> Vec<Duration> {
    // Warm the connection before spawning the barrier participants so a
    // failed warmup cannot strand the other threads.
    let warmup = make_caller();
    for _ in 0..CALLERS {
        assert_eq!(warmup(), 1);
    }
    let start = Barrier::new(CALLERS);
    thread::scope(|scope| {
        let handles: Vec<_> = (0..CALLERS)
            .map(|_| {
                let call = make_caller();
                let ready = &start;
                scope.spawn(move || {
                    let mut samples = Vec::with_capacity(REQUESTS);
                    ready.wait();
                    for _ in 0..REQUESTS {
                        let before = Instant::now();
                        assert_eq!(call(), 1);
                        samples.push(before.elapsed());
                    }
                    samples
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap())
            .collect()
    })
}

fn direct(options: &Opts) -> Vec<Duration> {
    let conn = Mutex::new(Conn::new(options.clone()).unwrap());
    measure(|| || read(&mut conn.lock().unwrap()))
}

fn queued(options: &Opts) -> Vec<Duration> {
    let (tx, rx) = sync_channel::<SyncSender<u8>>(CALLERS);
    let mut conn = Conn::new(options.clone()).unwrap();
    let worker = thread::spawn(move || {
        while let Ok(reply) = rx.recv() {
            reply.send(read(&mut conn)).unwrap();
        }
    });
    let result = measure(|| {
        let tx = tx.clone();
        let (reply, response) = sync_channel(1);
        move || {
            tx.send(reply.clone()).unwrap();
            response.recv().unwrap()
        }
    });
    drop(tx);
    worker.join().unwrap();
    result
}

fn main() {
    let Ok(url) = std::env::var("MYSQL_TEST_URL") else {
        eprintln!("Set MYSQL_TEST_URL to a disposable database to benchmark contention.");
        return;
    };
    let opts = Opts::from_url(&url).unwrap();
    let (mut mutex, mut worker) = (Vec::new(), Vec::new());
    for round in 0..ROUNDS {
        if round % 2 == 0 {
            mutex.extend(direct(&opts));
            worker.extend(queued(&opts));
        } else {
            worker.extend(queued(&opts));
            mutex.extend(direct(&opts));
        }
    }
    for (name, mut values) in [("mutex", mutex), ("worker", worker)] {
        values.sort_unstable();
        let us = |p: usize| values[(p * values.len()).div_ceil(100) - 1].as_secs_f64() * 1e6;
        println!(
            "{name} latency: {} requests, p50 {:.1} us, p95 {:.1} us, p99 {:.1} us, max {:.1} us",
            values.len(),
            us(50),
            us(95),
            us(99),
            us(100)
        );
    }
}

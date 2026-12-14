//! Run with a disposable MYSQL_TEST_URL to include real round trips.
use criterion::{Criterion, criterion_group, criterion_main};
use harbor_core::sql;
use mysql::{Conn, Opts, prelude::Queryable};
use std::{
    hint::black_box,
    sync::{Mutex, mpsc::sync_channel},
    time::Duration,
};

fn benchmarks(c: &mut Criterion) {
    let sql = "SELECT id, name FROM customers WHERE name = 'a; b' ORDER BY id LIMIT 500";
    c.bench_function("sql/read_only", |b| {
        b.iter(|| sql::read_only_query(black_box(sql)))
    });
    let Ok(url) = std::env::var("MYSQL_TEST_URL") else {
        return;
    };
    let opts = Opts::from_url(&url).unwrap();
    let direct = Mutex::new(Conn::new(opts.clone()).unwrap());
    let mut conn = Conn::new(opts).unwrap();
    // Compare the synchronization strategies with identical persistent connections.
    // No reconnection, result rendering or transaction status probes in either arm.
    let (send, receive) = sync_channel::<()>(1);
    let (reply, result) = sync_channel(1);
    let worker = std::thread::spawn(move || {
        while receive.recv().is_ok() {
            reply
                .send(conn.query_first::<u8, _>("SELECT 1").unwrap())
                .unwrap();
        }
    });
    let mut group = c.benchmark_group("round_trip");
    group
        .sample_size(30)
        .warm_up_time(Duration::from_secs(1))
        .measurement_time(Duration::from_secs(2));
    group.bench_function("mutex", |b| {
        b.iter(|| {
            direct
                .lock()
                .unwrap()
                .query_first::<u8, _>("SELECT 1")
                .unwrap()
        })
    });
    group.bench_function("worker", |b| {
        b.iter(|| {
            send.send(()).unwrap();
            result.recv().unwrap()
        })
    });
    group.finish();
    drop(send);
    worker.join().unwrap();
}
criterion_group!(benches, benchmarks);
criterion_main!(benches);

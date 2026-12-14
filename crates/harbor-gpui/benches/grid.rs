#[path = "../src/grid/data.rs"]
mod data;

use criterion::{Criterion, criterion_group, criterion_main};
use std::{hint::black_box, time::Duration};

fn grid(c: &mut Criterion) {
    let mut group = c.benchmark_group("grid");
    group
        .sample_size(30)
        .measurement_time(Duration::from_secs(2))
        .warm_up_time(Duration::from_secs(1));
    for width in [12, 80] {
        let headers: Vec<_> = (0..width).map(|i| format!("Column {i}")).collect();
        let columns: Vec<_> = (0..width).rev().collect();
        let rows: Vec<_> = (0..500).collect();
        let cells: Vec<Vec<_>> = rows
            .iter()
            .map(|r| {
                (0..width)
                    .map(|i| match i {
                        0 => format!("Acme, Inc. \"{r}\""),
                        1 => format!("São Paulo\tsite {r}"),
                        _ => format!("Account {r} field {i}"),
                    })
                    .collect()
            })
            .collect();
        let display = |r: usize, c: usize| cells[r][c].as_str();
        group.bench_function(format!("filter_miss_500x{width}"), |b| {
            b.iter(|| data::matching_rows(500, width, black_box("missing field"), display))
        });
        group.bench_function(format!("copy_500x{width}"), |b| {
            b.iter(|| data::tsv(&headers, &columns, &rows, display))
        });
    }
    group.finish();
}
criterion_group!(benches, grid);
criterion_main!(benches);

//! Benchmarks for transaction operations.

use criterion::{black_box, criterion_group, criterion_main, Criterion};
use ecsdb_txn::{TransactionManager, IsolationLevel};

fn bench_begin_commit(c: &mut Criterion) {
    let manager = TransactionManager::new();

    c.bench_function("transaction_begin_commit", |b| {
        b.iter(|| {
            let txn_id = manager.begin().unwrap();
            manager.commit(txn_id).unwrap();
            black_box(txn_id)
        });
    });
}

fn bench_snapshot_creation(c: &mut Criterion) {
    let manager = TransactionManager::new();
    let txn_id = manager.begin().unwrap();

    c.bench_function("snapshot_creation", |b| {
        b.iter(|| {
            let snapshot = manager.get_snapshot(txn_id).unwrap();
            black_box(snapshot)
        });
    });

    manager.abort(txn_id).unwrap();
}

fn bench_concurrent_begin(c: &mut Criterion) {
    let manager = TransactionManager::new();

    c.bench_function("concurrent_begin_100", |b| {
        b.iter(|| {
            let txn_ids: Vec<_> = (0..100)
                .map(|_| manager.begin().unwrap())
                .collect();
            for txn_id in &txn_ids {
                manager.abort(*txn_id).unwrap();
            }
            black_box(txn_ids.len())
        });
    });
}

fn bench_isolation_levels(c: &mut Criterion) {
    let mut group = c.benchmark_group("isolation_levels");

    for isolation in [
        IsolationLevel::ReadCommitted,
        IsolationLevel::RepeatableRead,
        IsolationLevel::Serializable,
    ] {
        let manager = TransactionManager::new();
        group.bench_function(format!("{:?}", isolation), |b| {
            b.iter(|| {
                let txn_id = manager.begin_with_isolation(isolation).unwrap();
                manager.commit(txn_id).unwrap();
                black_box(txn_id)
            });
        });
    }

    group.finish();
}

criterion_group!(
    benches,
    bench_begin_commit,
    bench_snapshot_creation,
    bench_concurrent_begin,
    bench_isolation_levels,
);
criterion_main!(benches);

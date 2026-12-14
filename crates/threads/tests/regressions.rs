//! Property tests of bugs the history fixed, over the pool's public API.
use proptest::prelude::*;
use std::thread;
use threads::pool::{Pool, Work};
use threads::priority::Priority;

/// A job that may fail, but only on a worker thread (on the caller's thread a
/// panic would end the test, and the pool is not meant to catch it there).
struct Job {
    id: usize,
    fails_on_worker: bool,
    ran: bool,
}

impl Work for Job {
    fn run(&mut self) {
        let on_worker = thread::current().name().is_some_and(|n| n.starts_with("omnicoustic-worker"));
        if self.fails_on_worker && on_worker {
            panic!("a job that fails on a worker");
        }
        self.ran = true;
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    /// 3b8c4d2: whichever jobs panic on a worker, every started job comes back to the pool's caller, so its wait ends.
    #[test]
    fn every_job_comes_back_when_some_panic_on_a_worker(
        threads in 2usize..5,
        fails in proptest::collection::vec(any::<bool>(), 1..24),
    ) {
        let pool = Pool::<Job>::new(threads, 32, Priority::Ordinary);
        let mut items: Vec<Job> =
            fails.iter().enumerate().map(|(id, &f)| Job { id, fails_on_worker: f, ran: false }).collect();
        let started = pool.start(&mut items);
        prop_assert_eq!(started, fails.len());
        pool.finish(started, &mut items);
        let mut ids: Vec<usize> = items.iter().map(|j| j.id).collect();
        ids.sort_unstable();
        prop_assert_eq!(ids, (0..fails.len()).collect::<Vec<_>>());
        // A job that did not fail on a worker ran to its end, once.
        for job in &items {
            prop_assert!(job.ran || job.fails_on_worker);
        }
    }

    /// 3b8c4d2: after jobs panicked on workers, the pool still takes and finishes later rounds (the caller works through them).
    #[test]
    fn a_pool_whose_workers_died_still_finishes_rounds(rounds in proptest::collection::vec(1usize..16, 1..6)) {
        let pool = Pool::<Job>::new(3, 16, Priority::Ordinary);
        for (round, &n) in rounds.iter().enumerate() {
            let mut items: Vec<Job> = (0..n).map(|id| Job { id, fails_on_worker: round == 0, ran: false }).collect();
            pool.run(&mut items);
            prop_assert_eq!(items.len(), n);
        }
    }
}

/// 3b8c4d2, the original failing case: one job, panicking on the worker that takes it.
#[test]
fn a_single_job_that_panics_on_a_worker_comes_back() {
    let pool = Pool::<Job>::new(2, 4, Priority::Ordinary);
    let mut items = vec![Job { id: 0, fails_on_worker: true, ran: false }];
    pool.run(&mut items);
    assert_eq!(items.len(), 1);
}

//! A fixed pool of worker threads for an engine's parallel work: a keyed
//! engine's voices, an organ's pipes.
//!
//! Work travels to a worker by value and comes back by value through two
//! lock-free queues, so nothing borrowed crosses threads and nothing is
//! allocated per block. The calling thread works through the queue
//! alongside the workers, then waits (spinning) for the last items.
//!
//! An idle worker spins only where work is about to come, because waking a
//! parked thread takes longer than a small block's whole voice work:
//! within a block it spins for `SPIN` between the parallel steps; once
//! the caller says the block's parallel work is over ([`Pool::rest`]) and
//! when the next block is due, it sleeps until shortly before then and
//! spins from there. Offline, where blocks follow at once, it keeps to the
//! short spin.
use crate::priority::Priority;
use crossbeam_queue::ArrayQueue;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// One item of parallel work.
pub trait Work: Send + 'static {
    fn run(&mut self);
}

/// How long an idle worker keeps looking for work within a block: enough
/// to bridge the short serial steps between two parallel ones (event
/// handling, the key cancellation). Offline, on the stress song, 30 µs
/// spent 23% less CPU than 1 ms at the same block times.
const SPIN: Duration = Duration::from_micros(30);
/// How long before the next block is due a resting worker wakes to spin.
/// A thread that has just slept starts its work slowly (the core winds
/// down), so the spin warms it up as well as covering the host's jitter.
/// Paced like a device, on the stress song: against a 1 ms spin after each
/// block, the slowest 1% of blocks took 0.33 instead of 0.51 of the budget
/// at 512 frames, 0.43 instead of 0.74 at 128, and the same at 64, for 16%
/// less CPU at 256 frames and up, the same at 128 and 10% more at 64;
/// 300 µs saved more CPU at 512 frames but woke too late below 256.
const WAKE_EARLY: Duration = Duration::from_micros(1100);
/// How long past the next block's due time a worker keeps spinning before
/// it takes the host to have stopped.
const WAIT_LATE: Duration = Duration::from_millis(1);
/// Spins between two reads of the clock.
const SPINS_PER_CLOCK_READ: u32 = 64;
/// A parked worker looks again at least this often. Nothing waits on it:
/// a missed wake-up only leaves the work to the caller, which empties the
/// queue itself in [`Pool::finish`].
const PARK: Duration = Duration::from_millis(100);
/// Where the caller is in its block, as the idle workers see it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Schedule {
    /// A block is running: more parallel work may follow at once.
    InBlock,
    /// The block's parallel work is over; workers start spinning for the
    /// next block `wake_at` nanoseconds after the pool's epoch.
    Resting { wake_at: u64 },
}

/// The [`Schedule`] the caller publishes to its workers, in one atomic:
/// `u64::MAX` stands for [`Schedule::InBlock`], any other value is the
/// resting wake time.
struct SharedSchedule(AtomicU64);

impl SharedSchedule {
    const IN_BLOCK: u64 = u64::MAX;

    fn new() -> Self {
        SharedSchedule(AtomicU64::new(Self::IN_BLOCK))
    }

    fn set(&self, schedule: Schedule) {
        let word = match schedule {
            Schedule::InBlock => Self::IN_BLOCK,
            // A wake time at the sentinel is 584 years away: a nanosecond earlier is the same.
            Schedule::Resting { wake_at } => wake_at.min(Self::IN_BLOCK - 1),
        };
        self.0.store(word, Ordering::SeqCst);
    }

    fn get(&self) -> Schedule {
        match self.0.load(Ordering::Relaxed) {
            Self::IN_BLOCK => Schedule::InBlock,
            wake_at => Schedule::Resting { wake_at },
        }
    }
}

struct Shared<W> {
    todo: ArrayQueue<W>,
    done: ArrayQueue<W>,
    /// Per worker: parked (or about to park) and needing a wake-up.
    parked: Vec<AtomicBool>,
    schedule: SharedSchedule,
    epoch: Instant,
    stop: AtomicBool,
}

impl<W> Shared<W> {
    fn nanos(&self, t: Instant) -> u64 {
        t.saturating_duration_since(self.epoch).as_nanos() as u64
    }
}

pub struct Pool<W: Work> {
    shared: Arc<Shared<W>>,
    workers: Vec<JoinHandle<()>>,
    /// Blocks follow the clock (live), rather than each other at once.
    paced: bool,
}

impl<W: Work> std::fmt::Debug for Pool<W> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pool").finish_non_exhaustive()
    }
}

impl<W: Work> Pool<W> {
    /// A pool where `threads` threads (the caller among them) share the
    /// work, for up to `capacity` items at a time. The caller waits for
    /// them, so live they need its `priority`; [`Priority::Audio`] also
    /// means blocks come on the clock.
    ///
    /// # Panics
    ///
    /// When the system refuses to start a worker thread.
    pub fn new(threads: usize, capacity: usize, priority: Priority) -> Self {
        let helpers = threads.saturating_sub(1);
        let shared = Arc::new(Shared {
            todo: ArrayQueue::new(capacity.max(1)),
            done: ArrayQueue::new(capacity.max(1)),
            parked: Vec::from_fn(helpers, |_| AtomicBool::new(false)),
            schedule: SharedSchedule::new(),
            epoch: Instant::now(),
            stop: AtomicBool::new(false),
        });
        let workers = (0..helpers)
            .map(|i| {
                let shared = shared.clone();
                thread::Builder::new()
                    .name(format!("omnicoustic-worker-{i}"))
                    .spawn(move || {
                        priority.apply();
                        worker(&shared, i);
                    })
                    .expect("spawn a worker thread")
            })
            .collect();
        Pool { shared, workers, paced: priority == Priority::Audio }
    }

    /// Runs every item of `items` and puts them back, done, in no
    /// particular order.
    pub fn run(&self, items: &mut Vec<W>) {
        let started = self.start(items);
        self.finish(started, items);
    }

    /// Hands `items` to the workers and returns at once, with how many
    /// started; [`Self::finish`] collects them.
    ///
    /// # Panics
    ///
    /// With more items than the pool's capacity: the caller sized the pool for fewer.
    pub fn start(&self, items: &mut Vec<W>) -> usize {
        let s = &*self.shared;
        let n = items.len();
        // Checked before anything is queued, so a refused round leaves nothing behind for the next.
        assert!(n <= s.todo.capacity(), "pool: more than {} items at once", s.todo.capacity());
        s.schedule.set(Schedule::InBlock);
        for item in items.drain(..) {
            if s.todo.push(item).is_err() {
                panic!("pool: more than {} items at once", s.todo.capacity());
            }
        }
        self.wake_parked();
        n
    }

    /// Says the caller has no more parallel work until the next block, due
    /// at `next_block`: live, idle workers sleep until shortly before it.
    /// Workers already parked are woken to take up that time.
    pub fn rest(&self, next_block: Instant) {
        if self.paced {
            let s = &*self.shared;
            let wake_at = s.nanos(next_block.checked_sub(WAKE_EARLY).unwrap_or(next_block));
            s.schedule.set(Schedule::Resting { wake_at });
            self.wake_parked();
        }
    }

    fn wake_parked(&self) {
        for (flag, w) in self.shared.parked.iter().zip(&self.workers) {
            if flag.load(Ordering::SeqCst) {
                w.thread().unpark();
            }
        }
    }

    /// Works through what is left of the queue, waits for the `started`
    /// items, and puts them back in `items`, in no particular order.
    pub fn finish(&self, started: usize, items: &mut Vec<W>) {
        let s = &*self.shared;
        while let Some(item) = s.todo.pop() {
            run_one(&s.done, item);
        }
        while s.done.len() < started {
            std::hint::spin_loop();
        }
        while let Some(item) = s.done.pop() {
            items.push(item);
        }
    }
}

/// Runs `item` and puts it on `done`, also when its `run` panics: the caller
/// in [`Pool::finish`] waits for every started item, so one that never came
/// back would hold the audio thread for good.
fn run_one<W: Work>(done: &ArrayQueue<W>, item: W) {
    struct Return<'a, W>(&'a ArrayQueue<W>, Option<W>);
    impl<W> Drop for Return<'_, W> {
        fn drop(&mut self) {
            if let Some(item) = self.1.take() {
                let _ = self.0.push(item);
            }
        }
    }
    let mut held = Return(done, Some(item));
    if let Some(item) = held.1.as_mut() {
        item.run();
    }
}

/// What an idle worker does next.
enum Idle {
    Spin,
    Sleep(Duration),
}

/// Within a block: spin for [`SPIN`], then sleep. Resting: sleep until
/// `wake_at`, spin until [`WAIT_LATE`] past it, then sleep.
fn idle_plan(schedule: Schedule, now: u64, idle_since: u64) -> Idle {
    let ns = |d: Duration| d.as_nanos() as u64;
    match schedule {
        Schedule::InBlock if now.saturating_sub(idle_since) < ns(SPIN) => Idle::Spin,
        Schedule::InBlock => Idle::Sleep(PARK),
        Schedule::Resting { wake_at } if now + ns(SPIN) < wake_at => Idle::Sleep(Duration::from_nanos(wake_at - now)),
        Schedule::Resting { wake_at } if now < wake_at.saturating_add(ns(WAKE_EARLY + WAIT_LATE)) => Idle::Spin,
        Schedule::Resting { .. } => Idle::Sleep(PARK),
    }
}

fn worker<W: Work>(s: &Shared<W>, index: usize) {
    let mut idle_since = s.nanos(Instant::now());
    let mut spins = 0u32;
    loop {
        if let Some(item) = s.todo.pop() {
            run_one(&s.done, item);
            idle_since = s.nanos(Instant::now());
            spins = 0;
            continue;
        }
        if s.stop.load(Ordering::Relaxed) {
            return;
        }
        spins += 1;
        if !spins.is_multiple_of(SPINS_PER_CLOCK_READ) {
            std::hint::spin_loop();
            continue;
        }
        let Idle::Sleep(time) = idle_plan(s.schedule.get(), s.nanos(Instant::now()), idle_since) else {
            std::hint::spin_loop();
            continue;
        };
        // Announce the park before the last look, so work pushed after the
        // look finds the flag set and wakes this thread.
        s.parked[index].store(true, Ordering::SeqCst);
        if s.todo.is_empty() && !s.stop.load(Ordering::SeqCst) {
            thread::park_timeout(time);
        }
        s.parked[index].store(false, Ordering::SeqCst);
        idle_since = s.nanos(Instant::now());
        spins = 0;
    }
}

impl<W: Work> Drop for Pool<W> {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        for w in &self.workers {
            w.thread().unpark();
        }
        for w in self.workers.drain(..) {
            let _ = w.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Square(u64, u64);
    impl Work for Square {
        fn run(&mut self) {
            self.1 = self.0 * self.0;
        }
    }

    #[test]
    fn dropping_a_pool_ends_its_workers() {
        for priority in [Priority::Ordinary, Priority::Audio] {
            let pool = Pool::<Square>::new(4, 8, priority);
            let mut items = vec![Square(3, 0)];
            pool.run(&mut items);
            pool.rest(Instant::now() + Duration::from_millis(50));
            let shared = Arc::downgrade(&pool.shared);
            drop(pool);
            // Each worker held a reference to the shared state until it ended.
            assert!(shared.upgrade().is_none(), "workers outlived their pool");
        }
    }

    /// Panics on a worker thread, runs on the caller's.
    struct Fragile(bool);
    impl Work for Fragile {
        fn run(&mut self) {
            if thread::current().name().is_some_and(|n| n.starts_with("omnicoustic-worker")) {
                panic!("a job that fails on a worker");
            }
            self.0 = true;
        }
    }

    #[test]
    fn a_job_that_panics_on_a_worker_still_comes_back() {
        let pool = Pool::<Fragile>::new(2, 4, Priority::Ordinary);
        let mut items = vec![Fragile(false)];
        let started = pool.start(&mut items);
        // The worker takes the item and dies on it.
        let since = Instant::now();
        while !pool.shared.todo.is_empty() && since.elapsed() < Duration::from_secs(5) {
            thread::yield_now();
        }
        pool.finish(started, &mut items);
        assert_eq!(items.len(), 1);
        assert!(!items[0].0, "the worker ran it, and it did not finish");
    }

    #[test]
    fn idle_workers_spin_only_near_work() {
        let us = |n: u64| n * 1000;
        let spins = |p: Idle| matches!(p, Idle::Spin);
        // Within a block: spin for SPIN after the last item, then sleep.
        assert!(spins(idle_plan(Schedule::InBlock, us(110), us(100))));
        assert!(!spins(idle_plan(Schedule::InBlock, us(140), us(100))));
        // Resting: sleep until the wake time, spin around the block's due
        // time, sleep once it is long overdue.
        let wake = Schedule::Resting { wake_at: us(10_000) };
        assert!(matches!(idle_plan(wake, us(1_000), 0), Idle::Sleep(d) if d == Duration::from_micros(9_000)));
        assert!(spins(idle_plan(wake, us(9_990), 0)));
        assert!(spins(idle_plan(wake, us(11_500), 0)));
        assert!(matches!(idle_plan(wake, us(12_200), 0), Idle::Sleep(d) if d == PARK));
    }

    #[test]
    fn runs_every_item_once_on_any_thread_count() {
        // Live pools rest between rounds, with the next round due at once,
        // soon, or long after it actually starts.
        for (threads, priority) in
            [(1, Priority::Ordinary), (2, Priority::Ordinary), (5, Priority::Ordinary), (3, Priority::Audio)]
        {
            let pool = Pool::new(threads, 64, priority);
            assert_eq!(pool.workers.len(), threads - 1);
            let mut items: Vec<Square> = Vec::with_capacity(64);
            for round in 0..200u64 {
                items.extend((0..50).map(|i| Square(i + round, 0)));
                pool.run(&mut items);
                pool.rest(Instant::now() + Duration::from_micros([0, 500, 50_000][round as usize % 3]));
                assert_eq!(items.len(), 50);
                let mut seen: Vec<u64> = items.iter().map(|s| s.0 - round).collect();
                seen.sort_unstable();
                assert_eq!(seen, (0..50).collect::<Vec<_>>());
                assert!(items.iter().all(|s| s.1 == s.0 * s.0));
                items.clear();
            }
        }
    }
}

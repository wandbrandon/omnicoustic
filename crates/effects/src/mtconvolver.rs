//! Partitioned convolution, as the engine runs its soundboard and room
//! impulses: many inputs, many outputs, each route adding
//! `gain · (impulse ∗ input)` to its output with no delay.
//!
//! An impulse is cut into partitions of `B` taps. Each input block of `B`
//! samples and each partition, zero-padded to `2B`, are taken to the
//! frequency domain; the output block is then
//!
//! ```text
//! Y = Σ_routes gain · Σ_p X[j − p] · H[p]
//! ```
//!
//! transformed back, its first half added to the previous block's second
//! half (overlap-add). Silent input blocks and silent partitions are
//! skipped.
//!
//! Short blocks are cheap to wait for but costly over a long impulse, so
//! the impulse is split: its first 2·[`TAIL_BLOCK`] taps (the head) run at
//! the engine's block on the caller's thread, the rest (the tail) at
//! [`TAIL_BLOCK`] on a background thread. A tail block's result is needed
//! only one tail block after its input is complete, which is where the
//! tail starts in the impulse, so the background work doesn't delay the
//! audio as long as its thread gets to run on time (live, at
//! [`Priority::Audio`]). A very long tail is split again into larger blocks the same way
//! (up to three stages, from the plan table).
/// Per-block lists of channel slices, kept on the stack up to 32 channels so
/// the audio thread allocates nothing.
pub type Channels<T> = smallvec::SmallVec<[T; 32]>;
use crate::Error;
use realfft::num_complex::Complex;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread::JoinHandle;
use threads::priority::Priority;

/// The background block: twice the 256-frame scheduler budget.
pub const TAIL_BLOCK: usize = 512;
/// The head's last stage is at most this long.
const HEAD_MAX_BLOCK: usize = 2048;

/// The plan table: for an impulse length and a first block, the
/// blocks of the second and third stages (impulse length, B1, B2, B3).
const PLANS: [[usize; 4]; 77] = [
    [512, 16, 64, 64],
    [1024, 16, 64, 64],
    [2048, 16, 128, 128],
    [4096, 16, 64, 256],
    [8192, 16, 64, 512],
    [16384, 16, 128, 1024],
    [32768, 16, 128, 1024],
    [65536, 16, 128, 2048],
    [131072, 16, 256, 8192],
    [262144, 16, 256, 8192],
    [512, 32, 32, 32],
    [1024, 32, 128, 128],
    [2048, 32, 128, 128],
    [4096, 32, 256, 256],
    [8192, 32, 128, 512],
    [16384, 32, 128, 1024],
    [32768, 32, 256, 2048],
    [65536, 32, 256, 4096],
    [131072, 32, 512, 8192],
    [262144, 32, 512, 16384],
    [512, 64, 64, 64],
    [1024, 64, 64, 64],
    [2048, 64, 256, 256],
    [4096, 64, 256, 256],
    [8192, 64, 512, 512],
    [16384, 64, 256, 1024],
    [32768, 64, 256, 2048],
    [65536, 64, 512, 4096],
    [131072, 64, 512, 8192],
    [262144, 64, 1024, 16384],
    [512, 128, 128, 128],
    [1024, 128, 128, 128],
    [2048, 128, 128, 128],
    [4096, 128, 512, 512],
    [8192, 128, 512, 512],
    [16384, 128, 1024, 1024],
    [32768, 128, 512, 2048],
    [65536, 128, 1024, 8192],
    [131072, 128, 1024, 16384],
    [262144, 128, 1024, 16384],
    [512, 256, 256, 256],
    [1024, 256, 256, 256],
    [2048, 256, 256, 256],
    [4096, 256, 256, 256],
    [8192, 256, 256, 256],
    [16384, 256, 1024, 1024],
    [32768, 256, 2048, 2048],
    [65536, 256, 1024, 8192],
    [131072, 256, 2048, 16384],
    [262144, 256, 2048, 16384],
    [512, 512, 512, 512],
    [1024, 512, 512, 512],
    [2048, 512, 512, 512],
    [4096, 512, 512, 512],
    [8192, 512, 512, 512],
    [16384, 512, 512, 512],
    [32768, 512, 2048, 2048],
    [65536, 512, 4096, 4096],
    [131072, 512, 2048, 16384],
    [262144, 512, 2048, 16384],
    [1024, 1024, 1024, 1024],
    [2048, 1024, 1024, 1024],
    [4096, 1024, 1024, 1024],
    [8192, 1024, 1024, 1024],
    [16384, 1024, 1024, 1024],
    [32768, 1024, 1024, 1024],
    [65536, 1024, 4096, 4096],
    [131072, 1024, 8192, 8192],
    [262144, 1024, 4096, 32768],
    [2048, 2048, 2048, 2048],
    [4096, 2048, 2048, 2048],
    [8192, 2048, 2048, 2048],
    [16384, 2048, 2048, 2048],
    [32768, 2048, 2048, 2048],
    [65536, 2048, 2048, 2048],
    [131072, 2048, 8192, 8192],
    [262144, 2048, 16384, 16384],
];

/// The blocks of up to three stages, `None` where a stage is not used.
pub type Plan = [Option<usize>; 3];

/// Stage blocks from a table row: B2 rounded up to a multiple of B1, B3 to
/// a multiple of B2; a stage no larger than the one before it is dropped.
fn stage_plan(b1: usize, b2: usize, b3: usize) -> Plan {
    let round_up = |x: usize, m: usize| if m == 0 { 0 } else { x.div_ceil(m) * m };
    let b2 = (b2 != 0).then(|| round_up(b2, b1)).filter(|&b| b > b1);
    let b3 = match b2 {
        Some(b2) if b3 != 0 => Some(round_up(b3, b2)).filter(|&b| b > b2),
        None if b3 != 0 => Some(round_up(b3, b1)).filter(|&b| b > b1),
        _ => None,
    };
    [Some(b1), b2, b3]
}

/// The table row for a first block and an impulse length: the row whose
/// block is nearest, then among those the length nearest (a later row wins
/// a tie). The head's third stage is capped at [`HEAD_MAX_BLOCK`].
fn table_plan(block: usize, len: usize, head: bool) -> Plan {
    let mut best = 0usize;
    for (i, row) in PLANS.iter().enumerate() {
        let d = row[1].abs_diff(block);
        let db = PLANS[best][1].abs_diff(block);
        if d < db || (d == db && row[1] == PLANS[best][1] && row[0].abs_diff(len) <= PLANS[best][0].abs_diff(len)) {
            best = i;
        }
    }
    let b3 = if head { PLANS[best][3].min(HEAD_MAX_BLOCK) } else { PLANS[best][3] };
    stage_plan(block, PLANS[best][2], b3)
}

/// How impulses of at most `max_len` taps are split at the engine's
/// `block`: the head's length and plan, and the tail's plan when the
/// impulses are longer than the head.
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub(crate) head_len: usize,
    pub(crate) head: Plan,
    pub(crate) tail: Option<Plan>,
}

pub fn layout(block: usize, max_len: usize) -> Layout {
    let tail_block = TAIL_BLOCK.max(block);
    let head_len = 2 * tail_block;
    let head = table_plan(block, head_len, true);
    let tail = (max_len > head_len).then(|| {
        let mut plan = table_plan(tail_block, max_len - head_len, false);
        plan[0] = Some(tail_block);
        plan
    });
    Layout { head_len, head, tail }
}

/// One route: input, output, impulse, gain.
pub type Route = (usize, usize, usize, f32);

/// A spectrum as its real and imaginary parts (kept apart so products of
/// spectra vectorize).
#[derive(Clone, Debug)]
struct Spectrum {
    re: Vec<f32>,
    im: Vec<f32>,
}

impl Spectrum {
    fn zeros(bins: usize) -> Self {
        Spectrum { re: vec![0.0; bins], im: vec![0.0; bins] }
    }

    fn set(&mut self, bins: &[Complex<f32>]) {
        for ((re, im), c) in self.re.iter_mut().zip(self.im.iter_mut()).zip(bins) {
            *re = c.re;
            *im = c.im;
        }
    }

    fn get(&self, bins: &mut [Complex<f32>]) {
        for ((c, &re), &im) in bins.iter_mut().zip(&self.re).zip(&self.im) {
            *c = Complex::new(re, im);
        }
    }

    fn clear(&mut self) {
        self.re.fill(0.0);
        self.im.fill(0.0);
    }

    /// `self += g · x · h`, bin by bin.
    fn add_product(&mut self, x: &Spectrum, h: &Spectrum, g: f32) {
        // Six slices of one length: no bounds check per bin, so the loop
        // runs several bins at a time.
        let n = self.re.len();
        let (re, im) = (&mut self.re[..n], &mut self.im[..n]);
        let (xr, xi, hr, hi) = (&x.re[..n], &x.im[..n], &h.re[..n], &h.im[..n]);
        for k in 0..n {
            re[k] += g * (xr[k] * hr[k] - xi[k] * hi[k]);
            im[k] += g * (xr[k] * hi[k] + xi[k] * hr[k]);
        }
    }
}

/// Real transforms of length `n` with their work areas.
struct Transform {
    forward: Arc<dyn RealToComplex<f32>>,
    inverse: Arc<dyn ComplexToReal<f32>>,
    time: Vec<f32>,
    bins: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
}

impl Transform {
    fn new(n: usize) -> Self {
        let mut planner = RealFftPlanner::<f32>::new();
        let (forward, inverse) = (planner.plan_fft_forward(n), planner.plan_fft_inverse(n));
        let scratch = vec![Complex::new(0.0, 0.0); forward.get_scratch_len().max(inverse.get_scratch_len())];
        Transform { time: forward.make_input_vec(), bins: forward.make_output_vec(), forward, inverse, scratch }
    }

    /// The spectrum of `x` zero-padded to the transform's length.
    fn spectrum_of(&mut self, x: &[f32], out: &mut Spectrum) {
        self.time.fill(0.0);
        self.time[..x.len()].copy_from_slice(x);
        self.forward
            .process_with_scratch(&mut self.time, &mut self.bins, &mut self.scratch)
            .expect("forward transform sizes");
        out.set(&self.bins);
    }

    /// The signal of `spec`, unnormalised, into `self.time`.
    fn signal_of(&mut self, spec: &Spectrum) {
        spec.get(&mut self.bins);
        // A real signal's spectrum is real at 0, and for an even length at
        // the last bin (the Nyquist frequency).
        self.bins[0].im = 0.0;
        if self.time.len().is_multiple_of(2) {
            let last = self.bins.len() - 1;
            self.bins[last].im = 0.0;
        }
        self.inverse
            .process_with_scratch(&mut self.bins, &mut self.time, &mut self.scratch)
            .expect("inverse transform sizes");
    }
}

/// A block is silent when every sample's square is zero (so samples whose
/// square underflows count as silence).
fn silent(x: &[f32]) -> bool {
    x.iter().all(|v| v * v == 0.0)
}

/// One uniformly partitioned stage at block `B`.
pub struct Stage {
    block: usize,
    transform: Transform,
    /// Per impulse: its partitions' spectra, `None` for a silent one.
    partitions: Vec<Vec<Option<Spectrum>>>,
    routes: Vec<Route>,
    /// Per input: the spectra of its last blocks, each with whether the
    /// block was silent; the newest at `newest`.
    history: Vec<Vec<(Spectrum, bool)>>,
    newest: usize,
    /// Per input: the spectrum of the block still being gathered, as far
    /// as it goes (see [`Self::step`]).
    partial: Vec<(Spectrum, bool)>,
    /// Per output: this block's spectrum, and whether anything was added.
    sums: Vec<Spectrum>,
    touched: Vec<bool>,
    overlap: Vec<Vec<f32>>,
}

impl std::fmt::Debug for Stage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Stage").finish_non_exhaustive()
    }
}

/// What a convolver does with its outputs' contents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mix {
    /// The convolution is added to them.
    Add,
    /// The convolution is written over them.
    Replace,
}

impl Stage {
    /// `impulses` already start where this stage starts.
    ///
    /// # Errors
    ///
    /// [`Error::ZeroBlock`] when `block` is 0.
    pub fn new(
        block: usize,
        impulses: &[&[f32]],
        routes: &[Route],
        inputs: usize,
        outputs: usize,
    ) -> Result<Self, Error> {
        if block == 0 {
            return Err(Error::ZeroBlock);
        }
        let mut transform = Transform::new(2 * block);
        let bins = block + 1;
        let partitions: Vec<Vec<Option<Spectrum>>> = impulses
            .iter()
            .map(|h| {
                h.chunks(block)
                    .map(|part| {
                        (!silent(part)).then(|| {
                            let mut s = Spectrum::zeros(bins);
                            transform.spectrum_of(part, &mut s);
                            s
                        })
                    })
                    .collect()
            })
            .collect();
        let depth = partitions.iter().map(Vec::len).max().unwrap_or(0).max(1);
        Ok(Self {
            block,
            transform,
            partitions,
            routes: routes.to_vec(),
            history: vec![vec![(Spectrum::zeros(bins), true); depth]; inputs],
            newest: 0,
            partial: vec![(Spectrum::zeros(bins), true); inputs],
            sums: Vec::from_fn(outputs, |_| Spectrum::zeros(bins)),
            touched: vec![false; outputs],
            overlap: vec![vec![0.0; block]; outputs],
        })
    }

    /// One block: `inputs[c]` and `outputs[o]` hold `B` samples; the result
    /// is added to the outputs when `add`, else written.
    pub fn process(&mut self, inputs: &[&[f32]], outputs: &mut [&mut [f32]], mix: Mix) {
        let add = mix == Mix::Add;
        self.step(inputs, outputs, add, 0);
    }

    /// The block's input so far: `inputs[c]` holds its first `r ≤ B`
    /// samples, and `outputs[o]` takes its output samples `from..r` (added
    /// when `add`, else written). At `r = B` the block is done and the
    /// stage moves on. Below `B` the input is taken zero-padded and nothing
    /// moves on: output sample `n` depends on no input after `n`, so the
    /// first `r` outputs are already exact, and the block runs again in
    /// full once its input is complete.
    fn step(&mut self, inputs: &[&[f32]], outputs: &mut [&mut [f32]], add: bool, from: usize) {
        let b = self.block;
        let r = inputs.first().map_or(b, |x| x.len());
        let complete = r == b;
        let depth = self.history.first().map_or(1, Vec::len);
        // Where this block's spectrum is (or will be) in the history.
        let at = (self.newest + 1) % depth;
        if complete {
            self.newest = at;
        }
        let Stage { transform, partitions, routes, history, partial, sums, touched, overlap, .. } = self;
        for ((past, now), x) in history.iter_mut().zip(partial.iter_mut()).zip(inputs) {
            let (spectrum, quiet) = if complete { &mut past[at] } else { now };
            *quiet = silent(x);
            if !*quiet {
                transform.spectrum_of(x, spectrum);
            }
        }
        touched.fill(false);
        for &(i, o, k, g) in routes.iter() {
            if g == 0.0 {
                continue;
            }
            for (p, h) in partitions[k].iter().enumerate().rev() {
                let (x, quiet) = if p == 0 && !complete { &partial[i] } else { &history[i][(at + depth - p) % depth] };
                let Some(h) = h.as_ref().filter(|_| !quiet) else { continue };
                if !touched[o] {
                    sums[o].clear();
                    touched[o] = true;
                }
                sums[o].add_product(x, h, g);
            }
        }
        let scale = 1.0 / (2 * b) as f32;
        for (o, out) in outputs.iter_mut().enumerate() {
            if touched[o] {
                transform.signal_of(&sums[o]);
            } else {
                transform.time.fill(0.0);
            }
            let (y, overlap) = (&transform.time, &mut overlap[o]);
            for i in from..r {
                let v = y[i] * scale + overlap[i];
                let out = &mut out[i - from];
                *out = if add { *out + v } else { v };
            }
            if complete {
                for i in 0..b {
                    overlap[i] = y[b + i] * scale;
                }
            }
        }
    }
}

/// The stages of one part's plan over its impulses.
struct Part {
    first: Stage,
    rest: Vec<Deferred>,
}

impl Part {
    /// `impulses` start where the part starts; `plan[0]` is its call block.
    /// Stage k takes each impulse's partitions from where the previous
    /// stage stopped up to tap 2·B_(k+1) (where the next stage starts),
    /// the last stage to the end.
    fn new(
        plan: &Plan,
        impulses: &[&[f32]],
        routes: &[Route],
        inputs: usize,
        outputs: usize,
        priority: Priority,
    ) -> Result<Self, Error> {
        let blocks: Vec<usize> = plan.iter().flatten().copied().collect();
        let mut cursor = vec![0usize; impulses.len()];
        let mut stages = Vec::with_capacity(blocks.len());
        for (k, &b) in blocks.iter().enumerate() {
            let next = blocks.get(k + 1).copied();
            let cuts: Vec<&[f32]> = impulses
                .iter()
                .zip(cursor.iter_mut())
                .map(|(h, c)| {
                    if *c >= h.len() {
                        return &h[..0];
                    }
                    let all = (h.len() - *c).div_ceil(b);
                    let n = match next {
                        Some(nb) if all * b >= 2 * nb => all.min((2 * nb).saturating_sub(*c) / b),
                        _ => all,
                    };
                    let end = (*c + n * b).min(h.len());
                    let cut = &h[*c..end];
                    *c = end;
                    cut
                })
                .collect();
            stages.push(Stage::new(b, &cuts, routes, inputs, outputs)?);
        }
        let mut it = stages.into_iter();
        let first = it.next().ok_or(Error::EmptyPlan)?;
        let rest = it
            .zip(blocks.iter().skip(1))
            .map(|(st, &b)| Deferred::new(Part { first: st, rest: Vec::new() }, b, inputs, outputs, priority))
            .collect::<Result<_, _>>()?;
        Ok(Self { first, rest })
    }

    /// One call block: stage 1 into the outputs (added when `add`), then
    /// the later stages' outputs due now.
    fn process(&mut self, inputs: &[&[f32]], outputs: &mut [&mut [f32]], add: bool) {
        self.step(inputs, outputs, add, 0);
    }

    /// The call block's input so far and its outputs `from..r`, as
    /// [`Stage::step`]; the later stages take the input once it is complete.
    fn step(&mut self, inputs: &[&[f32]], outputs: &mut [&mut [f32]], add: bool, from: usize) {
        let complete = inputs.first().is_none_or(|x| x.len() == self.first.block);
        self.first.step(inputs, outputs, add, from);
        for d in &mut self.rest {
            d.step(inputs, outputs, from, complete);
        }
    }
}

/// A part's block of work on the background thread: its input block, and
/// the output it computes from it.
struct Job {
    part: Part,
    input: Vec<Vec<f32>>,
    output: Vec<Vec<f32>>,
}

impl Job {
    fn run(&mut self) {
        let ins: Channels<&[f32]> = self.input.iter().map(Vec::as_slice).collect();
        let mut outs: Channels<&mut [f32]> = self.output.iter_mut().map(Vec::as_mut_slice).collect();
        self.part.process(&ins, &mut outs, false);
    }
}

/// A part run at a larger block than its caller's, on its own thread: its
/// input gathered until it holds a block, its output for block j read
/// while block j + 2 comes in (two blocks after block j began).
struct Deferred {
    block: usize,
    /// Samples gathered into `input`, which is also where the output due
    /// now starts.
    fill: usize,
    input: Vec<Vec<f32>>,
    /// The output being read now: the part's result for the block before
    /// last.
    output: Vec<Vec<f32>>,
    /// The job, when it is not on the background thread.
    idle: Option<Box<Job>>,
    to_worker: Option<SyncSender<Box<Job>>>,
    from_worker: Receiver<Box<Job>>,
    worker: Option<JoinHandle<()>>,
}

impl Deferred {
    fn new(part: Part, block: usize, inputs: usize, outputs: usize, priority: Priority) -> Result<Self, Error> {
        let (to_worker, jobs) = sync_channel::<Box<Job>>(1);
        let (results, from_worker) = sync_channel::<Box<Job>>(1);
        let worker = std::thread::Builder::new()
            .name("omnicoustic-convolver".into())
            .spawn(move || {
                priority.apply();
                while let Ok(mut job) = jobs.recv() {
                    job.run();
                    if results.send(job).is_err() {
                        break;
                    }
                }
            })
            .map_err(|e| Error::Spawn(e.kind()))?;
        let job = Job { part, input: vec![vec![0.0; block]; inputs], output: vec![vec![0.0; block]; outputs] };
        Ok(Self {
            block,
            fill: 0,
            input: vec![vec![0.0; block]; inputs],
            output: vec![vec![0.0; block]; outputs],
            idle: Some(Box::new(job)),
            to_worker: Some(to_worker),
            from_worker,
            worker: Some(worker),
        })
    }

    /// Adds the output due over samples `from..r` of this call to `outputs`
    /// (`inputs` holding the call's first `r` samples); then, when the
    /// call's input is `complete`, takes it. When a block is complete, the
    /// result computed from the previous one becomes the output and the new
    /// block goes to the background thread.
    fn step(&mut self, inputs: &[&[f32]], outputs: &mut [&mut [f32]], from: usize, complete: bool) {
        let n = from + outputs.first().map_or(0, |o| o.len());
        let pos = self.fill;
        for (out, due) in outputs.iter_mut().zip(&self.output) {
            for (o, v) in out[..n - from].iter_mut().zip(&due[pos + from..pos + n]) {
                *o += v;
            }
        }
        if !complete {
            return;
        }
        for (gathered, x) in self.input.iter_mut().zip(inputs) {
            gathered[self.fill..self.fill + n].copy_from_slice(x);
        }
        self.fill += n;
        if self.fill == self.block {
            self.fill = 0;
            let mut job = match self.idle.take() {
                Some(job) => job,
                None => self.from_worker.recv().expect("the convolver's background thread stopped"),
            };
            std::mem::swap(&mut job.output, &mut self.output);
            std::mem::swap(&mut job.input, &mut self.input);
            self.to_worker
                .as_ref()
                .expect("a running background thread")
                .send(job)
                .expect("the convolver's background thread stopped");
        }
    }
}

impl Drop for Deferred {
    fn drop(&mut self) {
        // Closing the job channel ends the thread's loop.
        self.to_worker = None;
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

/// The head and tail of [`layout`] over `inputs` → `outputs` routes.
pub struct MtConvolver {
    block: usize,
    head: Part,
    tail: Option<Deferred>,
    /// The block being gathered when calls end inside one (hosts send any
    /// length): its first `filled` input samples, per input.
    gathered: Vec<Vec<f32>>,
    filled: usize,
}

impl std::fmt::Debug for MtConvolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MtConvolver").finish_non_exhaustive()
    }
}

impl MtConvolver {
    /// `impulses[k]` for route impulse k; the engine `block` (64).
    ///
    /// # Errors
    ///
    /// As [`Self::with_priority`]: a `block` of 0, or a background thread
    /// that will not start.
    pub fn new(
        block: usize,
        impulses: &[Vec<f32>],
        routes: &[Route],
        inputs: usize,
        outputs: usize,
    ) -> Result<Self, Error> {
        Self::with_priority(block, impulses, routes, inputs, outputs, Priority::Ordinary)
    }

    /// [`Self::new`], with the background threads at `priority`.
    ///
    /// # Errors
    ///
    /// [`Error::ZeroBlock`] when `block` is 0; [`Error::Spawn`] when the
    /// operating system will not start a background thread for the long tail
    /// of the impulses.
    pub fn with_priority(
        block: usize,
        impulses: &[Vec<f32>],
        routes: &[Route],
        inputs: usize,
        outputs: usize,
        priority: Priority,
    ) -> Result<Self, Error> {
        let max_len = impulses.iter().map(Vec::len).max().unwrap_or(0);
        let lay = layout(block, max_len);
        let heads: Vec<&[f32]> = impulses.iter().map(|h| &h[..h.len().min(lay.head_len)]).collect();
        let head = Part::new(&lay.head, &heads, routes, inputs, outputs, priority)?;
        let tail = match lay.tail {
            Some(p) => {
                let tails: Vec<&[f32]> = impulses
                    .iter()
                    .map(|h| if h.len() > lay.head_len { &h[lay.head_len..] } else { &h[..0] })
                    .collect();
                Some(Deferred::new(
                    Part::new(&p, &tails, routes, inputs, outputs, priority)?,
                    p[0].unwrap_or(block),
                    inputs,
                    outputs,
                    priority,
                )?)
            }
            None => None,
        };
        Ok(Self { block, head, tail, gathered: vec![vec![0.0; block]; inputs], filled: 0 })
    }

    pub fn block(&self) -> usize {
        self.block
    }

    /// Adds the convolution of `inputs` to `outputs`.
    pub fn process_add(&mut self, inputs: &[&[f32]], outputs: &mut [&mut [f32]]) {
        self.process(inputs, outputs, crate::mtconvolver::Mix::Add);
    }

    /// The convolution of `inputs` into `outputs` (added when `add`,
    /// written otherwise), of any length: whole blocks run as they come; a
    /// call ending inside a block gathers its input so far and gets the
    /// outputs due up to there (exact, see `Stage::step`), and the next
    /// call completes the block.
    pub fn process(&mut self, inputs: &[&[f32]], outputs: &mut [&mut [f32]], mix: Mix) {
        let add = mix == Mix::Add;
        let b = self.block;
        let len = outputs.first().map_or(0, |o| o.len());
        let mut at = 0;
        while at < len {
            if self.filled == 0 && len - at >= b {
                let ins: Channels<&[f32]> = inputs.iter().map(|x| &x[at..at + b]).collect();
                let mut outs: Channels<&mut [f32]> = outputs.iter_mut().map(|o| &mut o[at..at + b]).collect();
                self.head.process(&ins, &mut outs, add);
                if let Some(t) = self.tail.as_mut() {
                    t.step(&ins, &mut outs, 0, true);
                }
                at += b;
                continue;
            }
            let from = self.filled;
            let n = (b - from).min(len - at);
            for (g, x) in self.gathered.iter_mut().zip(inputs) {
                g[from..from + n].copy_from_slice(&x[at..at + n]);
            }
            self.filled += n;
            let complete = self.filled == b;
            let ins: Channels<&[f32]> = self.gathered.iter().map(|g| &g[..from + n]).collect();
            let mut outs: Channels<&mut [f32]> = outputs.iter_mut().map(|o| &mut o[at..at + n]).collect();
            self.head.step(&ins, &mut outs, add, from);
            if let Some(t) = self.tail.as_mut() {
                t.step(&ins, &mut outs, from, complete);
            }
            if complete {
                self.filled = 0;
            }
            at += n;
        }
    }
}

/// The block a one-off convolution streams in: 32768 when either length
/// is above 32768, else the smallest power of two from 256 to 8192 that
/// keeps both the shorter signal's length and the sum of lengths within
/// twice it, else 16384.
fn offline_block(short: usize, sum: usize) -> usize {
    if short > 32768 || sum > 32768 {
        return 32768;
    }
    (8..=13).map(|e| 2usize.pow(e)).find(|&b| short <= 2 * b && sum <= 2 * b).unwrap_or(16384)
}

/// `out[k] = (a ∗ b)[k + offset]`: the longer
/// signal streamed in blocks through a one-stage convolver on the shorter.
///
/// The stream's bookkeeping shapes the room impulses: the position advances by the samples each block took from the
/// input, so after a partial last block the next output lands only that
/// many samples later; each block's output goes to `position − offset`, and
/// the stream stops once a write ends exactly at the output's end, or once
/// the input is used up.
///
/// # Panics
///
/// Only on a bug here: the one-impulse plan it builds is always valid.
pub fn convolve(a: &[f32], b: &[f32], out: &mut [f32], offset: usize) {
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    if short.is_empty() || out.is_empty() {
        return;
    }
    let block = offline_block(short.len(), short.len() + long.len());
    let mut part = Part::new(&[Some(block), None, None], &[short], &[(0, 0, 0, 1.0)], 1, 1, Priority::Ordinary)
        .expect("one impulse");
    let mut input = vec![0.0f32; block];
    let mut y = vec![0.0f32; block];
    let mut position = 0usize;
    loop {
        let taken = long.len().saturating_sub(position).min(block);
        input[..taken].copy_from_slice(&long[position..position + taken]);
        input[taken..].fill(0.0);
        part.process(&[&input], &mut [&mut y], false);
        let (from, at) = if position >= offset { (0, position - offset) } else { ((offset - position).min(block), 0) };
        let mut done = false;
        if from < block && at < out.len() {
            let k = (block - from).min(out.len() - at);
            out[at..at + k].copy_from_slice(&y[from..from + k]);
            done = at + k == out.len();
        }
        position += taken;
        if done || taken == 0 {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn soundboard_layout_as_the_trial_plans_it() {
        // Block 64, impulses of 6592 taps: a 1024-tap head at 64 and the
        // tail at 512.
        let l = layout(64, 6592);
        assert_eq!(l.head_len, 1024);
        assert_eq!(l.head, [Some(64), None, None]);
        assert_eq!(l.tail, Some([Some(512), None, None]));
    }

    #[test]
    fn matches_direct_convolution() {
        let h: Vec<f32> =
            (0..1500).map(|i| ((i * 37 % 101) as f32 - 50.0) / 500.0 * (-(i as f32) / 400.0).exp()).collect();
        let x: Vec<f32> = (0..4096).map(|i| (i * 7919 % 211) as f32 / 105.0 - 1.0).collect();
        let mut c = MtConvolver::new(64, std::slice::from_ref(&h), &[(0, 0, 0, 1.0)], 1, 1).unwrap();
        let mut y = vec![0.0f32; x.len()];
        for at in (0..x.len()).step_by(256) {
            c.process_add(&[&x[at..at + 256]], &mut [&mut y[at..at + 256]]);
        }
        for n in (0..x.len()).step_by(97) {
            let want: f64 = (0..h.len().min(n + 1)).map(|k| h[k] as f64 * x[n - k] as f64).sum();
            assert!((y[n] as f64 - want).abs() < 1e-4, "{n}: {} vs {want}", y[n]);
        }
    }

    #[test]
    fn room_layout_has_a_two_stage_tail() {
        // Small Hall's 93632-tap impulses: the head at 64, the tail from tap
        // 1024 in two stages, 512 then 4096 (row 65536, 512, 4096, 4096).
        let l = layout(64, 93632);
        assert_eq!((l.head_len, l.head), (1024, [Some(64), None, None]));
        assert_eq!(l.tail, Some([Some(512), Some(4096), None]));
    }

    #[test]
    fn calls_of_any_length_match_whole_blocks() {
        // A head, a 512 tail and a 4096 tail stage, fed in calls of
        // lengths a host may send (none a multiple of 64 but the 2048s),
        // against the same input in 64-sample blocks and the direct sum.
        let h: Vec<f32> =
            (0..70000).map(|i| ((i * 37 % 101) as f32 - 50.0) / 500.0 * (-(i as f32) / 20000.0).exp()).collect();
        let n = 40960;
        let x: Vec<f32> = (0..n).map(|i| (i * 7919 % 211) as f32 / 105.0 - 1.0).collect();
        let route = [(0, 0, 0, 0.5)];
        let mut whole = MtConvolver::new(64, std::slice::from_ref(&h), &route, 1, 1).unwrap();
        let mut want = vec![0.0f32; n];
        for at in (0..n).step_by(64) {
            whole.process(&[&x[at..at + 64]], &mut [&mut want[at..at + 64]], crate::mtconvolver::Mix::Replace);
        }
        let mut uneven = MtConvolver::new(64, std::slice::from_ref(&h), &route, 1, 1).unwrap();
        let mut got = vec![0.25f32; n];
        let lengths = [1, 13, 37, 64, 100, 511, 2048, 3, 63, 65, 127, 129, 255, 2048, 777];
        let (mut at, mut i) = (0, 0);
        while at < n {
            let len = lengths[i % lengths.len()].min(n - at);
            uneven.process_add(&[&x[at..at + len]], &mut [&mut got[at..at + len]]);
            at += len;
            i += 1;
        }
        for t in 0..n {
            assert!((got[t] - 0.25 - want[t]).abs() < 2e-4, "t {t}: {} vs {}", got[t] - 0.25, want[t]);
        }
        for t in (0..n).step_by(997) {
            let direct: f64 = 0.5 * (0..h.len().min(t + 1)).map(|j| h[j] as f64 * x[t - j] as f64).sum::<f64>();
            assert!((got[t] as f64 - 0.25 - direct).abs() < 2e-3, "t {t}: {} vs {direct}", got[t] - 0.25);
        }
    }

    #[test]
    fn multi_stage_matches_direct_convolution() {
        // 70000 taps: head, tail stage 1 (512) and stage 2 (4096, from
        // tail tap 2·B2 on), two inputs crossed onto two outputs.
        let h0: Vec<f32> =
            (0..70000).map(|i| ((i * 37 % 101) as f32 - 50.0) / 500.0 * (-(i as f32) / 20000.0).exp()).collect();
        let h1: Vec<f32> =
            (0..66000).map(|i| ((i * 53 % 89) as f32 - 44.0) / 400.0 * (-(i as f32) / 18000.0).exp()).collect();
        let lay = layout(64, 70000);
        assert!(lay.tail.is_some_and(|t| t[1].is_some()), "{lay:?}");
        let n = 40960;
        let x: Vec<Vec<f32>> =
            (0..2).map(|c| (0..n).map(|i| ((i * (7919 + c * 13)) % 211) as f32 / 105.0 - 1.0).collect()).collect();
        let routes = [(0, 0, 0, 1.0), (1, 0, 1, 0.5), (1, 1, 0, 1.0)];
        let mut c = MtConvolver::new(64, &[h0.clone(), h1.clone()], &routes, 2, 2).unwrap();
        let mut y = vec![vec![0.0f32; n]; 2];
        for at in (0..n).step_by(256) {
            let ins: Vec<&[f32]> = x.iter().map(|v| &v[at..at + 256]).collect();
            let mut outs: Vec<&mut [f32]> = y.iter_mut().map(|v| &mut v[at..at + 256]).collect();
            c.process_add(&ins, &mut outs);
        }
        let h = [&h0, &h1];
        for t in (0..n).step_by(331) {
            for o in 0..2 {
                let want: f64 = routes
                    .iter()
                    .filter(|r| r.1 == o)
                    .map(|&(i, _, k, g)| {
                        g as f64 * (0..h[k].len().min(t + 1)).map(|j| h[k][j] as f64 * x[i][t - j] as f64).sum::<f64>()
                    })
                    .sum();
                assert!((y[o][t] as f64 - want).abs() < 2e-3, "out {o} t {t}: {} vs {want}", y[o][t]);
            }
        }
    }

    #[test]
    fn convolve_is_the_linear_convolution() {
        let a: Vec<f32> = (0..300).map(|i| ((i * 13 % 29) as f32 - 14.0) / 14.0).collect();
        let b: Vec<f32> = (0..77).map(|i| ((i * 7 % 11) as f32 - 5.0) / 5.0).collect();
        let mut out = vec![0.0f32; 200];
        convolve(&a, &b, &mut out, 50);
        for (k, &y) in out.iter().enumerate() {
            let n = k + 50;
            let want: f64 =
                (0..b.len()).filter(|&j| j <= n && n - j < a.len()).map(|j| b[j] as f64 * a[n - j] as f64).sum();
            assert!((y as f64 - want).abs() < 1e-4, "{k}: {y} vs {want}");
        }
    }
}

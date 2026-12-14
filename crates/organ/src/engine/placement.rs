//! Where the pipes stand and how each reaches the division buses
//! (pipe positions, the ambient sources, the listeners, delays and stereo
//! gains, the reverb send). research/organ/notes/placement-spatial.md
//! has the functions and the proofs.
//!
//! * **Positions.** A division stands at its position, its pipes spread
//!   along y over its width: each rank's even keys from the +y end inwards,
//!   its odd keys from the −y end inwards, one step (width − gap)/(pipes − 2)
//!   per pipe, so the two halves meet with the gap between them. A pipe's
//!   mouth is at the division's height; an open flue's second channel (its
//!   open end) half a wavelength c/(2f₀) above it.
//! * **Listeners.** Output mode 1 (stereo) listens at the organ's two
//!   listening points, moved apart along y by the preset's mic spacing (a
//!   curve from 0..1 to 0..30 m); mode 5 repeats the pair per channel pair.
//!   The original asserts on any other mode.
//! * **Delays.** Each pipe channel reaches listener c after fs·distance/c
//!   samples, rounded half away; the shortest delay of everything placed
//!   (pipes, ambient sources, the noise division) is taken off all of them.
//! * **Stereo gains.** Per division a pan p = (w^(−log₂ q) + 1)/2 from the
//!   division's weight q and the preset's stereo width w, and an
//!   equal-power pair 2^(3/4)·√(p·sin(πp/2)), 2^(3/4)·√((1 − p)·cos(πp/2));
//!   a pipe takes the first on the listener whose parity differs from its
//!   key's, the second on the other.
//! * **Distance and reverb send.** Against the reference division (2), a
//!   division d is quieter by √(A/B) (A, B the reference's and d's distance
//!   to the listener, held to 1..50 m); with the reverb on, a share x of
//!   the level goes to the send bus, x growing with √A and the rank's
//!   reverb mix, the rest kept dry; a cubic in x restores the loudness.

use dsp::math::db_to_gain;
use library::instrument::organ::{Organ, Pipe, PipeForm, Stop};
use library::preset::organ::OrganPreset;
use library::{Boundary, Curve};

use super::pipes::PipeOutput;
use super::setup::{self, Rank};
use crate::flue::setup::AIR;

/// The division whose distance to the listeners is the reference: the
/// others are levelled against it, and the noises are read into it.
pub const REFERENCE_DIVISION: usize = 2;

/// The stereo pair's gain at the centre, 2^(3/4): each of the pair is
/// 2^(3/4)·√(p·sin(πp/2)) or its mirror image.
pub const PAN_GAIN: f32 = 1.681_792_9;

/// Below this a stereo gain is silenced.
const PAN_FLOOR: f64 = 1.0e-6;

/// A style's offset of its ranks along y, m (the style record's +0xa8). It
/// is 0 for every factory style (the converter checks it), so the library
/// does not carry it.
const STYLE_OFFSET_M: f32 = 0.0;

/// The mic spacing knob (preset 0..1) to the listeners' spacing, m.
fn spacing_curve() -> Curve {
    Curve { knots: vec![0.0, 0.5, 1.0], values: vec![0.0, 0.8, 30.0] }
}

/// The reverb mix (dB) at or below which nothing is sent.
const SEND_FLOOR_DB: f64 = -49.999;
/// The highest reverb mix the send reads, dB.
const SEND_CEILING_DB: f32 = 50.0;
/// The distances the levelling reads, m.
const DISTANCE_RANGE_M: (f32, f32) = (1.0, 50.0);

/// To an unsigned count, rounded half away (negative and NaN to 0, held at
/// the top): the original's fcvtau.
fn round_half_away(x: f64) -> u32 {
    x.round() as u32
}

/// What placing a pipe needs from its setup besides the library.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PipeSite {
    /// The pipe's nominal pitch (MIDI, tuned and detuned, without the
    /// footage): its parity (rounded half away) decides its side.
    pub pitch: f64,
    /// For an open flue (two output channels): the height of its open end
    /// above the mouth, c/(2f₀), m.
    pub open_end_m: Option<f64>,
}

/// One listening point per output channel.
pub type Point = [f32; 3];

/// A source of the ambient noises (the organ's stereo pair): where it
/// stands, its level as the original keeps it (a whole number: 0 at the
/// factory −100 dB) and its delay to each listener.
#[derive(Debug, Clone, PartialEq)]
pub struct AmbientSource {
    pub position: Point,
    pub level: u32,
    pub delays: Vec<u32>,
}

/// How the noises read into the reference division reach listener c.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NoiseTap {
    /// Samples (a whole number kept as a float, as the original does).
    pub delay: f32,
    pub dry: f32,
    pub send: f32,
}

/// Every pipe's route to the buses, and the noises'.
#[derive(Debug, Clone, PartialEq)]
pub struct Placement {
    pub listeners: Vec<Point>,
    /// `pipes[rank][index]`: the pipe's routes, `[listener][pipe channel]`.
    pub pipes: Vec<Vec<Vec<Vec<PipeOutput>>>>,
    /// `positions[rank][index][pipe channel]`.
    pub positions: Vec<Vec<Vec<Point>>>,
    /// Each division's distance to each listener, m.
    pub division_distances_m: Vec<Vec<f32>>,
    /// The ambient sources, and whether they sound (their level at or
    /// above −90 dB).
    pub ambient: Vec<AmbientSource>,
    pub ambient_on: bool,
    pub noise_taps: Vec<NoiseTap>,
    /// The delay taken off everything, samples.
    pub common_delay: u32,
    /// Per division and listener, one more than its longest delay.
    pub longest: Vec<Vec<u32>>,
}

/// Why a preset cannot be placed.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum PlacementError {
    #[error("output mode {0} has no listeners in the organ (1 and 5 only)")]
    OutputMode(u32),
    #[error("output mode {mode} has no listener {channel}")]
    Channel { mode: u32, channel: usize },
    #[error("the organ lacks {0}")]
    Data(&'static str),
    #[error("rank {rank} has {got} pipe sites for {want} pipes")]
    Sites { rank: usize, got: usize, want: usize },
    #[error("something stands {0} s of sound from a listener; the delay lines hold {MAX_DELAY_S}")]
    Far(f32),
}

/// The longest path from a pipe or a noise source to a listener, in
/// seconds of sound (about 680 m): a damaged position would otherwise size
/// a delay line by it.
const MAX_DELAY_S: f32 = 2.0;

/// The pipe channels a stop's pipes have: an open flue two (mouth and open
/// end), a stopped flue and a reed one.
pub fn pipe_channels(stop: &Stop) -> usize {
    match &stop.pipe {
        Pipe::Flue(flue) if flue.form == PipeForm::Open => 2,
        _ => 1,
    }
}

/// The organ's per-division values the placement reads.
struct Divisions<'a> {
    positions: &'a [[f32; 3]],
    widths: &'a [f32],
    gaps: &'a [f32],
    centred: &'a [bool],
}

impl<'a> Divisions<'a> {
    fn of(organ: &'a Organ) -> Result<Self, PlacementError> {
        let p = &organ.placement;
        let d = Divisions {
            positions: &p.division_positions_m,
            widths: &p.division_widths_m,
            gaps: &p.division_gaps_m,
            centred: &p.division_centred,
        };
        let n = setup::KEYBOARDS;
        if d.positions.len() < n || d.widths.len() < n || d.gaps.len() < n || d.centred.len() < n {
            return Err(PlacementError::Data("four divisions' positions, widths, gaps and flags"));
        }
        Ok(d)
    }
}

/// The pipe positions of one rank, key order: per pipe, per
/// channel.
fn rank_positions(divisions: &Divisions, rank: &Rank, channels: usize, sites: &[PipeSite]) -> Vec<Vec<Point>> {
    let d = rank.division;
    let [px, py, pz] = divisions.positions[d];
    let width = divisions.widths[d];
    let half = f64::from(width) * 0.5;
    let y = f64::from(py + STYLE_OFFSET_M);
    // The rank's two ends; x is the division's (moved by step · 0).
    let low = (y - half) as f32;
    let high = (half + y) as f32;
    let (x_low, x_high) = (px, px);
    // The pipe count less two, as an unsigned 32-bit count (a rank of one
    // pipe wraps).
    let count = (sites.len() as u32).wrapping_sub(2) as f32;
    let step = (width - divisions.gaps[d]) / count;
    let x_step = step * 0.0;
    let (mut even_x, mut even_y, mut odd_x, mut odd_y) = (x_high, high, x_low, low);
    sites
        .iter()
        .map(|site| {
            let odd = round_half_away(site.pitch) & 1 == 1;
            let (x, y) = if odd {
                let at = (odd_x, odd_y);
                odd_x += x_step;
                odd_y += step;
                at
            } else {
                let at = (even_x, even_y);
                even_x -= x_step;
                even_y -= step;
                at
            };
            let mut points = vec![[x, y, pz]];
            if channels == 2 {
                let height = site.open_end_m.unwrap_or(0.0);
                points.push([x, y, (height + f64::from(pz)) as f32]);
            }
            points
        })
        .collect()
}

/// The listening points of output `mode`, then their y is set apart by the
/// preset's mic spacing.
fn listeners(organ: &Organ, preset: &OrganPreset, channels: usize) -> Result<Vec<Point>, PlacementError> {
    let mode = preset.output.mode;
    let most = match mode {
        1 => 2,
        5 => 8,
        _ => return Err(PlacementError::OutputMode(mode)),
    };
    if channels > most {
        return Err(PlacementError::Channel { mode, channel: most });
    }
    let points = &organ.placement.listening_points_m;
    if points.len() < 2 {
        return Err(PlacementError::Data("the two listening points"));
    }
    let half = spacing_curve().at_divided(preset.output.mic_spacing, Boundary::Clamp) * 0.5;
    Ok((0..channels)
        .map(|c| {
            let mut p = points[c % 2];
            p[1] = if half == 0.0 {
                0.0
            } else if c % 2 == 0 {
                -half
            } else {
                half
            };
            p
        })
        .collect())
}

/// |a − b|, summed as the original sums it.
fn distance(a: Point, b: Point) -> f32 {
    let (dx, dy, dz) = (a[0] - b[0], a[1] - b[1], a[2] - b[2]);
    (dx * dx + dy * dy + dz * dz).sqrt()
}

/// The stereo pair of each division: (first, second), the first the
/// listener whose parity differs from the pipe's key's.
fn pan_gains(organ: &Organ, preset: &OrganPreset) -> Result<Vec<(f32, f32)>, PlacementError> {
    let weights = &organ.placement.division_pan_weights;
    if weights.len() < setup::KEYBOARDS {
        return Err(PlacementError::Data("four division weights"));
    }
    let width = preset.output.stereo_width.max(0.0).min(1.0);
    Ok(weights[..setup::KEYBOARDS]
        .iter()
        .map(|&w| {
            let w = if w < 0.0 {
                0.0
            } else if w <= 1.0 {
                w
            } else {
                1.0
            };
            let exponent = (f64::from(w.ln()) / -std::f64::consts::LN_2) as f32;
            let p = (width.powf(exponent) + 1.0) * 0.5;
            let (sin, cos) = (std::f64::consts::PI * f64::from(p) * 0.5).sin_cos();
            let first = (sin * f64::from(p)).sqrt() as f32 * PAN_GAIN;
            let second = (cos * f64::from(1.0 - p)).sqrt() as f32 * PAN_GAIN;
            let second = if PAN_FLOOR > f64::from(second) { 0.0 } else { second };
            (first, second)
        })
        .collect())
}

/// fs·distance/c, and the same rounded half away.
fn delay(sample_rate: f32, distance: f32) -> (f32, u32) {
    let samples = (sample_rate * distance) / AIR.sound_speed;
    (samples, round_half_away(f64::from(samples)))
}

/// The running shortest delay: `samples` rounded replaces it when smaller.
fn shorter(shortest: &mut u32, samples: f32, rounded: u32) {
    if samples.round() < *shortest as f32 {
        *shortest = rounded;
    }
}

/// The dry and send shares at reference distance `a` and the rank's
/// distance `b` (both held to 1..50 m) for send level `level` (0: no
/// send): the share x sent grows with √a; a cubic restores the loudness.
fn dry_send(a: f32, b: f32, level: f32) -> (f32, f32) {
    let hold = |v: f32| {
        let v = if v < DISTANCE_RANGE_M.0 { DISTANCE_RANGE_M.0 } else { v };
        if v > DISTANCE_RANGE_M.1 { DISTANCE_RANGE_M.1 } else { v }
    };
    let (a, b) = (hold(a), hold(b));
    let r = 1.0 / a.sqrt().abs();
    let x = level * ((1.0 - r) / r);
    let x = x / (x + 1.0);
    let kept = 1.0 - x;
    let xd = f64::from(x);
    let cubic = ((xd * 0.65) * xd).mul_add(xd, (xd * -0.6) * xd);
    let loudness = (1.0 / (xd.mul_add(-0.8, cubic) + 1.0)) as f32;
    ((a / b).sqrt().abs() * (kept * loudness), x * loudness)
}

/// The send level of a rank: 10^(mix/20) of the preset's and the slot's
/// reverb mix together (1 at 0 dB), 0 when either is at the floor or the
/// reverb is off.
fn send_level(preset: &OrganPreset, slot_mix_db: f32) -> f32 {
    let preset_mix = preset.reverb.mix_db;
    if f64::from(preset_mix) <= SEND_FLOOR_DB || f64::from(slot_mix_db) <= SEND_FLOOR_DB {
        return 0.0;
    }
    let total = preset_mix + slot_mix_db;
    if f64::from(total) <= SEND_FLOOR_DB || !preset.reverb.on {
        return 0.0;
    }
    let total = total.min(SEND_CEILING_DB);
    db_to_gain(total)
}

impl Placement {
    /// Places every pipe of `ranks` (in their order, keys ascending, one
    /// site per pipe) for `channels` output channels at `sample_rate`.
    pub fn new(
        organ: &Organ,
        preset: &OrganPreset,
        ranks: &[Rank],
        sites: &[Vec<PipeSite>],
        sample_rate: f32,
        channels: usize,
    ) -> Result<Self, PlacementError> {
        let divisions = Divisions::of(organ)?;
        let listeners = listeners(organ, preset, channels)?;
        // Positions.
        let mut positions = Vec::with_capacity(ranks.len());
        for (r, rank) in ranks.iter().enumerate() {
            let rank_sites = sites.get(r).map_or(&[][..], Vec::as_slice);
            if rank_sites.len() != rank.len() {
                return Err(PlacementError::Sites { rank: r, got: rank_sites.len(), want: rank.len() });
            }
            positions.push(rank_positions(&divisions, rank, pipe_channels(&organ.stops[rank.stop]), rank_sites));
        }
        // Each division's reference point and its distances.
        let division_distances_m: Vec<Vec<f32>> = (0..setup::KEYBOARDS)
            .map(|d| {
                let mut p = divisions.positions[d];
                if !divisions.centred[d] {
                    p[1] = f64::from(divisions.widths[d]).mul_add(0.5, f64::from(p[1])) as f32;
                }
                listeners.iter().map(|&l| distance(p, l)).collect()
            })
            .collect();
        let pans = pan_gains(organ, preset)?;
        // Pipe delays and stereo gains, and the shortest delay.
        let mut shortest = u32::MAX;
        let mut delays: Vec<Vec<Vec<Vec<u32>>>> = Vec::with_capacity(ranks.len());
        for rank_positions in &positions {
            let mut rank_delays = Vec::with_capacity(rank_positions.len());
            for points in rank_positions {
                let mut pipe = Vec::with_capacity(channels);
                for &l in &listeners {
                    let mut per_channel = Vec::with_capacity(points.len());
                    for &p in points {
                        let (samples, rounded) = delay(sample_rate, distance(l, p));
                        shorter(&mut shortest, samples, rounded);
                        per_channel.push(rounded);
                    }
                    pipe.push(per_channel);
                }
                rank_delays.push(pipe);
            }
            delays.push(rank_delays);
        }
        // The ambient sources, then their delays.
        let level_db = organ.placement.ambient_source_level_db;
        let ambient_level = db_to_gain(level_db) as u32;
        let mut ambient: Vec<AmbientSource> = organ
            .placement
            .ambient_source_positions_m
            .iter()
            .map(|&position| AmbientSource {
                position,
                level: ambient_level,
                delays: listeners
                    .iter()
                    .map(|&l| {
                        let (samples, rounded) = delay(sample_rate, distance(l, position));
                        shorter(&mut shortest, samples, rounded);
                        rounded
                    })
                    .collect(),
            })
            .collect();
        // The noise division's delay, kept as a rounded float.
        let mut noise_delays: Vec<f32> = division_distances_m[REFERENCE_DIVISION]
            .iter()
            .map(|&dist| {
                let (samples, rounded) = delay(sample_rate, dist);
                shorter(&mut shortest, samples, rounded);
                samples.round()
            })
            .collect();
        // Nothing placed has no shortest delay to take off.
        if shortest == u32::MAX {
            shortest = 0;
        }
        let farthest = delays.iter().flatten().flatten().flatten().copied();
        let farthest = farthest.chain(ambient.iter().flat_map(|a| a.delays.iter().copied())).max().unwrap_or(0);
        let farthest = (farthest as f32).max(noise_delays.iter().copied().fold(0.0, f32::max));
        if !(farthest <= MAX_DELAY_S * sample_rate) {
            return Err(PlacementError::Far(farthest / sample_rate));
        }
        // Take the shortest off everything; the longest per division and
        // listener sizes its line.
        let mut longest = vec![vec![0u32; channels]; setup::KEYBOARDS];
        for (rank, rank_delays) in ranks.iter().zip(delays.iter_mut()) {
            for pipe in rank_delays.iter_mut() {
                for (c, per_channel) in pipe.iter_mut().enumerate() {
                    for d in per_channel.iter_mut() {
                        *d = d.wrapping_sub(shortest);
                        longest[rank.division][c] = longest[rank.division][c].max(*d);
                    }
                }
            }
        }
        for c in 0..channels {
            for source in &mut ambient {
                source.delays[c] = source.delays[c].wrapping_sub(shortest);
                longest[REFERENCE_DIVISION][c] = longest[REFERENCE_DIVISION][c].max(source.delays[c]);
            }
            noise_delays[c] -= shortest as f32;
            if noise_delays[c] > longest[REFERENCE_DIVISION][c] as f32 {
                longest[REFERENCE_DIVISION][c] = noise_delays[c] as u32;
            }
        }
        for per_division in &mut longest {
            for l in per_division.iter_mut() {
                *l = l.wrapping_add(1);
            }
        }
        // Levelling and the reverb send.
        let reference = &division_distances_m[REFERENCE_DIVISION];
        let mut pipes = Vec::with_capacity(ranks.len());
        for (rank, rank_delays) in ranks.iter().zip(&delays) {
            let level = send_level(preset, setup::slot(preset, rank).reverb_mix_db);
            let (first, second) = pans[rank.division];
            let rank_pipes = rank_delays
                .iter()
                .zip(rank.keys())
                .map(|(pipe, key)| {
                    pipe.iter()
                        .enumerate()
                        .map(|(c, per_channel)| {
                            let pan = if (key ^ c as u32) & 1 == 1 { first } else { second };
                            let (dry, send) = dry_send(reference[c], division_distances_m[rank.division][c], level);
                            per_channel
                                .iter()
                                // The send's own gain is 1 before the share.
                                .map(|&delay| PipeOutput { delay, dry: dry * pan, send })
                                .collect()
                        })
                        .collect()
                })
                .collect();
            pipes.push(rank_pipes);
        }
        let noise_level = noise_send_level(preset);
        let noise_taps = noise_delays
            .iter()
            .zip(reference)
            .map(|(&delay, &a)| {
                let (dry, send) = dry_send(a, a, noise_level);
                NoiseTap { delay, dry, send }
            })
            .collect();
        Ok(Placement {
            listeners,
            pipes,
            positions,
            division_distances_m,
            ambient_on: f64::from(level_db) >= -90.0,
            ambient,
            noise_taps,
            common_delay: shortest,
            longest,
        })
    }

    /// The routes of rank `rank`'s pipe for `key`, `[listener][pipe
    /// channel]`, as [`super::pipes::BuiltPipe::outputs`] holds them.
    pub fn outputs(&self, ranks: &[Rank], rank: usize, key: u32) -> Option<&[Vec<PipeOutput>]> {
        let index = ranks.get(rank)?.index(key)?;
        self.pipes.get(rank)?.get(index).map(Vec::as_slice)
    }
}

/// The noises' send level: the preset's reverb mix alone, not held to
/// 50 dB.
fn noise_send_level(preset: &OrganPreset) -> f32 {
    let mix = preset.reverb.mix_db;
    if f64::from(mix) <= SEND_FLOOR_DB || !preset.reverb.on { 0.0 } else { db_to_gain(mix) }
}

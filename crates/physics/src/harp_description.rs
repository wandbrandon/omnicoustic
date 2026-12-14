//! The description of the sympathetic-string / soundboard network
//! ([`crate::soundboard::HarpDescription`]) built from the note records and
//! the model's harp block.
//!
//! A protected value is compared with component and mode counts; it is
//! taken as 0.
use crate::soundboard::HarpDescription;
use dsp::math::db_to_gain;

/// One note record as the builder reads it.
#[derive(Debug, Clone, PartialEq)]
pub struct HarpKey {
    /// Tuned pitch.
    pub pitch: f32,
    /// Frequencies and damping (1/s), row-major `rows x components`.
    pub components: usize,
    pub rows: usize,
    pub frequency: Vec<f32>,
    pub damping: Vec<f32>,
    /// Damping time (s), and whether the key has a damper.
    pub damping_time: f32,
    pub has_damper: bool,
}

/// Model, preset and configuration inputs.
pub struct HarpInputs<'a> {
    /// 1-based rows each key contributes.
    pub rows: &'a [u32],
    /// Band, norm, spread and spread cap.
    pub band: f32,
    pub norm: f32,
    pub spread: f32,
    pub spread_cap: f32,
    /// Soundboard copy range and scale.
    pub copy_lo: f32,
    pub copy_hi: f32,
    pub copy_scale: f32,
    /// Level of the copies before normalisation.
    pub copy_level: f32,
    /// Frequency jitter and random phase scale (each 0 unless the model's
    /// variation flag is set).
    pub jitter: f32,
    pub phase_scale: f32,
    /// Rate step and amplitude scale.
    pub rate_step: f32,
    pub amplitude_scale: f32,
    /// Update interval in frames and the internal sample rate.
    pub update_frames: u32,
    pub sample_rate: f32,
    /// Instrument type 6 or 7 (guitar).
    pub is_guitar: bool,
    /// Curves over frequency: the damped and free rate factors (two
    /// components, by mode group), the copy level, the level in dB of
    /// group 0, group 1 and the copies, the preset's Resonance Duration and
    /// Equalizer (dB).
    pub rate_curve_damped: &'a dyn Fn(f32) -> [f32; 2],
    pub rate_curve_free: &'a dyn Fn(f32) -> [f32; 2],
    pub copy_curve: &'a dyn Fn(f32) -> f32,
    pub level_group0: &'a dyn Fn(f32) -> f32,
    pub level_group1: &'a dyn Fn(f32) -> f32,
    pub level_copies: &'a dyn Fn(f32) -> f32,
    pub duration: &'a dyn Fn(f32) -> f32,
    pub equalizer: &'a dyn Fn(f32) -> f32,
    /// Curves over pitch: entries per string, string-to-mode weight and
    /// string level.
    pub entries: &'a dyn Fn(f32) -> f32,
    pub weight: &'a dyn Fn(f32) -> f32,
    pub string_level: &'a dyn Fn(f32) -> f32,
}

impl<'a> std::fmt::Debug for HarpInputs<'a> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HarpInputs").finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum Error {
    /// A description the harp cannot be built from, and how.
    #[error("harp description: {0}")]
    Invalid(&'static str),
}

const NO_STRING: u32 = 0xffc0_0000; // -NAN marker of the copies

/// Each value (sorted ascending first) is
/// matched to the nearest position (the scan only moves forward through
/// `order`, the positions sorted ascending, with the source's neighbour
/// correction for slots already taken); returns the matched slots in
/// ascending slot order.
pub fn nearest_slots(values: &[f32], positions: &[f32], order: &[usize]) -> Vec<u32> {
    let mut list = values.to_vec();
    list.sort_by(f32::total_cmp);
    let np = positions.len();
    let mut counts = vec![0u32; np];
    let mut j = 0usize;
    for i in 0..list.len() {
        if np <= j + 1 {
            break;
        }
        let x = list[i];
        while j + 1 < np && !((x - positions[order[j]]).abs() < (x - positions[order[j + 1]]).abs()) {
            j += 1;
        }
        let mut r = order[j];
        if counts[r] != 0 && i != 0 && j != 0 && i + 1 < list.len() && j + 1 < np {
            let (prev, next, xp) = (order[j - 1], order[j + 1], list[i - 1]);
            let prev_to_prev = (xp - positions[prev]).abs();
            let x_to_slot = (x - positions[r]).abs();
            let prev_to_slot = (xp - positions[r]).abs();
            let x_to_next = (x - positions[next]).abs();
            if x_to_next + prev_to_slot < x_to_slot + prev_to_prev {
                if x_to_next <= x_to_slot + x_to_slot {
                    r = next;
                }
            } else if prev_to_prev <= prev_to_slot + prev_to_slot {
                r = prev;
            }
        }
        counts[r] += 1;
    }
    (0..np).filter(|&r| counts[r] != 0).map(|r| r as u32).collect()
}

/// `[a0, b0, a1, b1, ...]` -> `[a0, a1, ..., b0, b1, ...]`.
fn deinterleave(v: &mut [f32]) -> Result<(), Error> {
    if !v.len().is_multiple_of(2) {
        return Err(Error::Invalid("an interleaved list of odd length"));
    }
    let half = v.len() / 2;
    let src = v.to_vec();
    for k in 0..half {
        v[k] = src[2 * k];
        v[half + k] = src[2 * k + 1];
    }
    Ok(())
}

/// The network's modes before their levels, in parallel lists.
#[derive(Default)]
struct ModeList {
    freq: Vec<f32>,
    /// Decay rates with the damper down (a) and up (b).
    rate_a: Vec<f32>,
    rate_b: Vec<f32>,
    /// 0 a damped string's mode or a copy from the copy range, 1 a free
    /// string's mode, 2 a copy from above the range.
    group: Vec<u8>,
    /// The key a mode belongs to, or [`NO_STRING`].
    owner: Vec<u32>,
}

/// The strings of the network, one entry per key.
struct StringList {
    value: Vec<f32>,
    modes: Vec<Vec<u32>>,
    entries: Vec<u32>,
    level: Vec<f32>,
    weights: Vec<Vec<f32>>,
}

/// Builds the description: the keys' modes and their copies with their decay
/// rates, the strings matched to the modes, the amplitudes, the random phases,
/// and the jittered frequencies with their rotations.
///
/// # Errors
///
/// [`Error::Invalid`] when the copy range ends before it starts, a key's rows are an
/// interleaved list of odd length, a key has no finite smallest damping, a key has strings
/// matched but no rows, a mode's group is not 0 or 1, or a mode's frequency is not above 0.
pub fn describe(keys: &[HarpKey], h: &HarpInputs<'_>) -> Result<HarpDescription, Error> {
    let rate = h.sample_rate;
    let band = ((rate as f64 * 0.9 * 0.5) as f32).min(h.band);
    let rate_cap = rate * 0.25;
    let mut modes = key_modes(keys, h.rows, band, rate_cap)?;
    if h.copy_hi < h.copy_lo {
        return Err(Error::Invalid("the copy range ends before it starts"));
    }
    let n0 = modes.freq.len();
    add_copies(&mut modes, h);
    let group2_start = n0 + modes.freq[n0..].iter().zip(&modes.group[n0..]).filter(|(_, g)| **g == 0).count();
    shape_rates(&mut modes, n0, h, rate_cap);
    // libc++ std::sort, so modes of equal frequency (a
    // string's and its neighbour's) keep its order, which picks the mode
    // a string is matched to below.
    let mut order: Vec<usize> = (0..modes.freq.len()).collect();
    dsp::numeric::sort::libcxx_sort(&mut order, |a, b| modes.freq[a] < modes.freq[b]);
    let strings = connect_strings(keys, h, &modes, &order, band, n0)?;
    let mut mode_string_count = vec![0u32; modes.freq.len()];
    for s in &strings.modes {
        for &m in s {
            mode_string_count[m as usize] += 1;
        }
    }
    let mut amplitude: Vec<f32> =
        (0..modes.freq.len()).map(|m| if m < n0 { mode_string_count[m] as f32 } else { h.copy_level }).collect();
    normalise_and_spread(&mut amplitude, h);
    apply_mode_levels(&mut amplitude, &modes, n0, h)?;
    let phase = random_phases(modes.freq.len(), h.phase_scale);
    let mut mode_strings: Vec<Vec<(u32, f32)>> = vec![Vec::new(); modes.freq.len()];
    for (i, s) in strings.modes.iter().enumerate() {
        for (k, &m) in s.iter().enumerate() {
            mode_strings[m as usize].push((i as u32, strings.weights[i][k]));
        }
    }
    let sin_cos = jitter_and_rotate(&mut modes.freq, h.jitter, rate)?;
    Ok(HarpDescription {
        freq: modes.freq,
        amplitude,
        phase,
        rate_a: modes.rate_a,
        rate_b: modes.rate_b,
        sin_cos,
        group: modes.group,
        string_value: strings.value,
        string_modes: strings.modes,
        mode_strings,
        string_level: strings.level,
        string_entries: strings.entries,
        mode_string_count,
        string_mode_count: n0,
        group2_start,
        update_frames: h.update_frames,
        sample_rate: rate,
        rate_step: h.rate_step,
        amplitude_scale: h.amplitude_scale,
        is_guitar: h.is_guitar,
    })
}

/// Each key's modes: the audible frequencies of its chosen rows, with the
/// damped rate r_a = min(s·d, cap) and the free rate r_b = d, where s is the
/// key's [`damper_scale`].
fn key_modes(keys: &[HarpKey], rows: &[u32], band: f32, rate_cap: f32) -> Result<ModeList, Error> {
    let mut modes = ModeList::default();
    for (i, k) in keys.iter().enumerate() {
        if k.components == 0 || k.rows == 0 {
            continue;
        }
        let (fs, ds, dmin) = key_row_modes(k, rows, band)?;
        if fs.is_empty() {
            continue;
        }
        if !(dmin < 1e10) {
            return Err(Error::Invalid("a key whose modes have no finite smallest damping"));
        }
        let scale = damper_scale(k, dmin);
        for u in 0..ds.len() {
            if 0.0 < fs[u] && 0.0 < scale && 0.0 < ds[u] && ds[u] <= rate_cap {
                modes.rate_a.push((ds[u] * scale).min(rate_cap));
                modes.rate_b.push(ds[u]);
                modes.freq.push(fs[u]);
                modes.group.push(if k.has_damper { 0 } else { 1 });
                modes.owner.push(i as u32);
            }
        }
    }
    Ok(modes)
}

/// The frequencies and damping of a key's chosen rows, 10 Hz up to the band
/// (components grouped: all of the first, then the second), and the smallest
/// damping among them. With three components a mode is the pair's mean
/// frequency, (f₀ + f₁)/2 and (f₁ + f₂)/2.
fn key_row_modes(k: &HarpKey, rows: &[u32], band: f32) -> Result<(Vec<f32>, Vec<f32>, f32), Error> {
    let n = k.components;
    let f = |r: usize, c: usize| k.frequency[r * n + c];
    let d = |r: usize, c: usize| k.damping[r * n + c];
    let (mut fs, mut ds) = (Vec::new(), Vec::new());
    let mut dmin = 1e10f32;
    for &row in rows {
        let r = row as usize;
        if r == 0 || k.rows < r {
            break;
        }
        let r = r - 1;
        let f0 = f(r, 0);
        if !(f0 < band && 10.0 <= f0) {
            continue;
        }
        let cand = match n {
            1 => {
                fs.push(f0);
                ds.push(d(r, 0));
                d(r, 0)
            }
            2 => {
                fs.extend([f0, f(r, 1)]);
                ds.extend([d(r, 0), d(r, 1)]);
                d(r, 1)
            }
            _ => {
                fs.extend([(f(r, 1) + f0) * 0.5, (f(r, 2) + f(r, 1)) * 0.5]);
                ds.extend([d(r, 1), d(r, 2)]);
                ((d(r, 2) + d(r, 1)) as f64 * 0.5) as f32
            }
        };
        dmin = if dmin <= cand { dmin } else { cand };
    }
    if 1 < n {
        deinterleave(&mut fs)?;
        deinterleave(&mut ds)?;
    }
    Ok((fs, ds, dmin))
}

/// The factor that makes a damped key's slowest mode lose 90 dB in the damping
/// time T: exp(−s·d_min·T) = 10^(−90/20), so s = 90 ln 10/(20·T·d_min).
/// 1 without a damper.
fn damper_scale(k: &HarpKey, dmin: f32) -> f32 {
    let mut scale = 1.0f32;
    if k.has_damper && 1e-10 < k.damping_time as f64 && 1e-10 < dmin as f64 {
        scale = (207.232_658_369_464_13 / (k.damping_time * 20.0 * dmin) as f64) as f32;
    }
    scale
}

/// The soundboard's copies of the string modes: f′ = α·f, both rates
/// C(f′)·r_b. Group 0 from the copy range, group 2 from above it.
fn add_copies(modes: &mut ModeList, h: &HarpInputs<'_>) {
    let n0 = modes.freq.len();
    for (lo, hi, g) in [(h.copy_lo, h.copy_hi, 0u8), (h.copy_hi, 1e10, 2u8)] {
        for u in 0..n0 {
            let f = modes.freq[u];
            if lo < f && f <= hi {
                let nf = f * h.copy_scale;
                let c = (h.copy_curve)(nf);
                modes.freq.push(nf);
                modes.rate_a.push(c * modes.rate_b[u]);
                modes.rate_b.push(c * modes.rate_b[u]);
                modes.group.push(g);
                modes.owner.push(NO_STRING);
            }
        }
    }
}

/// The rates over frequency: the string modes by their group's curves, every
/// mode by 1/duration(f), then the cap.
fn shape_rates(modes: &mut ModeList, n0: usize, h: &HarpInputs<'_>, rate_cap: f32) {
    let ModeList { freq, rate_a, rate_b, group, .. } = modes;
    for u in 0..n0 {
        let c = if group[u] == 0 { (h.rate_curve_damped)(freq[u]) } else { (h.rate_curve_free)(freq[u]) };
        rate_a[u] *= c[0];
        rate_b[u] *= c[1];
    }
    for u in 0..freq.len() {
        let x = 1.0 / (h.duration)(freq[u]);
        rate_a[u] *= x;
        rate_b[u] *= x;
    }
    for u in 0..freq.len() {
        rate_a[u] = rate_a[u].min(rate_cap);
        rate_b[u] = rate_b[u].min(rate_cap);
    }
}

/// Each string's modes: its partials below the band matched to the nearest
/// string modes, own modes first, with the string-to-mode weight
/// w = min(w₀·f_k/f_m, 1).
fn connect_strings(
    keys: &[HarpKey],
    h: &HarpInputs<'_>,
    modes: &ModeList,
    order: &[usize],
    band: f32,
    n0: usize,
) -> Result<StringList, Error> {
    let ns = keys.len();
    let mut strings = StringList {
        value: vec![0f32; ns],
        modes: vec![Vec::new(); ns],
        entries: vec![0u32; ns],
        level: vec![0f32; ns],
        weights: vec![Vec::new(); ns],
    };
    let freq = &modes.freq;
    for (i, k) in keys.iter().enumerate() {
        strings.value[i] = k.pitch;
        let n = k.components;
        if n == 0 {
            continue;
        }
        let mut matched = nearest_slots(&string_partials(k, band), freq, order);
        while matched.last().is_some_and(|&m| n0 <= m as usize) {
            matched.pop();
        }
        let own = own_modes_first(&mut matched, &modes.owner, freq, i as u32);
        let cap = ((h.entries)(k.pitch) as f64 + 0.5).floor() as i64 as u32 * (n.min(2) as u32);
        strings.entries[i] = (own as u32).min(cap);
        if !matched.is_empty() {
            if k.rows == 0 {
                return Err(Error::Invalid("a key with matched strings and no rows"));
            }
            let fk = k.frequency[0];
            let w0 = (h.weight)(k.pitch);
            strings.weights[i] = matched.iter().map(|&m| ((w0 * fk) / freq[m as usize]).min(1.0)).collect();
        }
        strings.level[i] = (h.string_level)(k.pitch).max(0.0).min(1.0);
        strings.modes[i] = matched;
    }
    Ok(strings)
}

/// A key's partials below the band, as [`key_row_modes`] counts its modes.
fn string_partials(k: &HarpKey, band: f32) -> Vec<f32> {
    let n = k.components;
    let f = |r: usize, c: usize| k.frequency[r * n + c];
    let mut list = Vec::new();
    for r in 0..k.rows {
        let f0 = f(r, 0);
        if f0 < band {
            match n {
                1 => list.push(f0),
                2 => list.extend([f0, f(r, 1)]),
                _ => list.extend([(f0 + f(r, 1)) * 0.5, (f(r, 2) + f(r, 1)) * 0.5]),
            }
        }
    }
    list
}

/// Own modes first (swap-with-last partition), each part by frequency; returns
/// how many are the string's own.
fn own_modes_first(modes: &mut [u32], owner: &[u32], freq: &[f32], string: u32) -> usize {
    let (mut own, mut end) = (0usize, modes.len());
    while own < end {
        if owner[modes[own] as usize] == string {
            own += 1;
        } else {
            modes.swap(own, end - 1);
            end -= 1;
        }
    }
    modes[..own].sort_by(|a, b| freq[*a as usize].total_cmp(&freq[*b as usize]));
    modes[own..].sort_by(|a, b| freq[*a as usize].total_cmp(&freq[*b as usize]));
    own
}

/// Σ d(x)²: from four values on, the products of
/// whole groups of four are rounded and added in order, the rest fused.
fn sum_squares(v: &[f32], d: impl Fn(f32) -> f32) -> f32 {
    let n = v.len();
    let rounded = if n >= 4 { n - n % 4 } else { 0 };
    v.iter().enumerate().fold(0f32, |s, (k, &a)| if k < rounded { s + d(a) * d(a) } else { d(a).mul_add(d(a), s) })
}

/// The amplitudes normalised to `norm/‖a‖`, then spread about their mean μ and
/// capped by their deviation σ: a ← min(μ + spread·(a − μ), μ + spread·cap·σ).
fn normalise_and_spread(amplitude: &mut [f32], h: &HarpInputs<'_>) {
    if amplitude.is_empty() {
        return;
    }
    let norm = sum_squares(amplitude, |a| a);
    if norm != 0.0 {
        let s = h.norm / norm.sqrt();
        for a in amplitude.iter_mut() {
            *a *= s;
        }
    }
    let mean = amplitude.iter().sum::<f32>() / amplitude.len() as f32;
    let var = sum_squares(amplitude, |a| a - mean) / amplitude.len() as f32;
    let cap = (h.spread * h.spread_cap).mul_add(var.sqrt(), mean);
    for a in amplitude.iter_mut() {
        let x = h.spread.mul_add(*a - mean, mean);
        *a = if cap < x { cap } else { x };
    }
}

/// The level curves over frequency, by group and then the Equalizer, in dB:
/// a ← a·10^(c/20).
fn apply_mode_levels(amplitude: &mut [f32], modes: &ModeList, n0: usize, h: &HarpInputs<'_>) -> Result<(), Error> {
    let freq = &modes.freq;
    let db = |c: f32| db_to_gain(c);
    for m in 0..freq.len() {
        let c = if m < n0 {
            match modes.group[m] {
                0 => (h.level_group0)(freq[m]),
                1 => (h.level_group1)(freq[m]),
                _ => return Err(Error::Invalid("a mode group other than 0 or 1")),
            }
        } else {
            (h.level_copies)(freq[m])
        };
        amplitude[m] *= db(c);
    }
    for m in 0..freq.len() {
        amplitude[m] *= db((h.equalizer)(freq[m]));
    }
    Ok(())
}

/// The modes' random start phases: φ = 2π·scale·(u − ½), u uniform in [0, 1).
fn random_phases(count: usize, phase_scale: f32) -> Vec<f32> {
    let mut ps = dsp::rng::Xorshift128([0x4bc, 0x66db_7c45, 0x4daf_1f9a, 0xfa4d_90cb]);
    let span = (phase_scale + phase_scale) as f64 * std::f64::consts::PI;
    Vec::from_fn(count, |_| ((ps.centred() as f64) * span) as f32)
}

/// The frequency jitter, f ← (1 + j + j·u)·f with u uniform in [0, 1), and the
/// sine and cosine of each mode's rotation ω = 2πf/rate (separate double calls).
fn jitter_and_rotate(freq: &mut [f32], jitter: f32, rate: f32) -> Result<Vec<(f32, f32)>, Error> {
    let mut js = dsp::rng::Xorshift128([0xf_14ef, 0x7ea6_ebfc, 0x49e1_7285, 0x7dc0_78da]);
    let mut sin_cos = Vec::with_capacity(freq.len());
    for f in freq.iter_mut() {
        *f *= jitter.mul_add(js.fraction(), jitter + 1.0);
        let w = ((*f + *f) as f64 * std::f64::consts::PI) / rate as f64;
        let (s, c) = w.sin_cos();
        let (s, c) = (s as f32, c as f32);
        if 1.0 <= c {
            return Err(Error::Invalid("a mode whose frequency is not above 0"));
        }
        sin_cos.push((s, c));
    }
    Ok(sin_cos)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deinterleave_groups_pairs() {
        let mut v = vec![1.0, 10.0, 2.0, 20.0];
        deinterleave(&mut v).unwrap();
        assert_eq!(v, vec![1.0, 2.0, 10.0, 20.0]);
        assert!(deinterleave(&mut [1.0]).is_err());
    }

    #[test]
    fn nearest_slots_follow_the_sorted_scan() {
        let pos = [100.0, 200.0, 300.0, 400.0];
        let order = [0, 1, 2, 3];
        assert_eq!(nearest_slots(&[210.0, 95.0, 310.0], &pos, &order), vec![0, 1, 2]);
    }

    #[test]
    fn one_key_gives_string_modes_and_copies() {
        let key = HarpKey {
            pitch: 60.0,
            components: 1,
            rows: 3,
            frequency: vec![261.6, 523.3, 785.0],
            damping: vec![1.0, 2.0, 3.0],
            damping_time: 0.7,
            has_damper: true,
        };
        let one = |_: f32| 1.0;
        let zero = |_: f32| 0.0;
        let pair = |_: f32| [1.0, 1.0];
        let h = HarpInputs {
            rows: &[1, 2, 3],
            band: 4000.0,
            norm: 0.08,
            spread: 1.0,
            spread_cap: 3.0,
            copy_lo: 500.0,
            copy_hi: 600.0,
            copy_scale: 1.0018,
            copy_level: 1.0,
            jitter: 0.0,
            phase_scale: 0.0,
            rate_step: 15.0,
            amplitude_scale: 1.0 / 48000.0,
            update_frames: 64,
            sample_rate: 48000.0,
            is_guitar: false,
            rate_curve_damped: &pair,
            rate_curve_free: &pair,
            copy_curve: &one,
            level_group0: &zero,
            level_group1: &zero,
            level_copies: &zero,
            duration: &one,
            equalizer: &zero,
            entries: &|_| 10.0,
            weight: &one,
            string_level: &zero,
        };
        let d = describe(&[key], &h).unwrap();
        // Three string modes, a group-0 copy of 523.3 (in the copy range)
        // and a group-2 copy of 785 (above it).
        assert_eq!(d.string_mode_count, 3);
        assert_eq!(d.freq.len(), 5);
        assert_eq!(d.group, vec![0, 0, 0, 0, 2]);
        assert_eq!(d.group2_start, 4);
        // Damped rate: 90 dB in 0.7 s for the slowest mode.
        assert!((d.rate_a[0] - 207.232_66 / (0.7 * 20.0)).abs() < 1e-3);
        assert_eq!(d.rate_b[0], 1.0);
        assert_eq!(d.string_modes[0].len(), 3);
        assert!(d.phase.iter().all(|p| *p == 0.0));
    }
}

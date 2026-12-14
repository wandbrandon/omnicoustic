//! Property tests of bugs the history fixed, over the effects crate's public API.
use effects::Error;
use effects::eq::{BandKind, BandSpec, EqSpec, Form, ParametricEq, Ramp};
use effects::harp_reverb::{HarpReverb, HarpReverbChannel, HarpReverbParams};
use effects::mtconvolver::{Mix, MtConvolver};
use effects::peak_limiter::{PeakLimiter, PeakLimiterConfig};
use effects::reverb_synth::design_filters;
use proptest::prelude::*;

/// Piece lengths a host may send: mostly short and odd, sometimes whole blocks.
fn piece_lengths(max: usize) -> impl Strategy<Value = Vec<usize>> {
    proptest::collection::vec(prop_oneof![4 => 1usize..max, 1 => Just(64usize), 1 => Just(max)], 1..16)
}

/// The signal cut into `lengths` (cycled), each piece through `step`; the cuts' output joined.
fn cut_through(input: &[f32], lengths: &[usize], mut step: impl FnMut(&[f32]) -> Vec<f32>) -> Vec<f32> {
    let mut out = Vec::with_capacity(input.len());
    let (mut at, mut i) = (0, 0);
    while at < input.len() {
        let n = lengths[i % lengths.len()].min(input.len() - at);
        out.extend(step(&input[at..at + n]));
        at += n;
        i += 1;
    }
    out
}

fn noise(len: usize, seed: u32, level: f32) -> Vec<f32> {
    let mut state = seed | 1;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            (state as f32 / u32::MAX as f32 * 2.0 - 1.0) * level
        })
        .collect()
}

proptest! {
    /// e4d3557: the peak limiter limits every frame, so blocks of any length give what 64-frame blocks give.
    #[test]
    fn the_limiter_gives_the_same_for_any_block_lengths(
        lengths in piece_lengths(600),
        threshold in -24.0f32..0.0,
        seed in any::<u32>(),
        level in 0.1f32..3.0,
    ) {
        let config = PeakLimiterConfig::from_preset(48_000.0, 1, 1, 1.0, threshold, 0.0, -90.0, 2);
        let input = noise(3000, seed, level);
        let render = |lengths: &[usize]| {
            let mut limiter = PeakLimiter::new(config);
            cut_through(&input, lengths, |piece| {
                let mut block = vec![piece.to_vec()];
                limiter.process(&mut block);
                block.remove(0)
            })
        };
        prop_assert_eq!(render(&[64]), render(&lengths));
    }

    /// 605a825: the equalizer takes pieces of any length (no multiple-of-8 assert) and plays what whole blocks play, to the forms' rounding.
    #[test]
    fn the_equalizer_takes_pieces_of_any_length(
        lengths in piece_lengths(130),
        freq in 100.0f32..8000.0,
        gain_db in -12.0f32..12.0,
        q in 0.5f32..4.0,
        seed in any::<u32>(),
    ) {
        let make = |form| {
            let mut eq = ParametricEq::with_form(48_000.0, 1, form);
            let spec = EqSpec {
                master_gain: 0.8,
                bands: vec![
                    BandSpec::new(BandKind::Peak, freq, gain_db, q),
                    BandSpec::new(BandKind::HighShelf, 5000.0, -gain_db, 0.7),
                    BandSpec::new(BandKind::LowPass, 12_000.0, 0.0, 0.7),
                ],
                zero_gain_without_gain_control: false,
            };
            eq.configure(48_000.0, 1, &spec, Ramp::Jump);
            eq
        };
        let input = noise(2048, seed, 0.5);
        let render = |form, lengths: &[usize]| {
            let mut eq = make(form);
            cut_through(&input, lengths, |piece| {
                let mut block = vec![piece.to_vec()];
                eq.process(&mut block);
                block.remove(0)
            })
        };
        let whole = render(Form::Blocks, &[2048]);
        let cut = render(Form::Blocks, &lengths);
        let sequential = render(Form::Sequential, &lengths);
        for ((w, c), s) in whole.iter().zip(&cut).zip(&sequential) {
            prop_assert!((w - c).abs() <= 2e-4 * (1.0 + w.abs()), "blocks cut {c} against whole {w}");
            prop_assert!((w - s).abs() <= 2e-4 * (1.0 + w.abs()), "sequential cut {s} against whole {w}");
        }
    }

    /// 5cfe775: the convolver takes calls of any length (it indexed whole 64-sample blocks and panicked) and gives what 64-sample calls give.
    #[test]
    fn the_convolver_takes_calls_of_any_length(
        lengths in piece_lengths(300),
        taps in 1usize..1400,
        gain in 0.1f32..1.0,
        seed in any::<u32>(),
    ) {
        let impulse = noise(taps, seed ^ 0x9e37, 0.05);
        let input = noise(2500, seed, 1.0);
        let route = [(0usize, 0usize, 0usize, gain)];
        let run = |lengths: &[usize], mix: Mix| {
            let mut convolver = MtConvolver::new(64, std::slice::from_ref(&impulse), &route, 1, 1)
                .expect("a block of 64 and an impulse");
            cut_through(&input, lengths, |piece| {
                let mut out = vec![0.0f32; piece.len()];
                convolver.process(&[piece], &mut [&mut out], mix);
                out
            })
        };
        let whole = run(&[64], Mix::Replace);
        let cut = run(&lengths, Mix::Replace);
        for (t, (w, c)) in whole.iter().zip(&cut).enumerate() {
            prop_assert!((w - c).abs() <= 2e-4, "t {t}: {c} against {w}");
        }
        // And what it computes is the convolution.
        for t in (0..input.len()).step_by(211) {
            let direct: f64 =
                (0..taps.min(t + 1)).map(|k| impulse[k] as f64 * input[t - k] as f64).sum::<f64>() * gain as f64;
            prop_assert!((cut[t] as f64 - direct).abs() <= 1e-3, "t {t}: {} against {direct}", cut[t]);
        }
    }
}

fn reverb_params(rate: f32, combs: Vec<f32>, predelay: f32, allpass_delays: Vec<f32>) -> HarpReverbParams {
    HarpReverbParams {
        sample_rate: rate,
        decay_time: 6.0,
        allpass_gains: vec![0.7; allpass_delays.len()],
        allpass_delays,
        fir_taps_44k: 12,
        cutoff: 3600.0,
        channels: vec![HarpReverbChannel { comb_delays: combs, predelay }],
    }
}

/// The delay in samples the reverb rounds a time up to.
fn samples(rate: f32, seconds: f32) -> usize {
    ((rate * seconds).ceil() as i64).max(1) as usize
}

proptest! {
    /// e4d3557: the harp reverb takes every sample of a block of any length, so pieces of any length give what 64-sample blocks give.
    #[test]
    fn the_harp_reverb_gives_the_same_for_any_block_lengths(
        lengths in piece_lengths(64),
        seed in any::<u32>(),
        gains in (0.0f32..=1.0, 0.0f32..=1.0),
    ) {
        let params = reverb_params(48_000.0, vec![0.0095, 0.0101, 0.0107], 0.0315, vec![0.0055, 0.00695]);
        let input = noise(3000, seed, 0.5);
        let render = |lengths: &[usize]| {
            let mut reverb = HarpReverb::new(&params, 64).expect("lines of 264 samples and more");
            reverb.process(&[0.0; 64], gains, 64, &mut [&mut [0.0f32; 64][..]]);
            cut_through(&input, lengths, |piece| {
                let mut out = vec![0.0f32; piece.len()];
                reverb.process(piece, gains, piece.len(), &mut [&mut out[..]]);
                out
            })
        };
        let (whole, cut) = (render(&[64]), render(&lengths));
        for (t, (a, b)) in whole.iter().zip(&cut).enumerate() {
            prop_assert!(a.is_finite() && b.is_finite());
            prop_assert!((a - b).abs() <= 1e-5 * (1.0 + a.abs()), "t {t}: {a} against {b}");
        }
    }

    /// 0f75fe0: a harp reverb is refused (not panicked on later) when a block is longer than its shortest line or than the maximum;
    /// one that is built takes a block of that length.
    #[test]
    fn a_harp_reverb_refuses_blocks_its_lines_cannot_hold(
        rate in prop_oneof![Just(44_100.0f32), Just(48_000.0), Just(96_000.0)],
        combs in proptest::collection::vec(0.0005f32..0.04, 1..5),
        predelay in 0.0005f32..0.05,
        allpasses in proptest::collection::vec(0.0005f32..0.01, 0..3),
        block in prop_oneof![1usize..200, 1000usize..1100, Just(4096)],
    ) {
        let params = reverb_params(rate, combs.clone(), predelay, allpasses.clone());
        let shortest = combs
            .iter()
            .chain(&allpasses)
            .chain([&predelay])
            .map(|&seconds| samples(rate, seconds))
            .min()
            .expect("at least one comb");
        match HarpReverb::new(&params, block) {
            Ok(mut reverb) => {
                prop_assert!(block <= shortest && block <= 1024, "built for {block} with a line of {shortest}");
                let mut out = vec![0.0f32; block];
                reverb.process(&vec![0.5f32; block], (1.0, 1.0), block, &mut [&mut out[..]]);
                prop_assert!(out.iter().all(|v| v.is_finite()));
            }
            Err(Error::HarpReverbShortLine { line, block: refused }) => {
                prop_assert_eq!(refused, block);
                prop_assert_eq!(line, shortest);
                prop_assert!(block > shortest || block > 1024);
            }
            Err(other) => prop_assert!(false, "unexpected {other:?}"),
        }
    }

    /// 0f75fe0: the settings the reverb cannot build from are errors, never panics.
    #[test]
    fn a_harp_reverb_refuses_malformed_settings(
        channels in 0usize..4,
        gains in 0usize..3,
        delays in 0usize..3,
        combs in 0usize..3,
    ) {
        let channel = HarpReverbChannel { comb_delays: vec![0.01; combs], predelay: 0.03 };
        let params = HarpReverbParams {
            sample_rate: 48_000.0,
            decay_time: 6.0,
            allpass_gains: vec![0.7; gains],
            allpass_delays: vec![0.005; delays],
            fir_taps_44k: 12,
            cutoff: 3600.0,
            channels: vec![channel; channels],
        };
        let built = HarpReverb::new(&params, 64);
        if channels == 0 || channels > 2 {
            prop_assert!(matches!(built, Err(Error::HarpReverbChannels(n)) if n == channels));
        } else if gains != delays {
            prop_assert!(matches!(built, Err(Error::HarpReverbAllpasses)));
        } else if combs == 0 {
            prop_assert!(matches!(built, Err(Error::HarpReverbNoCombs)));
        } else {
            prop_assert!(built.is_ok());
        }
    }

    /// 7ba522d: a filter design answers a grid of two or more frequencies with a filter per spectrum, and otherwise refuses it.
    #[test]
    fn a_filter_design_refuses_what_it_cannot_use(
        grid_len in 0usize..7,
        order in 2usize..12,
        spectra in proptest::collection::vec(0usize..9, 0..3),
    ) {
        let grid: Vec<f32> = (0..grid_len).map(|i| i as f32 * 24_000.0 / (grid_len.max(2) - 1) as f32).collect();
        let spectra: Vec<Vec<f32>> = spectra.iter().map(|&n| vec![1.0; n]).collect();
        let result = design_filters(48_000.0, order, &grid, &spectra);
        if grid_len < 2 {
            prop_assert_eq!(result, Err(Error::FilterGrid(grid_len)));
        } else if let Some(short) = spectra.iter().find(|s| s.len() < grid_len) {
            prop_assert_eq!(result, Err(Error::SpectrumLength { spectrum: short.len(), grid: grid_len }));
        } else {
            let filters = result.expect("a grid and spectra that agree");
            prop_assert_eq!(filters.len(), spectra.len());
        }
    }
}

/// 7ba522d, the original failing input: a grid of one frequency.
#[test]
fn a_grid_of_one_frequency_is_refused() {
    assert_eq!(design_filters(48_000.0, 4, &[0.0], &[vec![1.0]]), Err(Error::FilterGrid(1)));
}

/// e4d3557, the original failing input: calls of 1 to 3 frames dropped the reverb's output; every call length adds output.
#[test]
fn a_harp_reverb_call_of_one_to_three_frames_adds_output() {
    let params = reverb_params(48_000.0, vec![0.0095, 0.0101, 0.0107], 0.0315, vec![0.0055, 0.00695]);
    for n in 1..=3 {
        let mut reverb = HarpReverb::new(&params, 64).unwrap();
        let mut total = 0.0f32;
        for _ in 0..4000 {
            let mut out = vec![0.0f32; n];
            reverb.process(&vec![1.0; n], (1.0, 1.0), n, &mut [&mut out[..]]);
            total += out.iter().map(|v| v.abs()).sum::<f32>();
        }
        assert!(total > 0.0, "calls of {n} frames gave no output");
    }
}

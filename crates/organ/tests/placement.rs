//! The pipe placement on the repository's library, against what the trial
//! measured at run time (research/organ/notes/runtime.md: "Baroque
//! Cathedral I", the dry layer, Gedact 8' key 60 at 48 kHz reaches the two
//! division channels after 802 and 187 frames with bus-A gains 0.866697
//! and 1.126512, and nothing on the send bus).

use library::Library;
use library::instrument::organ::{Organ, Pipe};
use library::preset::organ::OrganPreset;
use organ::engine::placement::{PipeSite, Placement, pipe_channels};
use organ::engine::setup::resolve_ranks;
use organ::flue::setup::AIR;

fn baroque_cathedral() -> (Organ, OrganPreset) {
    let library = Library::open(concat!(env!("CARGO_MANIFEST_DIR"), "/../../library")).expect("library/ opens");
    let [entry] = library.organs() else { panic!("one organ") };
    let organ = library.organ(entry).expect("the organ reads");
    let entry = library.organ_presets().iter().find(|e| e.name == "Baroque Cathedral I").expect("Baroque Cathedral I");
    let preset = library.organ_preset(entry).expect("the preset reads");
    (organ, preset)
}

/// A pipe's site from its key alone: the nominal pitch is the key (the
/// preset's temperament and detunes stay well inside half a semitone, so
/// the parity is the key's), and an open pipe's end half a wavelength of
/// its 8' pitch above the mouth.
fn site(organ: &Organ, stop: usize, key: u32) -> PipeSite {
    let open = pipe_channels(&organ.stops[stop]) == 2;
    let hz = 440.0 * ((f64::from(key) - 69.0) / 12.0).exp2();
    PipeSite { pitch: f64::from(key), open_end_m: open.then(|| f64::from(AIR.sound_speed) / (2.0 * hz)) }
}

#[test]
fn the_gedact_reaches_the_buses_as_the_trial_measured() {
    let (organ, mut preset) = baroque_cathedral();
    // The dry layer: the reverb is off.
    preset.reverb.on = false;
    let ranks = resolve_ranks(&organ, &preset).expect("the preset sets up");
    let sites: Vec<Vec<PipeSite>> = ranks.iter().map(|r| r.keys().map(|k| site(&organ, r.stop, k)).collect()).collect();
    let placement = Placement::new(&organ, &preset, &ranks, &sites, 48000.0, 2).expect("placed");
    let (r, rank) = ranks.iter().enumerate().find(|(_, r)| r.division == 2 && r.slot == 5).expect("the Gedact's rank");
    assert_eq!(organ.stops[rank.stop].name, "Gedact 8'");
    assert!(matches!(organ.stops[rank.stop].pipe, Pipe::Flue(_)));
    let outputs = placement.outputs(&ranks, r, 60).expect("key 60");
    assert_eq!(outputs.len(), 2);
    assert_eq!(outputs[0].len(), 1, "a stopped pipe has one channel");
    assert_eq!((outputs[0][0].delay, outputs[1][0].delay), (802, 187));
    let close = |a: f32, b: f32| (a - b).abs() <= 1e-6 * b.abs();
    assert!(close(outputs[0][0].dry, 0.866697), "{}", outputs[0][0].dry);
    assert!(close(outputs[1][0].dry, 1.126512), "{}", outputs[1][0].dry);
    assert_eq!((outputs[0][0].send, outputs[1][0].send), (0.0, 0.0));
    // The shortest path is the ambient pair's, to the far listener: 11.93 m.
    assert_eq!(placement.common_delay, 1682);
}

#[test]
fn every_factory_preset_places() {
    let library = Library::open(concat!(env!("CARGO_MANIFEST_DIR"), "/../../library")).expect("library/ opens");
    let [entry] = library.organs() else { panic!("one organ") };
    let organ = library.organ(entry).expect("the organ reads");
    for entry in library.organ_presets() {
        let preset = library.organ_preset(entry).expect("a preset reads");
        let Ok(ranks) = resolve_ranks(&organ, &preset) else { continue };
        let sites: Vec<Vec<PipeSite>> =
            ranks.iter().map(|r| r.keys().map(|k| site(&organ, r.stop, k)).collect()).collect();
        let p = Placement::new(&organ, &preset, &ranks, &sites, 48000.0, 2).expect("placed");
        for (rank, pipes) in ranks.iter().zip(&p.pipes) {
            for pipe in pipes {
                for per_listener in pipe {
                    for o in per_listener {
                        assert!(o.delay < p.longest[rank.division][0].max(p.longest[rank.division][1]));
                        assert!(o.dry.is_finite() && o.dry >= 0.0 && o.send.is_finite() && o.send >= 0.0);
                    }
                }
            }
        }
    }
}

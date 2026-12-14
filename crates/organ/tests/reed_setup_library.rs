//! The reed set-up on the repository's library: reed pipes of the church
//! organ built into models and voices through a factory preset's slot.

use library::Library;
use library::instrument::organ::{Organ, Pipe};
use library::preset::organ::{OrganPreset, Slot};
use organ::flue::setup::{NOISE_SEED_BASE, PipeContext, Tuning};
use organ::reed::setup::{ReedModel, configure};
use std::time::Instant;

fn library() -> Library {
    Library::open(concat!(env!("CARGO_MANIFEST_DIR"), "/../../library")).expect("library/ opens")
}

fn church_organ(library: &Library) -> (Organ, OrganPreset) {
    let [entry] = library.organs() else { panic!("one organ") };
    let organ = library.organ(entry).expect("the organ reads");
    let entry = library.organ_presets().first().expect("a factory preset").clone();
    (organ, library.organ_preset(&entry).expect("the preset reads"))
}

fn tuning(preset: &OrganPreset) -> Tuning {
    Tuning::new(preset.tuning.diapason_hz, preset.tuning.temperament)
}

fn context<'a>(organ: &'a Organ, preset: &'a OrganPreset, slot: &'a Slot, tuning: &'a Tuning) -> PipeContext<'a> {
    PipeContext {
        slot,
        temperament: &preset.tuning.temperament_cents,
        tuning,
        constants: &organ.pipes,
        wind_source: 0,
        host_rate: 48000.0,
        host_frames: 64,
        noise_seed: NOISE_SEED_BASE,
        division: 1,
        stop_slot: 0,
    }
}

#[test]
#[ignore = "slow; run with --ignored --nocapture"]
fn reed_pipes_build() {
    let library = library();
    let (organ, preset) = church_organ(&library);
    let tuning = tuning(&preset);
    let slot = preset.keyboards.iter().flat_map(|k| &k.slots).find(|s| s.stop.is_some()).expect("a drawn slot");
    let cx = context(&organ, &preset, slot, &tuning);
    for stop in &organ.stops {
        let Pipe::Reed(reed) = &stop.pipe else { continue };
        for index in [0, 12, 24, 36, 48, 60] {
            if index > stop.compass.high - stop.compass.low {
                continue;
            }
            let t = Instant::now();
            let model = ReedModel::build(stop, reed, index, &cx);
            let dt = t.elapsed().as_secs_f64();
            match model {
                Ok(m) => {
                    let voice = configure::configure(&m).map(|_| ());
                    println!(
                        "{:12} key {:3} valid {} modes {:2} f0 {:8.2} omega {:9.2} levels {:?} {:.2}s {:?}",
                        stop.code,
                        m.key,
                        m.valid,
                        m.modes.omega.len(),
                        m.fundamental,
                        m.tongue_omega / std::f64::consts::TAU,
                        m.levels,
                        dt,
                        voice
                    );
                }
                Err(e) => println!("{:12} index {:3} error {e} {:.2}s", stop.code, index, dt),
            }
        }
    }
}

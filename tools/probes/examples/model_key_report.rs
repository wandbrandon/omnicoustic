//! Per-key report of the typed-model note path for a factory preset of the
//! instrument library: fundamental, inharmonicity, mode rows and the record
//! +0xc00 levels (a transposing preset's records at concert pitch).
//! Usage: model_key_report PRESET [keys...]
use prepare::note::reference_note::{Provisional, key_inputs, prepare_voice};

fn main() -> omnicoustic::cli::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let inst = omnicoustic::library::Library::open_default()?.find(&args[1])?;
    let mut preset = inst.preset(&args[1])?;
    // A transposing preset's records are prepared at concert pitch.
    if preset.tuning.transposing {
        preset.tuning.transposing = false;
        preset.tuning.diapason = 440.0;
    }
    let model = inst.model(&preset)?;
    let second = model.boundary.second_array.as_ref();
    println!(
        "model {:?} arrays {} blend {:?} band limits {:?}/{:?} energy scale {:?} identity {:?}",
        model.identity,
        1 + second.is_some() as usize,
        model.boundary.blend,
        model.modes.band_limit,
        second.map(|a| a.band_limit),
        model.modes.energy_scale,
        preset.identity
    );
    let keys: Vec<u8> = if args.len() > 2 {
        args[2..]
            .iter()
            .map(|k| k.parse())
            .collect::<Result<_, _>>()
            .map_err(|_| omnicoustic::cli::Error::Usage("the keys are MIDI numbers"))?
    } else {
        vec![21, 33, 45, 57, 69, 81, 93, 108]
    };
    let p = Provisional::default();
    for key in keys {
        let i = key_inputs(model, &preset, key, &p)?;
        let voice = prepare_voice(model, &preset, key as u32, 100, 48_000, &p)?;
        println!(
            "key {key:3}: f0 {:9.3} Hz  B {:.3e}  curvature {:.3e}  phase scale {:.3}  random {:.3}  modes {:4}  levels(dB) {:?}",
            i.fundamental,
            i.quadratic,
            i.first_curvature,
            i.phase_scale,
            i.random_control,
            voice.modes(),
            model
                .boundary
                .array_levels
                .row_at(i.pitch)
                .map_err(|error| prepare::Error::Curve { what: "array levels", error })?,
        );
    }
    Ok(())
}

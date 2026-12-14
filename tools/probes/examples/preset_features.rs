//! What each factory preset of the instrument library switches on, as one
//! JSON line per preset: its instrument, model, layer count, the effect
//! types in its switched-on slots, every whole-number parameter (switches,
//! choices, counts) and which continuous parameters are non-zero. Used to
//! choose a few presets that between them reach every feature.
//!
//!   cargo run --release -p probes --example preset_features
use omnicoustic::library::Library;
use omnicoustic::parameters::Kind;

fn main() -> omnicoustic::Result<()> {
    let library = Library::open_default()?;
    for instrument in library.instruments() {
        let inst = library.instrument(instrument)?;
        for name in inst.preset_names() {
            let preset = inst.preset(name)?;
            let model = inst.model(&preset).map_or_else(|_| "?".to_owned(), |m| m.identity.name.clone());
            let effects: Vec<&str> = (0..omnicoustic::EFFECT_SLOTS)
                .filter(|&s| preset.effect_on(s))
                .filter_map(|s| preset.effect(s).map(|e| e.name))
                .collect();
            let mut whole = Vec::new();
            let mut nonzero = Vec::new();
            for p in preset.parameters() {
                match p.kind {
                    Kind::Continuous if p.value != 0.0 => nonzero.push(format!("{:?}", p.identifier)),
                    Kind::Continuous => {}
                    _ => whole.push(format!("{:?}: {}", p.identifier, p.value)),
                }
            }
            // What each pedal input plays.
            let pedals: Vec<String> = preset.pedals.inputs.iter().map(|p| format!("{p:?}")).collect();
            let mics = preset.microphones.mics.len();
            println!(
                "{{\"instrument\": {instrument:?}, \"preset\": {name:?}, \"model\": {model:?}, \"layers\": {}, \"effects\": {effects:?}, \"pedals\": {pedals:?}, \"mics\": {mics}, \"whole\": {{{}}}, \"nonzero\": [{}]}}",
                preset.layers.len(),
                whole.join(", "),
                nonzero.join(", ")
            );
        }
    }
    Ok(())
}

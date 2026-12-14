//! The repository's organ reads: the church organ and its 56 factory
//! presets parse, their curves pass their checks and their numbers are
//! finite, and what they say agrees with itself.
use library::Library;
use library::instrument::organ::{Organ, Pipe};
use library::preset::organ::OrganPreset;

fn library() -> Library {
    Library::open(concat!(env!("CARGO_MANIFEST_DIR"), "/../../library")).expect("library/ opens")
}

fn church_organ(library: &Library) -> Organ {
    let [entry] = library.organs() else { panic!("{} organs listed, not one", library.organs().len()) };
    library.organ(entry).unwrap_or_else(|e| panic!("{e}"))
}

#[test]
fn the_church_organ_reads() {
    let library = library();
    let organ = church_organ(&library);
    assert_eq!(organ.identity.name, "church-organ");
    assert_eq!(organ.stops.len(), 183);
    let flues = organ.stops.iter().filter(|s| matches!(s.pipe, Pipe::Flue(_))).count();
    assert_eq!((flues, organ.stops.len() - flues), (141, 42));
    assert_eq!(organ.styles.len(), 75);
    for style in &organ.styles {
        for member in &style.members {
            assert!(organ.stop(member).is_some(), "style {} draws {member}, which the library lacks", style.code);
        }
    }
    assert_eq!(organ.noises.key.press.voices.len(), 2);
    assert_eq!(organ.noises.stop.press.voices.len(), 3);
    assert_eq!(organ.noises.coupler.press.voices.len(), 1);
}

#[test]
fn the_organ_presets_read_and_name_its_styles() {
    let library = library();
    let organ = church_organ(&library);
    let presets: Vec<OrganPreset> =
        library.organ_presets().iter().map(|e| library.organ_preset(e).unwrap_or_else(|e| panic!("{e}"))).collect();
    assert_eq!(presets.len(), 56);
    let mut unknown = Vec::new();
    for preset in &presets {
        assert_eq!(preset.identity.instrument, organ.identity.name);
        let slots: Vec<usize> = preset.keyboards.iter().map(|k| k.slots.len()).collect();
        assert_eq!(slots, [10, 10, 20, 10], "{}", preset.identity.name);
        for code in preset.keyboards.iter().flat_map(|k| &k.slots).filter_map(|s| s.stop.as_deref()) {
            if organ.style(code).is_none() {
                unknown.push(format!("{}: {code}", preset.identity.name));
            }
        }
    }
    // The one slot the source itself cannot resolve (formats.md §6).
    assert_eq!(unknown, ["Progressive: F8TrFl"]);
}

#[test]
fn the_keyed_listing_leaves_the_organ_out() {
    let library = library();
    assert!(library.instruments().iter().all(|e| e.model == library::ModelKind::Keyed));
    assert!(library.presets().iter().all(|p| p.instrument != "church-organ"));
    let organ = &library.organs()[0];
    assert!(matches!(library.instrument(organ), Err(library::Error::Model { .. })));
    assert!(matches!(library.organ(&library.instruments()[0]), Err(library::Error::Model { .. })));
}

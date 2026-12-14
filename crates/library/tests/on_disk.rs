//! The repository's own library reads whole: every file parses, its curves
//! pass their checks and its numbers are finite.
use library::Library;

#[test]
#[ignore = "reads every instrument and preset of library/ (148 MB)"]
fn the_library_on_disk_reads_whole() {
    let library = Library::open(concat!(env!("CARGO_MANIFEST_DIR"), "/../../library")).expect("library/ opens");
    for entry in library.instruments() {
        library.instrument(entry).unwrap_or_else(|e| panic!("{e}"));
    }
    for entry in library.presets() {
        library.preset(entry).unwrap_or_else(|e| panic!("{e}"));
    }
    for entry in library.organs() {
        library.organ(entry).unwrap_or_else(|e| panic!("{e}"));
    }
    for entry in library.organ_presets() {
        library.organ_preset(entry).unwrap_or_else(|e| panic!("{e}"));
    }
    library.rooms().unwrap_or_else(|e| panic!("{e}"));
}

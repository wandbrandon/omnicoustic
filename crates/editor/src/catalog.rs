//! The instruments the app shows: names, families, 3D shapes and the facts
//! the drawings use, from `assets/instruments.ron` (generated from the
//! research; the instruments that are our own are added by hand).
use serde::Deserialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub(crate) enum Family {
    Grand,
    Upright,
    Historical,
    Harps,
    Percussion,
    Electric,
    Organ,
    Bowed,
}

impl Family {
    pub(crate) const ALL: [Family; 8] = [
        Family::Grand,
        Family::Upright,
        Family::Historical,
        Family::Harps,
        Family::Percussion,
        Family::Electric,
        Family::Organ,
        Family::Bowed,
    ];

    pub(crate) fn title(self) -> &'static str {
        match self {
            Family::Grand => "Grand pianos",
            Family::Upright => "Upright pianos",
            Family::Historical => "Historical",
            Family::Harps => "Harps & guitar",
            Family::Percussion => "Percussion",
            Family::Electric => "Electric keys",
            Family::Organ => "Organs",
            Family::Bowed => "Bowed strings",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub(crate) enum Shape {
    Concert,
    Baby,
    OldGrand,
    Forte,
    Harpsichord,
    Upright,
    Celesta,
    ToyPiano,
    Square,
    Virginal,
    ConcertHarp,
    CelticHarp,
    TripleHarp,
    Guitar,
    Vibraphone,
    Marimba,
    Xylophone,
    Glockenspiel,
    SteelDrum,
    HandPan,
    TankDrum,
    Spacedrum,
    Kalimba,
    StagePiano,
    SuitcasePiano,
    ReedPiano,
    Clavinet,
    Pianet,
    Synth,
    PipeOrgan,
    Violin,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub(crate) enum Lettering {
    Serif,
    Script,
    Blackletter,
    Sans,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct Nameboard {
    pub(crate) text: String,
    pub(crate) lettering: Lettering,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct Entry {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) family: Family,
    pub(crate) shape: Shape,
    /// The case length the shape is built at when the research has none.
    pub(crate) length: Option<f32>,
    /// Empty unless the trial names the maker.
    pub(crate) maker: String,
    /// Model, place and year under the wordmark.
    pub(crate) line: String,
    pub(crate) nameboard: Option<Nameboard>,
    /// Length, width and height in metres; 0 where unknown.
    pub(crate) size: (f32, f32, f32),
    /// The real instrument's lowest and highest MIDI keys.
    pub(crate) keys: Option<(u8, u8)>,
    pub(crate) manuals: u8,
    pub(crate) pedals: Vec<String>,
}

pub(crate) struct Catalog {
    entries: Vec<Entry>,
}

impl Catalog {
    pub(crate) fn load() -> Self {
        Catalog {
            entries: ron::from_str(include_str!("../assets/instruments.ron")).expect("assets/instruments.ron parses"),
        }
    }

    pub(crate) fn entries(&self) -> &[Entry] {
        &self.entries
    }

    #[cfg(test)]
    pub(crate) fn get(&self, id: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.id == id)
    }

    pub(crate) fn index(&self, id: &str) -> Option<usize> {
        self.entries.iter().position(|e| e.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalogue_loads() {
        let c = Catalog::load();
        assert_eq!(c.entries().len(), 54);
        assert_eq!(c.get("steinwayny").unwrap().nameboard.as_ref().unwrap().text, "STEINWAY & SONS");
        assert!(c.get("yc5").unwrap().nameboard.is_none(), "unnamed makers stay out");
    }
}

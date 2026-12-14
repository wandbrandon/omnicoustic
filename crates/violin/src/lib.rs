//! The violin engine: bowed strings as digital waveguides, each driven by a
//! stick-slip bow, with a controller that turns the player's expression
//! into what the bows do.
//!
//! The equations are read from the reference violin 3.12.4 (static decode;
//! the addresses in the module docs are that
//! binary's). The player turns keys and controllers into notes, the note
//! table and the bow controller work out what the left hand and the bow
//! do, four string voices run at three times 44.1 kHz as the original
//! does, and the chain and the output stage turn their sum into the two
//! output channels. The body is our own filter, plain or a set of
//! resonances: the reference's impulse responses are not read. A violin of the
//! instrument library ([`preset`]) is a model that holds the bodies and
//! presets that hold these settings as they are. Plucked and struck strings (pizzicato, col legno) run
//! the same strings without the bow. Keys reach the instrument through
//! `Violin::key_down` and `key_up`, which take the key switches out first.

pub mod body;
pub mod bow;
pub mod chain;
pub mod controller;
pub mod hand;
pub mod instrument;
pub mod keys;
pub mod notes;
pub mod parts;
pub mod player;
pub mod pluck;
pub mod preset;
pub mod room;
pub mod string;
pub mod voice;

/// The rate the string and the bow run at: three steps per 44.1 kHz sample.
pub const STRING_RATE: f64 = 132_300.0;

/// String steps per output sample.
pub const STEPS: usize = 3;

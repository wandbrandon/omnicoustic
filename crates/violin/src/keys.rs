//! The key switches: twelve keys under the violin's range, each a setting
//! (the reference's table `T` and its dispatcher `0x17dbb4:679-1065`, decoded and
//! checked against renders).
//!
//! A key at place `p` (0..11 above the lowest) switches one setting. Where
//! its velocity `v` chooses, it counts as
//!
//! ```text
//! u = x + (y − x)·r,   x = v/127,   y = (1 + 126·x²)/127
//! ```
//!
//! at the remap `r`, and picks choice `round(u·(n − 1))` of `n`. Some keys
//! set their setting for the next note on, some hold it while they are
//! down. On the second page the keys set the polyphony and the pair of
//! strings; with the micro-tuning keys on, the twelve switch the twelve
//! pitch classes' tuning on and off.

use crate::chain::Mute;
use crate::controller::{Gesture, Lift, Pace, Speed, Strokes};
use crate::hand::Position;
use crate::instrument::{self, Lines};
use crate::pluck::{Crossing, Kind, Play};
use crate::string::Touch;
use serde::{Deserialize, Serialize};

/// The key switches' settings. The defaults are the reference's: off.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The lowest of the twelve keys; `None` switches the keys off.
    pub lowest: Option<u8>,
    /// The velocity remap `r`, 0..1.
    pub remap: f32,
    /// The channel, 1..16, whose keys switch; `None` for any.
    pub channel: Option<u8>,
    pub page: Page,
    pub bow: BowKey,
    /// The twelve keys switch the pitch classes' micro tuning.
    pub micro: bool,
    /// Switching the micro-tuning keys on again clears the twelve
    /// switches.
    pub micro_reset: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            lowest: None,
            remap: 0.5,
            channel: None,
            page: Page::First,
            bow: BowKey::Tremolo,
            micro: false,
            micro_reset: true,
        }
    }
}

/// The page of keys that is up.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Page {
    First,
    Second,
}

/// What the bow key (the second of the first page) does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BowKey {
    /// Held, it turns the bow over.
    Tremolo,
    /// It starts a new bow on the held note, attacked at its velocity.
    Change,
    /// Held, it gives every note that starts a new bow.
    NextNote,
}

/// One setting as a key switches it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Switch {
    Play(Play),
    Gesture(Gesture),
    Position(Position),
    Lift(Lift),
    /// The first stroke's direction: −1 down, 1 up.
    Start(f32),
    Touch(Option<Touch>),
    Strokes(Strokes),
    Tremolo(Option<Speed>),
    Pace(Pace),
    Mute(Mute),
    Lines(Lines),
    /// The pair of strings two held notes are played on.
    Pair(usize),
    Crossing(Crossing),
}

impl Switch {
    /// Sets the setting in `settings`.
    pub fn set(self, settings: &mut instrument::Settings) {
        match self {
            Switch::Play(play) => settings.play = play,
            Switch::Gesture(gesture) => settings.controller.gesture = gesture,
            Switch::Position(position) => settings.notes.position = position,
            Switch::Lift(lift) => settings.controller.lift = lift,
            Switch::Start(start) => settings.controller.start = start,
            Switch::Touch(touch) => settings.touch = touch,
            Switch::Strokes(strokes) => settings.controller.strokes = strokes,
            Switch::Tremolo(speed) => settings.tremolo.speed = speed,
            Switch::Pace(pace) => settings.tremolo.pace = pace,
            Switch::Mute(mute) => settings.chain.mute = mute,
            Switch::Lines(lines) => settings.lines = lines,
            Switch::Pair(pair) => settings.pair = pair,
            Switch::Crossing(crossing) => settings.pluck.crossing = crossing,
        }
    }
}

/// What a key does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Key {
    /// Its setting comes into force at the next note on.
    Next(Switch),
    /// The first while the key is down, the second once it is up.
    Held(Switch, Switch),
    /// The bow key.
    Bow,
    /// The second page while the key is down.
    Page,
}

impl Settings {
    /// The place among the twelve of `key` on `channel` (1..16), if it is a
    /// key switch.
    #[must_use]
    pub fn place(&self, channel: u8, key: u8) -> Option<usize> {
        let place = usize::from(key.checked_sub(self.lowest?)?);
        (place < 12 && self.channel.is_none_or(|own| own == channel)).then_some(place)
    }

    /// The remapped velocity `u`.
    #[must_use]
    pub fn remapped(&self, velocity: u8) -> f32 {
        let x = f32::from(velocity.min(127)) / 127.0;
        let y = (1.0 + 126.0 * x * x) / 127.0;
        x + (y - x) * self.remap
    }

    /// What the key at `place` does at `velocity` on `page`.
    #[must_use]
    pub fn key(&self, place: usize, velocity: u8, page: Page) -> Option<Key> {
        let u = self.remapped(velocity);
        // A remap outside 0..=1 (a hand-written preset) stays on the three choices.
        let of_three = ((2.0 * u).round() as usize).min(2);
        let upper = u >= 0.5;
        Some(match (page, place) {
            (Page::First, 0) => Key::Next(Switch::Play(
                [Play::Bow, Play::Plucked(Kind::Pizzicato), Play::Plucked(Kind::ColLegno)][of_three],
            )),
            (Page::First, 1) => Key::Bow,
            (Page::First, 2) => {
                Key::Next(Switch::Gesture([Gesture::Expression, Gesture::Bipolar, Gesture::Bowing][of_three]))
            }
            (Page::First, 3) => {
                Key::Next(Switch::Position([Position::Middle, Position::NearBridge, Position::NearNut][of_three]))
            }
            (Page::First, 4) => Key::Held(Switch::Lift(Lift::OnString), Switch::Lift(Lift::Lifted)),
            (Page::First, 5) => Key::Next(Switch::Start(if upper { 1.0 } else { -1.0 })),
            (Page::First, 6) => {
                Key::Held(Switch::Touch(Some(Touch::on_node(if upper { 3 } else { 2 }))), Switch::Touch(None))
            }
            (Page::First, 7) => Key::Held(Switch::Strokes(Strokes::Keep), Switch::Strokes(Strokes::Alternate)),
            // The tremolo's key reads its velocity as it is: fast from 64.
            (Page::First, 8) => Key::Held(
                Switch::Tremolo(Some(if velocity >= 64 { Speed::Fast } else { Speed::Slow })),
                Switch::Tremolo(None),
            ),
            (Page::First, 9) => Key::Next(Switch::Pace([Pace::Hz, Pace::Beat, Pace::BeatAccented][of_three])),
            (Page::First, 10) => Key::Next(Switch::Mute(if upper { Mute::On } else { Mute::Off })),
            (Page::First, 11) => Key::Page,
            (Page::Second, 0) => Key::Next(Switch::Lines(Lines::Crossing)),
            (Page::Second, 1) => Key::Next(Switch::Lines(Lines::Release)),
            (Page::Second, 2) => Key::Next(Switch::Lines(Lines::Double)),
            (Page::Second, 3) => Key::Next(Switch::Lines(Lines::Hold)),
            (Page::Second, 4) => Key::Next(Switch::Lines(Lines::Auto)),
            (Page::Second, 5) => Key::Next(Switch::Crossing(Crossing::Damped)),
            (Page::Second, 7) => Key::Next(Switch::Crossing(Crossing::Rings)),
            (Page::Second, 6) => Key::Next(Switch::Pair(0)),
            (Page::Second, 8) => Key::Next(Switch::Pair(1)),
            (Page::Second, 10) => Key::Next(Switch::Pair(2)),
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_velocity_picks_a_choice_through_the_remap() {
        // At the default remap a key of three choices turns at 46 and 105,
        // one of two at 79 (the reference's renders).
        let keys = Settings { lowest: Some(36), ..Settings::default() };
        let play = |velocity| keys.key(0, velocity, Page::First);
        assert_eq!(play(45), Some(Key::Next(Switch::Play(Play::Bow))));
        assert_eq!(play(46), Some(Key::Next(Switch::Play(Play::Plucked(Kind::Pizzicato)))));
        assert_eq!(play(105), Some(Key::Next(Switch::Play(Play::Plucked(Kind::ColLegno)))));
        assert_eq!(keys.key(10, 78, Page::First), Some(Key::Next(Switch::Mute(Mute::Off))));
        assert_eq!(keys.key(10, 79, Page::First), Some(Key::Next(Switch::Mute(Mute::On))));
        // With no remap the velocity counts as it is; with all of it,
        // squared.
        let plain = Settings { remap: 0.0, ..keys };
        assert_eq!(plain.key(0, 32, Page::First), Some(Key::Next(Switch::Play(Play::Plucked(Kind::Pizzicato)))));
        let squared = Settings { remap: 1.0, ..keys };
        assert_eq!(squared.key(0, 62, Page::First), Some(Key::Next(Switch::Play(Play::Bow))));
    }

    #[test]
    fn only_the_twelve_keys_on_the_channel_switch() {
        let keys = Settings { lowest: Some(36), channel: Some(2), ..Settings::default() };
        assert_eq!(keys.place(2, 36), Some(0));
        assert_eq!(keys.place(2, 47), Some(11));
        assert_eq!(keys.place(2, 48), None);
        assert_eq!(keys.place(1, 40), None);
        assert_eq!(Settings::default().place(1, 40), None);
    }
}

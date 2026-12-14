//! The left hand's choice of strings: which string one note, or the two
//! notes of a double stop, are stopped on (the reference note set-up `0x184c04`).
//!
//! Each string has a range the hand plays on it: from `lo` to `hi`, both
//! set by the position the hand keeps to ([`Position`]). A new stroke puts
//! the note on the highest string whose range holds it. A slur stays on its
//! string until the note leaves the string's range by a margin, so a line
//! does not hop between strings. The upper note of a pair takes the next
//! string up; when it cannot, the pair moves a string down, and two notes
//! both under the second string's open note cannot be a pair.

use crate::controller::STRINGS;
use serde::{Deserialize, Serialize};

/// Where on the neck the hand plays.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Position {
    /// Each string from 3 semitones above its open note to 5 above the
    /// next string's.
    Middle,
    /// Higher on each string: from 6 above to 8 above the next string's.
    NearBridge,
    /// Low on each string, with the open strings.
    NearNut,
}

impl Position {
    /// Semitones above its open note a string's range starts, semitones
    /// above the next string's open note it ends, and the margin a new
    /// stroke keeps above the start.
    fn reach(self) -> (i32, i32, i32) {
        match self {
            Position::Middle => (3, 5, 2),
            Position::NearBridge => (6, 8, 2),
            Position::NearNut => (0, 0, 0),
        }
    }
}

/// What a left string's ring loses when a slur crosses to another string.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Muting {
    /// The string left rings on.
    Off,
    /// It is damped after a step of at most this many semitones.
    Within(i32),
    /// It is damped unless the step is a fourth, a fifth, a seventh or an
    /// octave (the intervals the string left sounds well against), or
    /// wider than a ninth.
    ExceptConsonant,
    /// It is always damped.
    Always,
}

/// The gain on a damped string's resonance.
const DAMPED: f32 = 0.88;
/// A slur leaves its string when the note is this far past the range.
const MARGIN: i32 = 2;
/// A string is not stopped more than this many semitones above its open
/// note.
const LONGEST_STOP: i32 = 24;

/// Which strings the notes of a start are to take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fingers {
    /// The hand chooses.
    Free,
    /// A note that already sounds keeps its string (a double stop one of
    /// whose notes changes).
    Keep,
    /// The lower note on this string.
    On(usize),
    /// The pair on this string and the next one up.
    Pair(usize),
}

/// The notes of one start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stops {
    pub note: i32,
    /// The second note of a double stop.
    pub second: Option<i32>,
    pub fingers: Fingers,
    /// A new stroke of the bow: the hand sets its fingers afresh.
    pub new_bow: bool,
    /// The bow is on the string when the notes start.
    pub bow_on: bool,
}

/// The left hand's fingers: the lower note and its string, the upper note
/// of a double stop and its string.
#[derive(Clone, Debug, PartialEq)]
pub struct Hand {
    /// The lower note, if any was played, and its string.
    pub low: Option<i32>,
    pub string: usize,
    /// The upper note and its string. A pair that cannot be played keeps
    /// the note without a string.
    pub high: Option<i32>,
    pub second: Option<usize>,
    /// The lower note and its string before the last start.
    low_before: Option<i32>,
    /// How far up each string a slur stays on it, and whether that is
    /// due to be worked out afresh.
    stays: [i32; STRINGS],
    stale: bool,
    /// The gain on each string's resonance while it is not bowed.
    pub ring: [f32; STRINGS],
}

/// The strings' ranges for the open notes `open` at `position`.
fn ranges(open: &[i32; STRINGS], position: Position) -> ([i32; STRINGS], [i32; STRINGS], i32) {
    let (from, to, floor) = position.reach();
    let hi = std::array::from_fn(|k| open.get(k + 1).map_or(1000, |next| next + to));
    let lo = std::array::from_fn(|k| if k == 0 { -1000 } else { open[k] + from });
    (hi, lo, floor)
}

/// The string a new stroke plays `note` on: the highest whose range holds
/// it.
#[must_use]
pub fn string_for(open: &[i32; STRINGS], position: Position, note: i32) -> Option<usize> {
    let (hi, lo, floor) = ranges(open, position);
    (0..STRINGS).rev().find(|&k| floor + lo[k] <= note && note <= hi[k])
}

impl Hand {
    /// A hand that has played nothing, over strings tuned to `open`.
    #[must_use]
    pub fn new(open: &[i32; STRINGS], position: Position) -> Self {
        Hand {
            low: None,
            string: 0,
            high: None,
            second: None,
            low_before: None,
            stays: ranges(open, position).0,
            stale: true,
            ring: [1.0; STRINGS],
        }
    }

    /// The string the lower note `low` takes after `before` on `string`,
    /// in a slur: the old one unless the note has left its range.
    fn slur(&self, low: i32, before: i32, hi: &[i32; STRINGS], lo: &[i32; STRINGS]) -> usize {
        let last = STRINGS - 1;
        let mut a = self.string;
        if before < low && a < 1 && MARGIN + self.stays[0] <= low {
            a = 1;
        }
        if low < before && last <= a && low <= lo[last] {
            a = last - 1;
        }
        for k in 0..last {
            if before < low
                && a <= k + 1
                && k + 2 <= last
                && MARGIN + self.stays[k + 1] <= low
                && (k != a || low <= hi[k])
            {
                a = k + 2;
            }
            let j = last - 1 - k;
            if low < before && j <= a && j >= 1 && low <= lo[j] && (j + 1 != a || lo[j + 1] < low) {
                a = j - 1;
            }
        }
        a
    }

    /// Sets the fingers for a start: returns whether the notes join the
    /// ones before as a slur does (so they may glide).
    pub fn set(&mut self, stops: Stops, open: &[i32; STRINGS], position: Position, muting: Muting) -> bool {
        let (hi, lo, floor) = ranges(open, position);
        let last = STRINGS as i32 - 1;
        let open_at = |k: i32| open[k.clamp(0, last) as usize];
        let mut legato = !stops.new_bow;
        let (old_string, old_low) = (self.string, self.low);
        let (low, high) = match stops.second {
            Some(second) => (stops.note.min(second), Some(stops.note.max(second))),
            None => (stops.note, None),
        };
        let (hint_low, hint_high) = match stops.fingers {
            Fingers::Free => (None, None),
            Fingers::Keep => (self.kept(stops), None),
            Fingers::On(string) => (Some(string), None),
            Fingers::Pair(string) => (Some(string), Some(string + 1)),
        };
        let (hint_low, hint_high) = (hint_low.filter(|&s| s < STRINGS), hint_high.filter(|&s| s < STRINGS));

        // The lower note's string.
        let mut a = match (hint_low, stops.new_bow) {
            (Some(string), _) => string,
            (None, true) => (0..STRINGS).rev().find(|&k| floor + lo[k] <= low && low <= hi[k]).unwrap_or(old_string),
            (None, false) => self.slur(low, old_low.unwrap_or(-1), &hi, &lo),
        } as i32;
        // The upper note's: the next string up, or the pair a string down.
        // `asked` is the upper string the pair was aiming at.
        let mut b = self.second.map_or(-1, |s| s as i32);
        let mut asked = b;
        if let Some(string) = hint_high {
            b = string as i32;
            asked = b;
        } else if stops.bow_on {
            match high {
                Some(high) => {
                    b = a + 1;
                    if b > last || (a > 0 && high <= lo[b as usize]) {
                        b = a;
                        a -= 1;
                    }
                    asked = if open[1] <= low || open[1] <= high { b } else { -1 };
                }
                None => {
                    b = -1;
                    asked = -1;
                }
            }
        }

        // Two notes under the second string's open note are no pair.
        let no_pair = |a: i32, b: i32| match high {
            Some(high) if open[0] <= low && low < open[1] && high < open[1] => (0, -1),
            _ => (a, b),
        };
        // A string is not stopped more than two octaves up.
        let up = |mut a: i32, mut b: i32| {
            while low - open_at(a) > LONGEST_STOP && a < last - 1 {
                a += 1;
                b = a + 1;
            }
            no_pair(a, b)
        };
        if hint_low.is_none() && hint_high.is_none() {
            if high.is_some() {
                (a, b) = no_pair(a, b);
            }
        } else if a <= 0 {
            (a, b) = up(a, b);
        } else {
            // Strings were asked for: the pair moves down until both its
            // notes are at or above their strings' open notes.
            match high {
                None if asked > 0 && low < open_at(a) => {
                    while a > 0 && low < open_at(a) {
                        b = a;
                        a -= 1;
                        legato = false;
                    }
                    (a, b) = up(a, b);
                }
                Some(high) if asked > 0 => {
                    let mut upper = asked;
                    while a > 0 && (low < open_at(a) || high < open_at(upper)) {
                        upper = a;
                        b = a;
                        a -= 1;
                        legato = false;
                    }
                    (a, b) = up(a, b);
                }
                _ => (a, b) = up(a, b),
            }
        }

        let a = a.clamp(0, last) as usize;
        self.low_before = old_low;
        self.low = Some(low);
        self.high = high;
        self.string = a;
        self.second = (b >= 0 && b <= last).then_some(b as usize);

        // The string a slur leaves is damped; a fresh range on the new one.
        self.ring[a] = 1.0;
        self.ring[old_string] = 1.0;
        let crossed = old_string != a;
        if crossed {
            self.stays[a] = hi[a];
            let step = (low - old_low.unwrap_or(-1)).abs();
            let damped = match muting {
                Muting::Off => false,
                Muting::Within(semitones) => step <= semitones,
                Muting::ExceptConsonant => step < 14 && ![5, 7, 10, 12].contains(&step),
                Muting::Always => true,
            };
            if damped {
                self.ring[old_string] = DAMPED;
            }
        }
        if crossed || stops.new_bow || self.stale {
            self.stale = false;
            self.stays = hi;
            self.stays[a] = hi[a].max(MARGIN + low);
        }
        legato
    }

    /// The string the lower note of `stops` keeps when one note of a
    /// sounding pair changes: the string of the note that stays.
    fn kept(&self, stops: Stops) -> Option<usize> {
        let stays_low = (Some(stops.note) == self.low && self.low >= Some(1)).then_some(self.string);
        let other = if Some(self.string) != self.second { self.high } else { self.low };
        match (stops.second, other, self.second) {
            (Some(second), Some(other), Some(string)) if second == other && other >= 1 => Some(string),
            _ => stays_low,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OPEN: [i32; STRINGS] = [55, 62, 69, 76];

    fn stops(note: i32, second: Option<i32>, new_bow: bool) -> Stops {
        Stops { note, second, fingers: Fingers::Free, new_bow, bow_on: true }
    }

    /// The four pairs the reference was recorded playing, and their strings.
    #[test]
    fn recorded_pairs_take_the_recorded_strings() {
        for (pair, strings) in [((69, 76), (1, 2)), ((55, 62), (0, 1)), ((62, 64), (0, 1)), ((55, 64), (0, 1))] {
            let mut hand = Hand::new(&OPEN, Position::Middle);
            hand.set(stops(pair.0, Some(pair.1), true), &OPEN, Position::Middle, Muting::Within(2));
            assert_eq!((hand.string, hand.second), (strings.0, Some(strings.1)), "{pair:?}");
        }
    }

    #[test]
    fn two_notes_under_the_second_string_are_no_pair() {
        let mut hand = Hand::new(&OPEN, Position::Middle);
        hand.set(stops(55, Some(58), true), &OPEN, Position::Middle, Muting::Within(2));
        assert_eq!((hand.low, hand.string, hand.second), (Some(55), 0, None));
    }

    #[test]
    fn a_slur_stays_on_its_string_until_the_note_leaves_its_range() {
        let mut hand = Hand::new(&OPEN, Position::Middle);
        hand.set(stops(67, None, true), &OPEN, Position::Middle, Muting::Within(2));
        assert_eq!(hand.string, 1);
        // A whole tone down crosses to the string below and damps this one.
        hand.set(stops(65, None, false), &OPEN, Position::Middle, Muting::Within(2));
        assert_eq!((hand.string, hand.ring[1]), (0, DAMPED));
        // A whole tone up stays.
        hand.set(stops(67, None, false), &OPEN, Position::Middle, Muting::Within(2));
        assert_eq!(hand.string, 0);
    }
}

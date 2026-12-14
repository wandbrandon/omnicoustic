//! Checks the left hand's choice of strings against the Python model of
//! the reference's: reads sequences of starts from standard input, one start per line as `note second low_string
//! high_string new_bow bow_on` (−1 for none; an empty line starts a new
//! hand), and prints the strings the hand takes.
use std::io::BufRead;
use violin::hand::{Fingers, Hand, Muting, Position, Stops};

const OPEN: [i32; 4] = [55, 62, 69, 76];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut hand = Hand::new(&OPEN, Position::Middle);
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        let v: Vec<i32> = line.split_whitespace().map(str::parse).collect::<Result<_, _>>()?;
        let [note, second, low_string, high_string, new_bow, bow_on] = v[..] else {
            hand = Hand::new(&OPEN, Position::Middle);
            println!();
            continue;
        };
        let fingers = match (low_string, high_string) {
            (-1, _) => Fingers::Free,
            (low, -1) => Fingers::On(low as usize),
            (low, _) => Fingers::Pair(low as usize),
        };
        let stops = Stops {
            note,
            second: (second >= 0).then_some(second),
            fingers,
            new_bow: new_bow != 0,
            bow_on: bow_on != 0,
        };
        hand.set(stops, &OPEN, Position::Middle, Muting::Within(2));
        println!("{} {} {:?}", hand.string, hand.second.map_or(-1, |s| s as i32), hand.ring);
    }
    Ok(())
}

//! The engine's block helpers that apply a ramp to planar channels:
//! multiply (by a linear or an exponential ramp) and add a ramped source.
//! A settled ramp multiplies the whole block only when its value is not 1,
//! and adds only when it is not 0; a moving one steps once per frame.

use super::ramp::{Exp, Linear};

pub trait Ramp {
    fn value(&self) -> f32;
    fn settled(&self) -> bool;
    fn step(&mut self) -> f32;
}

impl Ramp for Linear {
    fn value(&self) -> f32 {
        self.value
    }
    fn settled(&self) -> bool {
        self.count == 0
    }
    fn step(&mut self) -> f32 {
        self.next()
    }
}

impl Ramp for Exp {
    fn value(&self) -> f32 {
        self.value
    }
    fn settled(&self) -> bool {
        self.count == 0
    }
    fn step(&mut self) -> f32 {
        self.next()
    }
}

/// The block times the ramp.
pub fn mul(buf: &mut [Vec<f32>], s: &mut impl Ramp) {
    if s.settled() {
        let g = s.value();
        if g != 1.0 {
            buf.iter_mut().flatten().for_each(|v| *v *= g);
        }
        return;
    }
    let frames = buf.first().map_or(0, std::vec::Vec::len);
    for i in 0..frames {
        let g = s.step();
        for c in buf.iter_mut() {
            c[i] *= g;
        }
    }
}

/// `src` times the ramp added to the block, fused.
pub fn mix_in(buf: &mut [Vec<f32>], src: &[Vec<f32>], s: &mut impl Ramp) {
    if s.settled() {
        let g = s.value();
        if g != 0.0 {
            for (c, d) in buf.iter_mut().zip(src) {
                c.iter_mut().zip(d).for_each(|(v, x)| *v = x.mul_add(g, *v));
            }
        }
        return;
    }
    let frames = buf.first().map_or(0, std::vec::Vec::len);
    for i in 0..frames {
        let g = s.step();
        for (c, d) in buf.iter_mut().zip(src) {
            c[i] = d[i].mul_add(g, c[i]);
        }
    }
}

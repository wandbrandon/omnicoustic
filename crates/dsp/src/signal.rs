//! Signal state: the circular buffer [`ring::Ring`], the parameter ramps
//! [`ramp::Linear`] and [`ramp::Exp`], the first- and second-order sections
//! [`one_pole::OnePole`] and [`biquad::Biquad`], and [`ramped`], which applies a ramp to planar
//! blocks.

/// A filter state or sample cleared when it has decayed to the floor: `v`, or 0 when its
/// magnitude is at or below `floor` (a NaN too, so a poisoned state is cleared).
#[inline]
pub fn flush(v: f32, floor: f32) -> f32 {
    if v.abs() > floor { v } else { 0.0 }
}

pub mod biquad;
pub mod one_pole;
pub mod ramp;
pub mod ramped;
pub mod ring;

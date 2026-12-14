//! Curve collections the instruments store: a curve per pitch (a family),
//! a curve over the partial index per key (a keyed table) and equaliser
//! band lists.
use crate::curve::{Boundary, Curve, CurveError};
use serde::{Deserialize, Serialize};

/// One curve per pitch: the engine reads the family at a key's pitch,
/// blending the curves of the two pitches around it.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CurveFamily {
    /// The pitches the curves belong to, ascending.
    pub pitches: Vec<f32>,
    /// The curve at each pitch.
    pub curves: Vec<Curve>,
}

/// More partials than any instrument's table lists.
pub const MAX_PARTIALS: u32 = 65_536;

/// A curve over the partial index (1, 2, …) for one key.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeyedCurve {
    /// The key (pitch) the curve belongs to.
    pub key: f32,
    pub curve: Curve,
}

/// Per-partial values (dB) given at some keys, ascending.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct KeyedTable {
    pub entries: Vec<KeyedCurve>,
}

impl KeyedTable {
    /// The table at `pitch`, added into `out`: each entry's curve sampled at
    /// 0..=⌊last knot⌋ (zero outside its knots; an entry without knots is
    /// empty), then the two entries whose keys bracket `pitch` added in with
    /// weights 1 − t and t (fused multiply-add); below the first key or at or
    /// above the last, that end's row is added as is. `out` grows to each
    /// row's length.
    ///
    /// # Errors
    ///
    /// [`CurveError::TooManyPartials`] for an entry whose last knot reaches past the largest
    /// partial count, and [`CurveError::EmptyValues`] or [`CurveError::NotScalar`] for an entry
    /// whose curve holds no values or more than one value per knot.
    pub fn add_at(&self, pitch: f32, out: &mut Vec<f32>) -> Result<(), CurveError> {
        let table = &self.entries;
        if table.is_empty() {
            return Ok(());
        }
        let rows: Vec<Vec<f32>> = table
            .iter()
            .map(|e| {
                let Some(&last) = e.curve.knots.last() else { return Ok(Vec::new()) };
                // A row per partial up to the last knot: a knot far past any
                // partial count is a damaged file, not a table to allocate.
                if !(last < MAX_PARTIALS as f32) {
                    return Err(CurveError::TooManyPartials);
                }
                (0..(last + 1.0) as usize).map(|i| e.curve.at(i as f32, Boundary::ZeroOutside)).collect()
            })
            .collect::<Result<_, _>>()?;
        let mut add = |row: &[f32], w: Option<f32>| {
            if out.len() < row.len() {
                out.resize(row.len(), 0.0);
            }
            for (o, v) in out.iter_mut().zip(row) {
                *o = match w {
                    Some(w) => v.mul_add(w, *o),
                    None => v + *o,
                };
            }
        };
        let n = table.len();
        if pitch < table[0].key || n == 1 {
            add(&rows[0], None);
        } else if table[n - 1].key <= pitch {
            add(&rows[n - 1], None);
        } else {
            let mut j = 0;
            while table[j + 1].key < pitch {
                j += 1;
            }
            let span = table[j + 1].key - table[j].key;
            let t = if 1e-30 < span as f64 { (pitch - table[j].key) / span } else { 1.0 };
            add(&rows[j], Some(1.0 - t));
            add(&rows[j + 1], Some(t));
        }
        Ok(())
    }
}

/// One equaliser band.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct EqBand {
    /// Centre or corner frequency, Hz.
    pub frequency: f32,
    pub gain_db: f32,
    pub q: f32,
    /// The filter type's code (`physics::eq_design::BandKind::from_stored`).
    pub kind: f32,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(key: f32, knots: &[f32], values: &[f32]) -> KeyedCurve {
        KeyedCurve { key, curve: Curve::new(knots.to_vec(), values.to_vec()).unwrap() }
    }

    #[test]
    fn keyed_table_interpolates_between_keys_and_clamps_at_ends() {
        let t =
            KeyedTable { entries: vec![entry(40.0, &[0.0, 1.0, 2.0], &[3.0, 6.0, 0.0]), entry(60.0, &[1.0], &[4.0])] };
        let mut out = Vec::new();
        t.add_at(50.0, &mut out).unwrap();
        // The second entry samples 0 (outside its knots) and 4 at index 1.
        assert_eq!(out, vec![1.5, 5.0, 0.0]);
        let mut out = Vec::new();
        t.add_at(10.0, &mut out).unwrap();
        assert_eq!(out, vec![3.0, 6.0, 0.0]);
        let mut out = Vec::new();
        t.add_at(99.0, &mut out).unwrap();
        assert_eq!(out, vec![0.0, 4.0]);
    }
}

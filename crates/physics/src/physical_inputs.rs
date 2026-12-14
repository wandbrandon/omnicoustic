//! The inputs of the mode tables (`physical_modes`). All of it is plain
//! float and double arithmetic in this order, with no fused operations.

#[derive(Debug)]
pub struct Input<'a> {
    pub component_offsets: &'a [f32],
    /// powf(fundamental / 440, the model's offset exponent): host `powf` of
    /// a float quotient.
    pub offset_power_scale: f32,
    pub fundamental: f32,
    /// Promoted to double before adding one and taking the square root.
    pub quadratic: f32,
    /// The first component curvature.
    pub first_curvature: f32,
    pub curvature_control: f32,
    pub first_index: f32,
}

#[derive(Debug)]
pub struct Prepared {
    pub component_offsets: Vec<f32>,
    pub component_curvatures: Vec<f32>,
    pub base_frequency: f64,
    pub frequency_scale: f64,
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum Error {
    /// No components (the trial divides 0 by 0).
    #[error("no components")]
    InvalidInput,
}

/// The offsets' mean: summed in order in float, divided by the count.
///
/// # Errors
///
/// [`Error::InvalidInput`] when there are no offsets.
pub fn offset_mean(offsets: &[f32]) -> Result<f32, Error> {
    if offsets.is_empty() {
        return Err(Error::InvalidInput);
    }
    let mut sum = 0.0f32;
    for &value in offsets {
        sum += value;
    }
    Ok(sum / offsets.len() as u32 as f32)
}

/// Offsets times the power scale; curvature j = (c₀·control)·j/100; the
/// base frequency f/sqrt(q + 1) and the scale ((f + mean)/first index)/
/// sqrt(q + 1) in double, the quotient taken in float first.
///
/// # Errors
///
/// [`Error::InvalidInput`] when there are no component offsets.
pub fn prepare(input: &Input<'_>) -> Result<Prepared, Error> {
    let component_offsets: Vec<f32> =
        input.component_offsets.iter().map(|&offset| input.offset_power_scale * offset).collect();
    let mean = offset_mean(&component_offsets)?;
    let component_curvatures = (0..component_offsets.len())
        .map(|index| ((input.first_curvature * input.curvature_control) * index as f32) / 100.0)
        .collect();
    let denominator = (input.quadratic as f64 + 1.0).sqrt();
    let scale = ((input.fundamental + mean) / input.first_index) as f64;
    Ok(Prepared {
        component_offsets,
        component_curvatures,
        base_frequency: input.fundamental as f64 / denominator,
        frequency_scale: scale / denominator,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mean_preserves_single_precision_accumulation_order() {
        // The middle one is lost in the target's addss accumulation.
        assert_eq!(offset_mean(&[16_777_216., 1., -16_777_216.]), Ok(0.));
        assert_eq!(offset_mean(&[16_777_216., -16_777_216., 1.]), Ok(1. / 3.));
        assert_eq!(offset_mean(&[]), Err(Error::InvalidInput));
    }

    #[test]
    fn source_preparation_uses_distinct_curvature_and_quadratic_inputs() {
        let p = prepare(&Input {
            component_offsets: &[0., 1., 2.],
            offset_power_scale: 2.,
            fundamental: 8.,
            quadratic: 3.,
            first_curvature: 4.,
            curvature_control: 25.,
            first_index: 2.,
        })
        .unwrap();
        assert_eq!(p.component_offsets, [0., 2., 4.]);
        assert_eq!(p.component_curvatures, [0., 1., 2.]);
        assert_eq!(p.base_frequency, 4.);
        assert_eq!(p.frequency_scale, 2.5);
        let rounded = prepare(&Input {
            component_offsets: &[1.],
            offset_power_scale: 1.,
            fundamental: 16_777_216.,
            quadratic: 0.,
            first_curvature: 0.,
            curvature_control: 1.,
            first_index: 1.,
        })
        .unwrap();
        // cvtss2sd occurs after the sum, so a double-precision sum is wrong.
        assert_eq!(rounded.frequency_scale, 16_777_216.);
    }
}

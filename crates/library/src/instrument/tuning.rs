//! Tuning: the reference pitch, the stretch and the strings' inharmonicity.
use crate::Curve;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tuning {
    /// Equal temperament's frequency at key 69, Hz.
    pub reference_frequency: f32,
    /// The stretch interval as a frequency ratio, used when the preset's
    /// Stretch Interval is 0 (rounded to semitones).
    pub stretch_interval_ratio: f32,
    /// The stretch solver's smoothing, combined with the preset's roughness.
    pub stretch_smoothing: f32,
    /// Curvature control of the strings' modes.
    pub curvature_control: Curve,
    /// Inharmonicity: falloff of the key shift.
    pub shift_falloff: f32,
    /// Inharmonicity amplitude.
    pub inharmonicity_amplitude: f32,
    /// Inharmonicity centre (key).
    pub inharmonicity_centre: f32,
    /// Inharmonicity distance scale.
    pub inharmonicity_distance_scale: f32,
    /// Inharmonicity smoothing, squared.
    pub inharmonicity_smoothing: f32,
    /// log10 of the inharmonicity over the key; `None` for the formula
    /// from the scalars above alone.
    pub log_inharmonicity: Option<Curve>,
}

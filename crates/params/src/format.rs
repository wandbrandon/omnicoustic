//! Value → text: numbers, tempo-sync divisions, unit labels and the special
//! words ("Off", "N/A").
use crate::table::{ARRAY_INDEX_BASE, ParamRef, Unit, kind};

/// Tempo divisions, indexed by `n − 1`.
pub static SYNC_DIVISIONS: [&str; 30] = [
    "16d", "16", "16t", "8d", "8", "8t", "4d", "4", "4t", "2d", "2", "2t", "1d", "1", "1t", "1/2d", "1/2", "1/2t",
    "1/4d", "1/4", "1/4t", "1/8d", "1/8", "1/8t", "1/16d", "1/16", "1/16t", "1/32d", "1/32", "1/32t",
];

/// Whether a formatted number carries its sign.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sign {
    /// `+` before a number that is not negative.
    Always,
    /// Only `-`.
    WhenNegative,
}
/// {fmt}'s `{:.{}F}` (`{:+.{}F}` for [`Sign::Always`]); a result
/// made only of `0 . + -` becomes `"0"`.
pub fn format_number(value: f64, sign: Sign, decimals: i32) -> String {
    let signed = sign == Sign::Always;
    let decimals = decimals.max(0) as usize;
    let text = if !value.is_finite() {
        // `F` prints infinities and NaNs in capitals, signed like numbers.
        let sign = if value.is_sign_negative() {
            "-"
        } else if signed {
            "+"
        } else {
            ""
        };
        format!("{sign}{}", if value.is_nan() { "NAN" } else { "INF" })
    } else if signed {
        format!("{value:+.decimals$}")
    } else {
        format!("{value:.decimals$}")
    };
    if text.bytes().all(|b| matches!(b, b'0' | b'.' | b'+' | b'-')) {
        return "0".into();
    }
    text
}

/// The tempo division of a sync speed, `"???"` outside 1..=30.
fn sync_division(n: u32) -> String {
    match n {
        1..=30 => SYNC_DIVISIONS[n as usize - 1].into(),
        _ => "???".into(),
    }
}

/// Whether a parameter's text ends with its unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitText {
    /// The unit follows a purely numeric text.
    Shown,
    /// The value alone.
    Hidden,
}
/// With [`UnitText::Shown`], append `" " + unit` when the text is purely numeric
/// (characters of `0123456789,.e+-/ `). The space is appended even for unit-less slots.
pub fn format_value(r: &ParamRef, value: f64, unit: UnitText) -> String {
    let with_unit = unit == UnitText::Shown;
    let p = r.0;
    // Elements 1..=4 zero: the routine never reads element 5.
    let plain = |id: u16| p[0] == id && p[1..5].iter().all(|&e| e == 0);
    if p[0] == 0 {
        return "N/A".into();
    }
    // Volume, damper noise, pedal noise and key release noise: -96 dB is Off.
    if [24, 106, 122, 123].into_iter().any(plain) && value <= -96.0 {
        return "Off".into();
    }
    // Effect parameters 174/175 at zero.
    if (p[2] == 174 || p[2] == 175) && p[3] == 0 && p[4] == 0 && value == 0.0 {
        return "Off".into();
    }
    if plain(134) && value <= -50.0 {
        return "Off".into();
    }
    let sync = (0.0..=1000.0).contains(&value);
    // The division rounds half away from zero (fcvtau) from the float value.
    let division = || sync_division((value as f32).round() as u32);
    // Sync speed (effect 165) and bounce sync speed (145).
    if p[2] == 165 && p[3] == 0 && p[4] == 0 {
        if sync {
            return division();
        }
    } else if p[0] == 145 {
        if plain(145) && sync {
            return division();
        }
        return generic(r, value, with_unit);
    } else if p[0] == 279 && p[2] == 290 {
        // Mic bus volume: -60 dB is Off.
        if value <= -60.0 && p[4] == 291 {
            return "Off".into();
        }
    } else if p[0] == 280 && p[2] == 299 {
        // Bus volume.
        if p[3] == 0 && value <= -60.0 && p[4] == 0 {
            return "Off".into();
        }
    }
    // Strike point, damper position, pinch-harmonic point (and their note
    // curve Y values): shown as a fraction of the string, "1/x".
    let fraction = plain(55) || plain(109) || plain(59) || ([56, 110, 60].contains(&p[0]) && p[2] == 286 && p[4] == 0);
    if fraction {
        if value > 1e-6 {
            return format!("1/{}", format_number(1.0 / value, crate::format::Sign::WhenNegative, 1));
        }
        return generic(r, value, with_unit);
    }
    if plain(41) {
        return format!("{:04}", value as i32);
    }
    generic(r, value, with_unit)
}

/// The general case: the slot's label for the value, else On/Off
/// for switches or the number in its display unit.
fn generic(r: &ParamRef, value: f64, with_unit: bool) -> String {
    let Some(slot) = r.slot() else {
        return String::new();
    };
    let mut text = None;
    if let crate::curve::CurveSpec::Discrete(values) = &slot.curve
        && let Some(i) = values.iter().position(|&v| v == value as f32)
        && slot.labels.len() == values.len()
    {
        text = Some(slot.labels[i].to_string());
    }
    let text = match text {
        Some(t) => t,
        None => match r.kind() {
            kind::SWITCH => if value == 0.0 { "Off" } else { "On" }.into(),
            kind::CONTINUOUS | kind::INTEGER => {
                let signed = slot.interpolator().map(|i| i.min() < 0.0).unwrap_or(false);
                let mut decimals = slot.decimals;
                let mut v = value;
                match slot.unit {
                    Unit::Percent | Unit::Percent17 => {
                        v *= 100.0;
                        decimals -= decimals.min(2);
                    }
                    Unit::SecondsAsMs => {
                        v *= 1000.0;
                        decimals -= decimals.min(3);
                    }
                    Unit::Midi127 => {
                        v *= 127.0;
                        decimals -= 2;
                    }
                    _ => {}
                }
                format_number(
                    v,
                    if signed { crate::format::Sign::Always } else { crate::format::Sign::WhenNegative },
                    decimals,
                )
            }
            _ => String::new(),
        },
    };
    if with_unit && !text.is_empty() && text.bytes().all(|b| b"0123456789,.e+-/ ".contains(&b)) {
        return format!("{text} {}", slot.unit.label());
    }
    text
}

/// Value of an array element ref such as `[Prof, ARRAY_INDEX_BASE + i]`.
pub fn element(id: u16, index: u16) -> ParamRef {
    ParamRef::new(&[id, ARRAY_INDEX_BASE + index])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_follow_fmt_fixed_and_zero_rule() {
        assert_eq!(format_number(1.234, crate::format::Sign::WhenNegative, 2), "1.23");
        assert_eq!(format_number(-0.001, crate::format::Sign::Always, 2), "0");
        assert_eq!(format_number(3.0, crate::format::Sign::Always, 1), "+3.0");
        assert_eq!(format_number(0.0, crate::format::Sign::WhenNegative, 0), "0");
    }

    #[test]
    fn volume_off_and_db() {
        let v = ParamRef::root(24);
        assert_eq!(format_value(&v, -96.0, crate::format::UnitText::Shown), "Off");
        assert_eq!(format_value(&v, -6.0, crate::format::UnitText::Shown), "-6.0 dB");
        assert_eq!(format_value(&v, 3.0, crate::format::UnitText::Shown), "+3.0 dB");
    }

    #[test]
    fn strike_point_is_a_string_fraction() {
        assert_eq!(format_value(&ParamRef::root(55), 0.125, crate::format::UnitText::Shown), "1/8.0");
    }

    #[test]
    fn switches_labels_and_seed() {
        assert_eq!(format_value(&ParamRef::root(132), 1.0, crate::format::UnitText::Shown), "On");
        assert_eq!(format_value(&ParamRef::root(132), 0.0, crate::format::UnitText::Hidden), "Off");
        assert_eq!(format_value(&ParamRef::root(41), 7.0, crate::format::UnitText::Shown), "0007");
        assert_eq!(format_value(&ParamRef::root(145), 20.0, crate::format::UnitText::Shown), "1/4");
        assert_eq!(format_value(&ParamRef::root(0), 1.0, crate::format::UnitText::Shown), "N/A");
    }

    #[test]
    fn percent_and_milliseconds_scaling() {
        // Polyphony Cpu: unit 16 (%), decimals 2 → 0 after ×100.
        assert_eq!(format_value(&ParamRef::root(4), 0.5, crate::format::UnitText::Shown), "50 %");
        // Unit-less slots still get the separating space.
        assert_eq!(format_value(&ParamRef::root(92), 0.25, crate::format::UnitText::Shown), "0.25 ");
    }
}

#![forbid(unsafe_code)]
//! The trial's parameter system, translated from the macOS 9.2.5 arm64
//! trial. Nothing from the original is executed or bundled; the tables
//! ([`entries`], [`slots`], [`state_fields`], [`data`]) were read from the
//! trial's own registry and builders, and all but
//! [`state_fields`] are RON files in `data/`, parsed on first use ([`Rows`]).
//!
//! * [`table`]: the 325-entry name table, 167 scalar properties, ParamRef
//!   resolution, internal/display names, identifiers and host ids, preset
//!   offset mapping and skin control bindings.
//! * [`curve`]: the six interpolator classes (normalized ⇄ value).
//! * [`format`](mod@format): value → text.
//! * [`store`]: lock-free store for host-visible parameters.
//! * [`hierarchy`]: each parameter's place in the instrument pipeline.

pub mod curve;
pub mod data;
pub mod entries;
pub mod format;
pub mod hierarchy;
#[rustfmt::skip] // holds a measured table, one row per line
pub mod slots;
#[rustfmt::skip] // generated from the trial's parameter list
pub mod state_fields;
pub mod store;
pub mod table;

mod rows;

pub use curve::{CurveSpec, Interpolator};
pub use format::format_value;
pub use hierarchy::{Layer, Place};
pub use rows::Rows;
pub use store::ParamStore;
pub use table::{Binding, Entry, ParamRef, Slot, Unit, bindings_for, entry, public_params};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::table::*;

    #[test]
    fn every_slot_curve_constructs_like_the_original() {
        // Each spec must rebuild the object the trial built, bit for bit.
        use crate::curve::Interpolator as I;
        use crate::slots::{MEASURED, Measured as M, SLOTS};
        assert_eq!(SLOTS.len(), 167);
        let bits = |v: &[f32]| v.iter().map(|f| f.to_bits()).collect::<Vec<_>>();
        let pairs = |v: &[(f32, f32)]| v.iter().flat_map(|&(a, b)| [a.to_bits(), b.to_bits()]).collect::<Vec<_>>();
        for (s, (offset, m)) in SLOTS.iter().zip(MEASURED.iter()) {
            assert_eq!(s.offset, *offset);
            let i = s.interpolator().unwrap_or_else(|e| panic!("{:#x}: {e:?}", s.offset));
            match (&i, m) {
                (I::Pow(c), M::Pow(f)) | (I::SignedPow(c), M::SignedPow(f)) => {
                    assert_eq!(bits(&[c.min, c.mid, c.max, c.exponent, c.linear]), bits(f), "{offset:#x}");
                }
                (I::Log(c), M::Log(f)) => {
                    assert_eq!(bits(&[c.min, c.max, c.inverse_log_range]), bits(f), "{offset:#x}");
                }
                (I::Discrete(c), M::Discrete { min, max }) => assert_eq!(bits(&[c.min, c.max]), bits(&[*min, *max])),
                (I::PiecewiseLinear(c), M::Piecewise { forward, inverse, at0, at1 }) => {
                    assert_eq!(pairs(&c.forward), pairs(forward), "{offset:#x}");
                    assert_eq!(pairs(&c.inverse), pairs(inverse), "{offset:#x}");
                    assert_eq!(bits(&[c.min, c.max]), bits(&[*at0, *at1]), "{offset:#x}");
                }
                _ => panic!("{offset:#x}: {i:?} is not the measured kind"),
            }
        }
    }

    #[test]
    fn name_table_shape() {
        assert_eq!(entries::ENTRIES.len(), 325);
        for (i, e) in entries::ENTRIES.iter().enumerate() {
            assert_eq!(e.id as usize, i);
        }
        assert_eq!(entry(24).unwrap().long, "Volume");
        assert_eq!(entry(13).unwrap().display_long, "Buff Stop Pedal");
    }

    #[test]
    fn every_scalar_root_entry_has_a_slot_or_is_a_known_gap() {
        // Kinds 1..3 resolve to a slot unless they live under a
        // container (effects, mic, bus) or are curve components.
        let mut missing = Vec::new();
        for e in &entries::ENTRIES {
            if e.is_scalar() && ParamRef::root(e.id).slot().is_none() {
                missing.push(e.id);
            }
        }
        for id in &missing {
            let r = [
                ParamRef::new(&[ID_EFFECT, ARRAY_INDEX_BASE, *id]),
                ParamRef::new(&[ID_MIC, ARRAY_INDEX_BASE, *id]),
                ParamRef::new(&[ID_BUS, ARRAY_INDEX_BASE, *id]),
                ParamRef::new(&[ID_MIC, ARRAY_INDEX_BASE, ID_MIC_BUS, ARRAY_INDEX_BASE, *id]),
                ParamRef::new(&[*id, 0, ID_Y]),
            ];
            let known = r.iter().any(|r| r.slot().is_some()) || *id == 323 /* "mid": no slot case */;
            assert!(known, "id {id} {}", entry(*id).unwrap().long);
        }
    }

    #[test]
    fn identifiers_match_the_legacy_alias_targets() {
        // Old identifiers map to these current ones.
        for (id, ident) in [
            (43, "hammer_hardness_piano"),
            (33, "unison"),
            (38, "direct_sound"),
            (82, "impedance_cutoff"),
            (13, "lute_stop_pedal"),
            (24, "volume"),
        ] {
            assert_eq!(ParamRef::root(id).identifier(), ident);
        }
        assert_eq!(ParamRef::new(&[51, ARRAY_INDEX_BASE + 2]).identifier(), "profil_3");
        assert_eq!(ParamRef::new(&[ID_EFFECT, ARRAY_INDEX_BASE, 163]).identifier(), "effect_1_switch");
        assert_eq!(
            ParamRef::new(&[ID_EFFECT, ARRAY_INDEX_BASE + 1, 166, ARRAY_INDEX_BASE + 7]).identifier(),
            "effect_2_param_8"
        );
        assert_eq!(ParamRef::new(&[ID_MIC, ARRAY_INDEX_BASE + 4, ID_X]).identifier(), "mic_5_x");
        assert_eq!(identifier("  Spectrum--Profile [1] "), "spectrum_profile_1");
    }

    #[test]
    fn public_list_is_unique_by_host_id() {
        let list = public_params();
        assert_eq!(list.len(), 215);
        let mut ids: Vec<u32> = list.iter().map(super::table::PublicParam::host_id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), list.len(), "host ids are unique");
        assert_eq!(list[0].param_ref().identifier(), "condition");
        assert_eq!(host_id("a"), 97);
        assert_eq!(host_id("ab"), 97 * 31 + 98);
    }

    #[test]
    fn display_names() {
        assert_eq!(ParamRef::new(&[51, ARRAY_INDEX_BASE]).display_name(None), "Spectrum Profile 1");
        assert_eq!(ParamRef::root(43).display_name(Some("harp")), "Plucking Brightness Piano");
        assert_eq!(ParamRef::root(43).display_name(None), "Hammer Hardness Piano");
        assert_eq!(ParamRef::new(&[152, ARRAY_INDEX_BASE + 1, 172]).display_name(None), " Wah Mix #2");
        assert_eq!(ParamRef::new(&[152, ARRAY_INDEX_BASE, 163]).display_name(None), "Wah Switch");
    }

    #[test]
    fn slot_resolution_examples() {
        let vol = ParamRef::root(24).slot().unwrap();
        assert_eq!((vol.offset, vol.unit, vol.decimals), (1608, Unit::Decibel, 1));
        let vf = ParamRef::new(&[25, ARRAY_INDEX_BASE, ID_Y]).slot().unwrap();
        assert_eq!(vf.offset, 1608);
        assert_eq!(ParamRef::new(&[25, ARRAY_INDEX_BASE, ID_X]).slot().unwrap().offset, CURVE_X_SLOT);
        let wah = ParamRef::new(&[ID_EFFECT, ARRAY_INDEX_BASE, 172]).slot().unwrap();
        assert!(wah.interpolator().is_ok());
        assert_eq!(ParamRef::root(24).state_field(), Some((4488, 1)));
    }

    #[test]
    fn preset_offsets_land_on_parameters() {
        // Preset offsets as the preset reader stores them.
        let (e, t) = preset_field(5016).unwrap();
        assert_eq!((e.long, t), ("Condition", 1));
        assert_eq!(preset_field(3904).unwrap().0.long, "String Length");
        assert_eq!(preset_field(3912).unwrap().0.long, "Strings Length Fine");
        assert_eq!(preset_field(1136).unwrap().0.long, "Unison");
    }
}

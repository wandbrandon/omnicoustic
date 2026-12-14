//! The recovered parameter table and the lookups the original performs on it.
//!
//! * Names: the entry table ([`crate::entries`], `data/entries.ron`).
//! * Values: the scalar properties (unit, default, decimals, curve)
//!   ([`crate::slots`], `data/slots.ron`).
//! * A [`ParamRef`] maps to its scalar property, a root id to its field in
//!   the user-parameter state, and a path to its names and identifier.
use crate::curve::{CurveError, CurveSpec, Interpolator};
use crate::data;
use serde::Deserialize;

/// One name-table entry.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Entry {
    pub(crate) id: u16,
    pub short: &'static str,
    pub long: &'static str,
    /// Equal to `short` unless the table sets it.
    pub display_short: &'static str,
    pub display_long: &'static str,
    /// Raw kind; 1, 2 and 3 are scalars.
    pub(crate) kind: u32,
    /// First displayed array index (`[%d]`, ` %d`).
    pub(crate) index_base: u32,
    /// Map from instrument class to display name, grouped by name
    /// (`;`-separated classes).
    pub(crate) instrument_names: Vec<(&'static str, &'static str)>,
}

/// Raw `kind` values of [`Entry`].
pub mod kind {
    pub const CONTINUOUS: u32 = 1;
    pub const INTEGER: u32 = 2;
    pub const SWITCH: u32 = 3;
    pub const ARRAY: u32 = 6;
    pub const INVALID: u32 = 13;
}

impl Entry {
    pub fn is_scalar(&self) -> bool {
        matches!(self.kind, 1..=3)
    }
}

/// Unit code of a slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum Unit {
    None0,
    Count,
    Index,
    Seconds,
    Milliseconds,
    /// Stored in seconds, displayed in ms (×1000).
    SecondsAsMs,
    Hertz,
    Cents,
    MidiNote,
    Decibel,
    DecibelPerSecond,
    Plain11,
    Metre,
    Centimetre,
    MetrePerSecond,
    Degree,
    /// Stored 0..1, displayed ×100.
    Percent,
    /// Unit code 17: no label, displayed ×100.
    Percent17,
    /// Unit code 18: no label, displayed ×127.
    Midi127,
}

impl Unit {
    pub fn code(self) -> u32 {
        self as u32
    }

    pub fn label(self) -> &'static str {
        match self {
            Unit::Seconds => "s",
            Unit::Milliseconds | Unit::SecondsAsMs => "ms",
            Unit::Hertz => "Hz",
            Unit::Cents => "cents",
            Unit::Decibel => "dB",
            Unit::DecibelPerSecond => "dB/s",
            Unit::Metre => "m",
            Unit::Centimetre => "cm",
            Unit::MetrePerSecond => "m/s",
            Unit::Degree => "\u{b0}",
            Unit::Percent => "%",
            _ => "",
        }
    }
}

/// A scalar property: unit, default, display decimals and value curve.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(bound(deserialize = "'de: 'static"))]
pub struct Slot {
    /// Offset inside the registry (identifies the slot).
    pub(crate) offset: u32,
    pub(crate) unit: Unit,
    pub default: f32,
    /// Values combine by multiplication, not addition.
    pub(crate) multiplicative: bool,
    /// Decimals for display (2 unless set).
    pub(crate) decimals: i32,
    /// Number of precomputed values, when set.
    pub(crate) steps: Option<u32>,
    pub curve: CurveSpec,
    /// Display labels of the discrete slots.
    pub(crate) labels: Vec<&'static str>,
}

impl Slot {
    /// Builds the slot's interpolator from its curve.
    ///
    /// # Errors
    ///
    /// The slot's curve fails its checks; see [`CurveSpec::build`].
    pub fn interpolator(&self) -> Result<Interpolator, CurveError> {
        self.curve.build()
    }
}

/// Up to six path elements; ids are below `ARRAY_INDEX_BASE`, array indices are
/// `ARRAY_INDEX_BASE + i`, and 0 terminates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct ParamRef(pub [u16; 6]);

/// Array element `i` of a parameter is the path element `ARRAY_INDEX_BASE + i`.
pub const ARRAY_INDEX_BASE: u16 = 4096;
pub const ID_EFFECT: u16 = 150;
pub const ID_MIC: u16 = 279;
pub const ID_BUS: u16 = 280;
pub const ID_MIC_BUS: u16 = 290;
pub const ID_X: u16 = 285;
pub const ID_Y: u16 = 286;
/// X knots of every note curve use this slot (MIDI note 0..127).
pub const CURVE_X_SLOT: u32 = 728;

/// Which names a parameter is listed under.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Names {
    /// The names shown to the user, joined by spaces.
    Display,
    /// The short and long identifiers, joined by dots.
    Identifier,
}

impl ParamRef {
    pub fn new(path: &[u16]) -> Self {
        let mut p = [0u16; 6];
        p[..path.len()].copy_from_slice(path);
        ParamRef(p)
    }

    pub fn root(id: u16) -> Self {
        Self::new(&[id])
    }

    pub fn elements(&self) -> impl Iterator<Item = u16> + '_ {
        self.0.iter().copied().take_while(|&e| e != 0)
    }

    /// Kind of the last element; for a trailing index, 1 when
    /// its owner is an array (kind 6), 2 for kind 7, else invalid.
    pub fn kind(&self) -> u32 {
        let path: Vec<u16> = self.elements().collect();
        let Some(&last) = path.last() else {
            return kind::INVALID;
        };
        if last < ARRAY_INDEX_BASE {
            return entry(last).map(|e| e.kind).unwrap_or(kind::INVALID);
        }
        let owner = path.len().checked_sub(2).map(|i| path[i]).unwrap_or(0);
        match entry(owner).map(|e| e.kind) {
            Some(kind::ARRAY) => 1,
            Some(7) => 2,
            _ => kind::INVALID,
        }
    }

    /// The scalar property holding this parameter's range.
    pub fn slot(&self) -> Option<&'static Slot> {
        slot_by_offset(self.slot_offset()?)
    }

    /// Reads elements 0..4; `[id, i, X]` and
    /// `[id, i, Y]` of a curve parameter give its x and y slots.
    fn slot_offset(&self) -> Option<u32> {
        let [p0, p1, p2, p3, p4, _] = self.0;
        let curve = |x: u32, y: u32| match p2 {
            ID_X => Some(x),
            ID_Y => Some(y),
            _ => None,
        };
        let key_curve = |y: u32| curve(CURVE_X_SLOT, y);
        let root = p2 == 0 && p3 == 0 && p4 == 0;
        Some(match p0 {
            1 => 904,
            2 => 992,
            3 => 1080,
            4 | 321 => 288,
            5
            | 16
            | 73..=78
            | 100
            | 101
            | 128
            | 129
            | 132
            | 142
            | 144
            | 252
            | 260
            | 269
            | 270
            | 272
            | 273
            | 276
            | 281
            | 282
            | 305
            | 314
            | 322 => 24,
            19 | 32 | 92 | 93 | 108 | 131 => 112,
            7..=15 | 17 | 18 => 1168,
            20 => 1256,
            21 => 1344,
            22 => 1432,
            23 => 1520,
            24 => 1608,
            25 => return key_curve(1608),
            26 => 1696,
            27 => 1784,
            28 => 1872,
            29 => return key_curve(1960),
            30 => 2048,
            31 => return key_curve(2136),
            33 => 2224,
            34 => return key_curve(2224),
            35 => 2312,
            36 => return key_curve(2312),
            37 => 2400,
            38 => 2488,
            39 => return key_curve(2488),
            40 => 2576,
            41 => 2664,
            42 => 2752,
            43 => 2840,
            44 => return key_curve(2840),
            45 => 2928,
            46 => return key_curve(2928),
            47 => 3016,
            48 => return key_curve(3016),
            49 => 3104,
            50 => return key_curve(3104),
            53 => 3368,
            54 => return key_curve(3368),
            55 => 3544,
            56 => return key_curve(3544),
            57 => 3456,
            58 => return key_curve(3456),
            59 => 3632,
            60 => return key_curve(3632),
            61 => 3720,
            62 => return key_curve(3720),
            63 => 3808,
            64 => return key_curve(3808),
            65 => 3896,
            66 => return key_curve(3896),
            67 => 3984,
            68 => return key_curve(3984),
            69 => 4072,
            70 => return key_curve(4072),
            71 | 72 => 4160,
            79 => 4248,
            80 => 4336,
            81 => return key_curve(4336),
            82 => 4424,
            83 => return key_curve(4424),
            84 => 4512,
            85 => return key_curve(4512),
            86 => 4600,
            87 => return key_curve(4600),
            88 => 4688,
            89 => return key_curve(4688),
            90 => 4776,
            91 => return key_curve(4776),
            94 => 4864,
            95 => return key_curve(4864),
            96 => 4952,
            97 => return key_curve(4952),
            98 => 5040,
            99 => 5128,
            102 => 5216,
            103 => return key_curve(5216),
            104 => 5304,
            105 => return key_curve(5304),
            106 => 5392,
            107 => return key_curve(5392),
            109 => 5568,
            110 => return key_curve(5568),
            111 => 5656,
            112 => 5744,
            113 => return key_curve(5744),
            114 | 116 => 5832,
            115 | 117 => return key_curve(5832),
            122 => 6184,
            123 => 6272,
            124 => return key_curve(6272),
            125 => 6360,
            126 => return key_curve(6360),
            127 => 6448,
            130 => 6536,
            133 => 6624,
            134 => 6712,
            135 => 6800,
            136 => 6888,
            137 => 6976,
            138 => 7064,
            139 => 7152,
            140 => 7240,
            141 => 7328,
            143 => 7416,
            145 => 13136,
            146 => 7504,
            147 => 7592,
            148 => 7680,
            149 => 7768,
            253 => 12344,
            254 => 12432,
            255 => 12520,
            256 => 13224,
            257 | 265 => 200,
            258 => 12608,
            259 | 268 => 640,
            261 => 12696,
            262 => return key_curve(12696),
            263 => 12784,
            264 => return key_curve(12784),
            266 => 12872,
            267 => return key_curve(12872),
            271 => 5920,
            274 => 13048,
            275 => 12960,
            277 => 13312,
            278 => 13400,
            // Mic: [Mic, i, id] and [Mic, i, MicBus, j, id].
            ID_MIC => match p2 {
                283 | 284 => 24,
                285 => 13488,
                286 => 13576,
                287 => 13664,
                288 | 289 => 14104,
                ID_MIC_BUS => match p4 {
                    291 => 13752,
                    292 => 13928,
                    293 | 294 | 297 | 298 => 24,
                    295 | 296 => 13840,
                    _ => return None,
                },
                _ => return None,
            },
            ID_BUS => match p2 {
                299 => 13752,
                300 => 13928,
                _ => return None,
            },
            // Reads element 1, not 2.
            301 => match p1 {
                285 => 13488,
                286 => 13576,
                287 => 13664,
                _ => return None,
            },
            302 => 14016,
            303 => 14104,
            304 => return curve(14192, 14280),
            306 => return curve(14192, 14368),
            307 => return curve(14192, 14456),
            308 | 311..=313 | 315..=317 => match (p2, p0) {
                (ID_X, _) => 14544,
                (_, 313) => 14720,
                _ => 14632,
            },
            309 => 14808,
            310 => return key_curve(14808),
            318 => 14544,
            319 | 320 => 464,
            6 if root => 112,
            51 if root => 3192,
            52 => match (p2, p4) {
                (324, ID_X) => CURVE_X_SLOT,
                (324, ID_Y) => 3280,
                _ => return None,
            },
            118 | 121 if root => 24,
            119 if root => 6008,
            120 if root => 6096,
            // [Effect type, i, id]
            150..=162 => match p2 {
                163 | 164 | 169 | 209 | 213 | 231 | 236 | 241 | 246 | 251 => 24,
                165 => 13136,
                166 | 189 | 197 => 112,
                167 => 7856,
                168 => 7944,
                170 => 13224,
                171 => 376,
                172 => 8032,
                173 | 187 => 8120,
                174 => 8208,
                175 | 192 => 8296,
                176 => 8384,
                177 => 8472,
                178 => 8560,
                179 => 8648,
                180 => 8736,
                181 => 8824,
                182 | 188 => 8912,
                183 => 9000,
                184 => 9088,
                185 => 9176,
                186 => 9264,
                190 | 193 => 9352,
                191 => 9440,
                194 => 9528,
                195 => 9616,
                196 => 9704,
                198 | 199 => 288,
                200 => 9792,
                201 => 9880,
                202..=204 => 9968,
                205 => 10056,
                206 => 10232,
                207 => 10144,
                208 => 10320,
                210 => 10408,
                211 => 10496,
                212 => 10584,
                214 => 10672,
                215 => 10760,
                216 => 10848,
                217 => 10936,
                218 => 11024,
                219 => 11112,
                220 => 11200,
                221 => 11288,
                222 => 11376,
                223 => 11464,
                224 => 11552,
                225 => 11640,
                226 => 11728,
                227 | 232 | 237 | 242 | 247 => 11816,
                228 | 233 | 238 | 243 | 248 => 12168,
                229 | 234 | 239 | 244 | 249 => 11992,
                230 | 235 | 240 | 245 | 250 => 12256,
                _ => return None,
            },
            _ => return None,
        })
    }

    /// Field offset and type of the root id in the user state.
    pub fn state_field(&self) -> Option<(u32, u8)> {
        crate::state_fields::STATE_FIELDS.iter().find(|(k, _, _)| *k == self.0[0]).map(|(_, o, t)| (*o, *t))
    }

    /// The names of this ref, `(short, long)`. Internal names
    /// ([`Names::Identifier`]) join the elements' short and long names with
    /// `.` and print indices as `[%d]`; display names join the display
    /// names (or the instrument's own name, for both) with spaces and print
    /// indices as ` %d`, counted from the owner's index base. In display
    /// mode an effect container's ref (`[151..=162, instance, ...]`) leaves
    /// out its container (unless the parameter is a switch, 163..=165) and
    /// its instance, then adds ` #n` for instances after the first.
    ///
    /// # Panics
    ///
    /// Only on a bug here: every id in a ref is in the name table, and an array index follows an
    /// id.
    pub fn names(&self, names: Names, instrument: Option<&str>) -> (String, String) {
        let display = names == Names::Display;
        let p = self.0;
        let effect = (151..151 + 12).contains(&p[0]);
        let skip_instance = effect && display && p[1] >= ARRAY_INDEX_BASE;
        let skip_container = skip_instance && !(163..=165).contains(&p[2]);
        let instrument = instrument.filter(|i| !i.is_empty());
        let (mut short, mut long) = (String::new(), String::new());
        let mut owner: Option<&Entry> = None;
        for (i, &e) in p.iter().enumerate() {
            if (i == 0 && skip_container) || (i == 1 && skip_instance) {
                continue;
            }
            if e == 0 {
                break;
            }
            if e < ARRAY_INDEX_BASE {
                let entry = entry(e).expect("param_ref.cc: id within the name table");
                // By position, so a name whose container is left out starts
                // with the separator.
                if i != 0 {
                    let sep = if display { ' ' } else { '.' };
                    short.push(sep);
                    long.push(sep);
                }
                let (s, l) = match (display, instrument) {
                    (false, _) => (entry.short, entry.long),
                    (true, None) => (entry.display_short, entry.display_long),
                    (true, Some(i)) => {
                        let n = instrument_name(entry, i).unwrap_or(entry.display_long);
                        (n, n)
                    }
                };
                short.push_str(s);
                long.push_str(l);
                owner = Some(entry);
            } else {
                let base = owner.expect("an index follows an id").index_base;
                let n = (e as u32).wrapping_add(base).wrapping_sub(ARRAY_INDEX_BASE as u32) as i32;
                let text = if display { format!(" {n}") } else { format!("[{n}]") };
                short.push_str(&text);
                long.push_str(&text);
            }
        }
        if skip_instance && p[1] > ARRAY_INDEX_BASE {
            let container = entry(p[0]).expect("param_ref.cc: id within the name table");
            assert_eq!(container.index_base, 1, "an effect container counts from 1");
            let text = format!(" #{}", p[1] as i32 - (ARRAY_INDEX_BASE as i32 - 1));
            short.push_str(&text);
            long.push_str(&text);
        }
        (short, long)
    }

    /// The internal long name, or the short one when the long
    /// one is longer than `max` bytes.
    pub fn internal_name_within(&self, max: u32) -> String {
        let (short, long) = self.names(crate::table::Names::Identifier, None);
        if long.len() as u64 > max as u64 { short } else { long }
    }

    /// The long display name.
    pub fn display_name(&self, instrument: Option<&str>) -> String {
        self.names(crate::table::Names::Display, instrument).1
    }

    /// The stable text identifier of a host parameter (e.g.
    /// `hammer_hardness_piano`), from the internal name of at most 255 bytes.
    pub fn identifier(&self) -> String {
        identifier(self.internal_name_within(255))
    }

    /// Hash of the identifier; unique across the host list.
    pub fn host_id(&self) -> u32 {
        host_id(self.identifier())
    }
}

/// The instrument's own name for an entry, keyed by instrument class.
fn instrument_name(entry: &Entry, instrument: &str) -> Option<&'static str> {
    entry
        .instrument_names
        .iter()
        .find(|(classes, _)| classes.split(';').any(|c| c == instrument))
        .map(|(_, name)| *name)
}

/// ASCII letters lowercased and digits kept, any other byte
/// `_`, runs of `_` collapsed, leading and trailing `_` dropped. At least two
/// bytes must remain.
///
/// # Panics
///
/// When fewer than two bytes remain after the letters and numerals are kept, so a name with none.
pub fn identifier(name: impl AsRef<[u8]>) -> String {
    let mut out = String::new();
    let mut previous = b'_';
    for &b in name.as_ref() {
        let c = b.to_ascii_lowercase();
        let c = if c.is_ascii_lowercase() || c.is_ascii_digit() { c } else { b'_' };
        if c != b'_' || previous != b'_' {
            out.push(c as char);
        }
        previous = c;
    }
    while out.ends_with('_') {
        out.pop();
    }
    assert!(out.len() > 1, "public_parameters.cc: identifier of two bytes or more");
    out
}

/// `h = 31 h + c` over the ASCII bytes, masked to 31 bits.
///
/// # Panics
///
/// When `identifier` holds a byte outside ASCII.
pub fn host_id(identifier: impl AsRef<[u8]>) -> u32 {
    let mut h: i32 = 0;
    for &b in identifier.as_ref() {
        assert!(b < 0x80, "string_utils.cc: ASCII only");
        h = h.wrapping_mul(31).wrapping_add(b as i32);
    }
    (h as u32) & 0x7fff_ffff
}

pub fn entry(id: u16) -> Option<&'static Entry> {
    crate::entries::ENTRIES.get(id as usize)
}

pub fn slot_by_offset(offset: u32) -> Option<&'static Slot> {
    crate::slots::SLOTS.iter().find(|s| s.offset == offset)
}

/// Host-visible parameter.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct PublicParam {
    /// 1, 2 for two design entries, 3 for the first bus's volume and pan.
    pub(crate) flags: u32,
    pub(crate) path: [u16; 6],
    /// Group string (fourth argument).
    pub(crate) group: &'static str,
    /// Identifier the entry asserts ("" for none): the bus and mic-bus
    /// mixer entries.
    pub(crate) name: &'static str,
}

impl PublicParam {
    pub fn param_ref(&self) -> ParamRef {
        ParamRef(self.path)
    }

    /// The entry's own name if it has one, else the ref's identifier.
    pub fn identifier(&self) -> String {
        if self.name.is_empty() { self.param_ref().identifier() } else { self.name.to_string() }
    }

    /// The host id: hash of [`Self::identifier`].
    pub fn host_id(&self) -> u32 {
        host_id(self.identifier())
    }
}

/// The public list in host order; the position is the host index.
pub fn public_params() -> &'static [PublicParam] {
    &data::PUBLIC
}

/// Map a factory/user preset `StatePrefix` offset (resource-parser) to the
/// root parameter whose state field sits at `offset + PRESET_BASE`.
pub fn preset_field(offset: u32) -> Option<(&'static Entry, u8)> {
    let state = offset.checked_add(crate::state_fields::PRESET_BASE)?;
    crate::state_fields::STATE_FIELDS
        .iter()
        .find(|(_, o, _)| *o == state)
        .and_then(|(id, _, t)| entry(*id).map(|e| (e, *t)))
}

/// How a skin control builds its [`ParamRef`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum RefShape {
    /// `[id]`
    Plain,
    /// `[id, ARRAY_INDEX_BASE + index]`
    Indexed,
    /// `[Effect, ARRAY_INDEX_BASE + slot, id]` (effect panels)
    Effect,
    /// `[Effect, ARRAY_INDEX_BASE + slot, Param, ARRAY_INDEX_BASE + index]` (generic effect)
    EffectParam,
    /// `[Mic, ARRAY_INDEX_BASE + mic, Bus, ARRAY_INDEX_BASE + bus, id]` (mixer strips)
    MicBus,
    /// `[Bus, ARRAY_INDEX_BASE + bus, id]` (bus strips)
    Bus,
}

/// A slider control from `interface.build.xml` bound to a parameter.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct Binding {
    /// Slider `id` or `name` attribute.
    pub control: &'static str,
    pub(crate) shape: RefShape,
    pub(crate) id: u16,
    /// Fixed index for [`RefShape::Indexed`]/[`RefShape::EffectParam`].
    pub(crate) index: Option<u16>,
    /// Fine-tune ParamRef id (XUIParamSliderWithFineTune 5th argument), or 0.
    pub(crate) fine: u16,
    pub(crate) class: &'static str,
}

impl Binding {
    /// The ParamRef for this control; `instance` selects the effect slot,
    /// mic, bus or array element where the shape needs one.
    pub fn param_ref(&self, instance: u16, sub: u16) -> ParamRef {
        let id = self.id;
        match self.shape {
            RefShape::Plain => ParamRef::root(id),
            RefShape::Indexed => ParamRef::new(&[id, ARRAY_INDEX_BASE + self.index.unwrap_or(instance)]),
            RefShape::Effect => ParamRef::new(&[ID_EFFECT, ARRAY_INDEX_BASE + instance, id]),
            RefShape::EffectParam => ParamRef::new(&[
                ID_EFFECT,
                ARRAY_INDEX_BASE + instance,
                id,
                ARRAY_INDEX_BASE + self.index.unwrap_or(sub),
            ]),
            RefShape::MicBus => {
                ParamRef::new(&[ID_MIC, ARRAY_INDEX_BASE + instance, ID_MIC_BUS, ARRAY_INDEX_BASE + sub, id])
            }
            RefShape::Bus => ParamRef::new(&[ID_BUS, ARRAY_INDEX_BASE + instance, id]),
        }
    }
}

/// All bindings of a skin control (some controls are reused, e.g.
/// `comp_mix` in both compressor panels).
pub fn bindings_for(control: &str) -> impl Iterator<Item = &'static Binding> + '_ {
    data::BINDINGS.iter().filter(move |b| b.control == control)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The resolver against the original's, compiled in a harness, over the
    /// refs `[p0, p1, p2, p3, p4, 0]` (every id and index in p0 and p2, the compared constants in p1, p3, p4): FNV-1a of
    /// the offsets (0xffffffff for none), in the harness's order.
    #[test]
    fn resolver_matches_the_compiled_decompile() {
        const P1: [u16; 7] = [0, ARRAY_INDEX_BASE, 284, 285, 286, 287, 288];
        const P3: [u16; 3] = [0, ARRAY_INDEX_BASE, 1];
        const P4: [u16; 16] =
            [0, ARRAY_INDEX_BASE, 285, 286, 290, 291, 292, 293, 294, 295, 296, 297, 298, 299, 324, 284];
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for p0 in 0..327u16 {
            for p2 in 0..=327u16 {
                let p2 = if p2 == 327 { ARRAY_INDEX_BASE } else { p2 };
                for p1 in P1 {
                    for p3 in P3 {
                        for p4 in P4 {
                            let o = ParamRef([p0, p1, p2, p3, p4, 0]).slot_offset().unwrap_or(u32::MAX);
                            for b in o.to_le_bytes() {
                                h = (h ^ b as u64).wrapping_mul(0x100_0000_01b3);
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(h, 0xbdc7_897b_04aa_03fa);
    }
}

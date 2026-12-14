//! Dampers: each key's damper position, the governor that brings a damped
//! string down within its damping time, and the per-mode damping it applies.
use super::*;
use dsp::math::DB_TO_LN_F64;

/// ln(1/127) as f32: the release-velocity exponent is measured against a 127-fold range.
const LN_RECIPROCAL_127: f32 = -4.844_187_3;

/// Per-key damper configuration.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KeyDamperConfig {
    /// Key ≤ last damper (a preset value, or the model's when that is −1).
    /// A key without a damper keeps every damper position at 1.
    pub has_damper: bool,
    /// The preset's Mute curve at the key.
    pub mute_offset: f32,
    /// Model curve at the key (buff-stop reach).
    pub buff_offset: f32,
    /// Shortest and longest damper fall time, seconds (model curves).
    pub fall_min: f32,
    pub fall_max: f32,
    /// Level dependence of the fall time (model curve).
    pub level_shape: f32,
}

/// One damper of a key.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Damper {
    /// `[0]`: position after every limit, 1 = lifted, 0 = on the string.
    pub(crate) position: f32,
    /// `[1]`: position before the buff-stop limit.
    pub(crate) before_buff: f32,
    pub(crate) motion: DamperMotion,
}

/// How a damper moves.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DamperMotion {
    /// Holders still press the key (one bit per source, never none); the
    /// damper lifts at `lift` per second.
    Held { holders: u32, lift: f32 },
    /// Every holder let go, but by a forced release, which does not let a
    /// damper fall that was not falling (the sostenuto let go while its key
    /// was down): it keeps lifting at `lift` until a plain release.
    Released { lift: f32 },
    /// Falling at `speed` per second (negative).
    Falling { speed: f32 },
}

impl DamperMotion {
    /// Speed per second; negative while falling.
    pub fn speed(self) -> f32 {
        match self {
            DamperMotion::Held { lift, .. } | DamperMotion::Released { lift } => lift,
            DamperMotion::Falling { speed } => speed,
        }
    }

    /// The holder bits still pressing the key (0 unless held).
    pub fn holders(self) -> u32 {
        match self {
            DamperMotion::Held { holders, .. } => holders,
            _ => 0,
        }
    }
}

impl Damper {
    /// A new damper starts lifted when the key has no damper, held by
    /// `holder` and lifting at `lift` from the note-on. (A damper with the
    /// same key and holder ids is reused and moved to the front instead; a
    /// node taken from the free list keeps its old `[1]`, which this starts
    /// at 0.)
    pub fn new(config: &KeyDamperConfig, lift: f32, holder: u32) -> Self {
        Self {
            position: if config.has_damper { 0.0 } else { 1.0 },
            before_buff: 0.0,
            motion: DamperMotion::Held { holders: 1 << (holder & 31), lift },
        }
    }

    /// `holder` presses the key again: the damper lifts at `lift`.
    pub fn press(&mut self, holder: u32, lift: f32) {
        let holders = self.motion.holders() | 1 << holder;
        self.motion = DamperMotion::Held { holders, lift };
    }

    /// Some holder still presses the key.
    pub fn is_held(&self) -> bool {
        self.motion.holders() != 0
    }

    /// `holder` still presses the key.
    pub fn held_by(&self, holder: u32) -> bool {
        self.motion.holders() & (1 << holder) != 0
    }

    /// The speed is below 0. The voices read falling and
    /// [`lifting`](Self::lifting) off the speed, so a released damper that
    /// is not falling still counts as the key held for them (a NaN fall
    /// speed counts as neither).
    pub fn falling(&self) -> bool {
        self.motion.speed() < 0.0
    }

    /// The speed is 0 or more.
    pub fn lifting(&self) -> bool {
        self.motion.speed() >= 0.0
    }
}

/// What a release does to a damper its last holder let go of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fall {
    /// The damper starts falling at the release's time.
    Start,
    /// Only a damper already falling takes the release's time; one that
    /// was not is left [`Released`](DamperMotion::Released).
    Retime,
}

/// Release of `mask` on a damper. When no holder is left the
/// damper starts falling: `speed = -1 / T`, with
/// `T = clamp(base / v^e, fall_min, fall_max)`, `e = ln(fall_min / fall_max) / ln(1/127)`,
/// `base = fall_min · fma(level_shape − 1, g⁴, 1)` from the voice level `g`
/// when `level_shape ≠ 1`, and `v` the note-off response (0 counts as 1);
/// the final clamp keeps NaN. Returns true when the damper started falling.
pub fn release(
    config: &KeyDamperConfig,
    damper: &mut Damper,
    mask: u32,
    release_velocity: f32,
    fall: Fall,
    voice_level: Option<f32>,
) -> bool {
    if let DamperMotion::Held { holders, lift } = damper.motion {
        let left = holders & !mask;
        if left != 0 {
            damper.motion = DamperMotion::Held { holders: left, lift };
            return false;
        }
        damper.motion = DamperMotion::Released { lift };
    }
    if fall == Fall::Retime && !damper.falling() {
        return false;
    }
    let v = if release_velocity == 0.0 { 1.0 } else { release_velocity };
    let lo = config.fall_min;
    let mut t = lo;
    if config.level_shape != 1.0
        && let Some(g) = voice_level
    {
        let g2 = g * g;
        t = lo * (config.level_shape + -1.0).mul_add(g2 * g2, 1.0);
    }
    if v != 1.0 {
        let vc = minss(1.0, maxss(MIN_RELEASE_VELOCITY, v));
        let e = (lo / config.fall_max).ln() / LN_RECIPROCAL_127;
        t *= 1.0 / vc.powf(e);
    }
    let t = minss(config.fall_max, if t < lo { lo } else { t });
    damper.motion = DamperMotion::Falling { speed: -1.0 / t };
    true
}

/// Manager-level inputs of the per-block damper update.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DamperPedals {
    /// [`PedalState::damper_sustain`].
    pub sustain: f32,
    /// The sustain is on/off ([`SustainKind::OnOff`]): down, it lifts
    /// every key.
    pub on_off: bool,
    /// The buff-stop pedal position.
    pub buff_stop: f32,
    /// The preset's Mute (an event can rewrite it).
    pub mute: f32,
    /// The model's share taken off the mute: the limit is
    /// (Mute + the key's Mute curve)·(1 − this).
    pub mute_reduction: f32,
}

/// First pass: advance each damper of one key by `dt` (inferred to be the
/// block length in seconds), apply the mute and buff-stop limits and the
/// sostenuto latches. Returns the largest position (the key's lift; 1
/// while an on/off sustain is down, as the trial's key update returns,
/// 0x1001b2c50), together with the mute limit used by [`voice_damper`].
pub fn advance_key(
    config: &KeyDamperConfig,
    dampers: &mut [Damper],
    dt: f32,
    pedals: &DamperPedals,
    sostenuto_latched: bool,
    super_latched: bool,
) -> KeyLimits {
    let mut mute = clamp01((pedals.mute + config.mute_offset) * (1.0 - pedals.mute_reduction));
    let buff = clamp01(pedals.buff_stop * (1.0 - config.buff_offset));
    if mute < 0.01 {
        mute = 0.0;
    }
    let mut lift = if super_latched { 1.0 } else { 0.0 };
    for d in dampers.iter_mut() {
        let p = if !config.has_damper {
            d.before_buff = 1.0;
            d.position = 1.0;
            1.0
        } else {
            if !sostenuto_latched {
                if dt != 0.0 {
                    d.position = maxss(0.0, dt.mul_add(d.motion.speed(), d.position));
                }
            } else {
                d.position = 1.0;
            }
            let mut q = d.position;
            if 1.0 - mute < q {
                q = 1.0 - mute;
                d.position = q;
            }
            d.before_buff = q;
            if 1.0 - buff < q {
                q = 1.0 - buff;
                d.position = q;
            }
            q
        };
        lift = if lift < p { p } else { lift };
    }
    if pedals.on_off && pedals.sustain > 0.5 {
        lift = 1.0;
    }
    KeyLimits { lift, mute }
}

/// The key's lift (its largest damper position) and the mute limit
/// [`voice_damper`] reads.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KeyLimits {
    pub lift: f32,
    pub mute: f32,
}

/// Damper state handed to a voice, applied at the
/// start of its next block by [`VoiceDamper::apply`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PendingDamper {
    /// Damper lift seen by the voice.
    pub(crate) value: f32,
    /// Damper engaged.
    pub(crate) engaged: bool,
    /// Key still held ([`Damper::lifting`]).
    pub(crate) key_held: bool,
    /// The buff stop reaches the voice ([`buffs`]).
    pub buffed: bool,
}

/// The buff stop takes hold of a voice once it is down past 0.1 while the
/// voice's damper is lifted above 0.999 − buff (always, on a key without
/// damper). It stays for the voice's life: its blooming stops, its damper
/// touches the string at its end, and a voice struck under it has no
/// damper noise (the trial's voice loop 0x1001b2c50 and damper apply
/// 0x1001de258; the governor 0x100297764 scales the bloom by 1 − the mark).
pub fn buffs(buff_stop: f32, lift: f32) -> bool {
    0.1 < buff_stop && 0.999 - buff_stop < lift
}

/// What the damper pass does to one voice of a damper.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum VoiceDamperUpdate {
    Pending(PendingDamper),
    /// A newer voice on the same damper is more than 1.5 times louder:
    /// the voice is faded out.
    Kill,
}

/// Per-voice inputs of the damper pass.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VoiceDamperInputs {
    /// The voice was re-taken by a re-strike; the sustain no longer holds
    /// it.
    pub detached: bool,
    /// The key was pressed again after every holder had let its damper
    /// go: the voice stays on that damper, down on the string and falling,
    /// while the press lifts a new one for the new voice.
    pub left_behind: bool,
    /// The super sostenuto holds the voice: its damper is lifted, whatever
    /// else.
    pub hold: bool,
    /// Loudness of this voice and of the previous (newer) voice on the same
    /// damper, for the 1.5× rule.
    pub loudness: f32,
    pub newer_loudness: Option<f32>,
    /// The buff stop's position.
    pub buff_stop: f32,
    /// The voice follows the buff stop: its damper takes the buff limit
    /// and the buff stop can take hold of it ([`buffs`]). The trial's voice
    /// kind (note array +0x578, from 0x1000b21e8): on for an instrument of
    /// one layer, else the preset's switch for the layer (hooked: Giusti's
    /// two registers on, Ruckers L8' + U8' only U8').
    pub follows_buff: bool,
}

/// Second pass: the voice takes its key's damper position and the sustain
/// (0 once detached). A voice that follows the buff stop takes the position
/// with the buff limit and the sustain as `sustain·(1 − 0.08·buff)`; another
/// the position before the limit (the trial's voice loop 0x1001b2c50).
/// Engaged below 0.999 when the damper falls or the mute is below 0.999 (in
/// double). A hold overrides. A voice left behind on its key's let-go
/// damper reads it at 0, falling (hooked on Clavinet D6 Basic, C4 let go
/// and struck again 5 ms later: the old voice's lift 0.47 → 0 at the
/// re-strike, its damping 7.2 then 136 /s, where the new press lifts the
/// key's damper back to 1 for the new voice).
pub fn voice_damper(damper: &Damper, limits: &KeyLimits, sustain: f32, voice: &VoiceDamperInputs) -> VoiceDamperUpdate {
    let (buff, position) =
        if voice.follows_buff { (voice.buff_stop, damper.position) } else { (0.0, damper.before_buff) };
    let (position, falling) = if voice.left_behind { (0.0, true) } else { (position, damper.falling()) };
    let d = if voice.detached { 0.0 } else { sustain * (1.0 - 0.08 * buff) };
    let v = minss(1.0, maxss(d, position));
    const LIFTED: f64 = 0.999;
    let engaged = (v as f64) < LIFTED && (falling || (limits.mute as f64) < LIFTED);
    if voice.hold {
        let buffed = buffs(buff, 1.0);
        return VoiceDamperUpdate::Pending(PendingDamper { value: 1.0, engaged: false, key_held: true, buffed });
    }
    if let Some(newer) = voice.newer_loudness
        && engaged
        && newer * 1.5 > voice.loudness
    {
        return VoiceDamperUpdate::Kill;
    }
    VoiceDamperUpdate::Pending(PendingDamper { value: v, engaged, key_held: damper.lifting(), buffed: buffs(buff, v) })
}

/// Voice damper fields read by the governor setters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VoiceDamper {
    /// Damper lift in [0, 1]; 1 at note-on (0 in mode 2).
    pub value: f32,
    pub engaged: bool,
    pub key_held: bool,
}

impl VoiceDamper {
    /// Lifted, not engaged, key held.
    pub const AT_NOTE_ON: VoiceDamper = VoiceDamper { value: 1.0, engaged: false, key_held: true };

    /// Main path (no extra clamps or bounce term): take the pending state
    /// once its sample offset has passed. Returns false when the value is
    /// outside [0, 1] or NaN (the original asserts).
    pub fn apply(&mut self, pending: &PendingDamper) -> bool {
        if !(0.0 <= pending.value && pending.value <= 1.0) {
            return false;
        }
        self.value = pending.value;
        self.engaged = pending.engaged;
        self.key_held = pending.key_held;
        true
    }
}

/// The damper takes a string down by 90 dB within the damping time.
pub const DAMPER_TARGET_DB: f32 = 90.0;

/// Generator damper constants, set at note-on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DamperGovernor {
    /// Damping time with the damper fully down, seconds
    /// ([`voice_damping_time`]).
    pub base_time: f32,
    /// The instrument's four-element vector; the time grows with lift⁴
    /// through this polynomial.
    pub lift_poly: [f32; 4],
    /// [`attenuation_db`].
    pub attenuation_db: f32,
    /// Per-key model curves: the gain and coupling of `extra`, and the
    /// coupling of the lift.
    pub extra_gain: f32,
    pub extra_coupling: f32,
    pub lift_coupling: f32,
}

/// `max(90 − 20·X·T0 / ln 10, 0)` dB (NaN passes), with X the reference
/// mode's damping in 1/s, at least 1, and T0 the damping time; 90 with no modes.
pub fn attenuation_db(base_time: f32, max_mode_damping: Option<f32>) -> f32 {
    let natural = match max_mode_damping {
        None => 0.0,
        Some(x) => (maxss(x, 1.0) * 20.0 * base_time) / LN10,
    };
    let a = DAMPER_TARGET_DB - natural;
    if a < 0.0 { 0.0 } else { a }
}

/// Outputs of the damper governor while it damps.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DamperRate {
    /// Extra damping added to every mode, 1/s.
    pub rate: f32,
    /// The damping time T(lift).
    pub time: f32,
    /// Coupling term consumed by the coefficient builder's second stage.
    pub coupling: f32,
}

/// With the damper engaged or `extra > 0` (the rattle pedal at the
/// strike): `c = extra·extra²`,
/// `v = c·extra_gain`, `free = v < 0 ? 1 : 1 − min(v, 1)` (NaN passes),
/// `x = free < lift ? free : lift`, `y = (x²)²`, `T = fma(y, fma(y, fma(y,
/// fma(p3, y, p2), p1), p0), base_time)`, `rate = attenuation_db · ln10/20
/// / T` (f64), and `coupling = r < q ? q : r` for `q = c·extra_coupling`,
/// `r = (1 − lift)·lift_coupling`. Otherwise there is none (no damping
/// added). The original recomputes only when an input changes; the result
/// is the same.
pub fn damper_rate(g: &DamperGovernor, lift: f32, engaged: bool, extra: f32) -> Option<DamperRate> {
    if !(engaged || 0.0 < extra) {
        return None;
    }
    let c = extra * (extra * extra);
    let v = c * g.extra_gain;
    let free = if v < 0.0 { 1.0 } else { 1.0 - if v > 1.0 { 1.0 } else { v } };
    let x = if free < lift { free } else { lift };
    let x2 = x * x;
    let y = x2 * x2;
    let p = g.lift_poly;
    let time = y.mul_add(y.mul_add(y.mul_add(p[3].mul_add(y, p[2]), p[1]), p[0]), g.base_time);
    let rate = ((g.attenuation_db as f64 * DB_TO_LN_F64) / time as f64) as f32;
    let q = c * g.extra_coupling;
    let r = (1.0 - lift) * g.lift_coupling;
    Some(DamperRate { rate, time, coupling: if r < q { q } else { r } })
}

/// Frequency band over which the coefficient builder reshapes the damper
/// rate: edges `lo` and `hi` (model curves) and the `weight`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DamperBand {
    pub lo: f32,
    pub hi: f32,
    pub weight: f32,
}

/// The band weight: `weight` while the damper is engaged and
/// `energy` is below `limit / max(1e-4, v²)` (v = strike
/// value), else 1.
pub fn band_weight(engaged: bool, energy: f32, limit: f32, weight: f32, strike: f32) -> f32 {
    let v2 = strike * strike;
    let threshold = limit / if 1e-4 <= v2 { v2 } else { 1e-4 };
    if engaged && energy <= threshold && threshold != energy { weight } else { 1.0 }
}

/// Damping of one mode, `fma(base, scale, rate)`, where `base` is the
/// mode's own damping, `scale` is a damping factor times max(frequency
/// factor, 1) (the caller's product, in float) and `rate` is the damper
/// rate. When the band
/// weight is not 1, modes below `hi` are rewritten without the scale:
/// below `lo`, `fma(rate, weight, base)`; in [lo, hi), `fma(rate, fma(weight
/// − 1, t², 1), base)` with `t = (−1 / max(hi − lo, 1e-5))·(f − hi)`. A
/// NaN frequency keeps the plain value.
pub fn mode_damping(base: f32, frequency: f32, scale: f32, rate: f32, band: Option<&DamperBand>) -> f32 {
    let d = base.mul_add(scale, rate);
    let Some(b) = band else { return d };
    if b.weight == 1.0 {
        return d;
    }
    let span = maxss(b.hi - b.lo, 1e-5);
    if frequency < b.lo {
        rate.mul_add(b.weight, base)
    } else if frequency < b.hi {
        let t = (-1.0 / span) * (frequency - b.hi);
        rate.mul_add((b.weight + -1.0).mul_add(t * t, 1.0), base)
    } else {
        d
    }
}

/// Damping duration at a key, seconds. `enabled` is a preset switch
/// (otherwise the base is 1), `duration` the preset's Damping Duration,
/// `curve` a preset curve at pitch, `per_key` a model value for the key.
/// With the condition active (c ≠ 0 and a preset word ≠ 2) the
/// duration gains `u²·(0.1c)²·3` (in double, fused), u the condition hash
/// of the key.
pub fn damping_duration(
    enabled: bool,
    duration: f32,
    curve: f32,
    per_key: f32,
    condition: Option<(crate::resonance::Condition, f32)>,
) -> f32 {
    let mut t = 1.0;
    if enabled {
        t = minss(15.0, maxss(0.01, curve * duration));
    }
    t *= per_key;
    if let Some((c, key)) = condition
        && c.amount != 0.0
    {
        let u = dsp::rng::unit(crate::resonance::condition_hash(c.instrument_seed, c.seed, key, 0x9f0b1419));
        // In double: fma((0.1c)²·3, u², t).
        let a = c.amount as f64 * 0.1;
        t = ((a * a) * 3.0).mul_add((u * u) as f64, t as f64) as f32;
    }
    minss(50.0, maxss(0.005, t))
}

/// The key's damping time: max(floor, duration). `floor` is the preceding
/// value divided by a per-key divisor (0 when the divisor is ≤ 0).
pub fn record_damping_time(floor: f32, duration: f32) -> f32 {
    if floor <= duration { duration } else { floor }
}

/// The preset's last damper as an override: the preset stores −1 for the model's value.
pub fn last_damper_override(stored: f32) -> Option<f32> {
    (stored != -1.0).then_some(stored)
}

/// A key has a damper when its pitch is ≤ the last damper, the preset's
/// override or else the model's value.
pub fn has_damper(pitch: f32, last_damper: Option<f32>, model_last_damper: u32) -> bool {
    pitch <= last_damper.unwrap_or(model_last_damper as f32)
}

/// Damper position on the string: the preset's position (the preset stores 0 for none) times
/// the key's `curve`, or the model curve's value when the preset has none.
pub fn damper_position(position: Option<f32>, curve: f32, model_value: f32) -> f32 {
    position.map_or(model_value, |p| minss(0.5, maxss(0.001, curve * p)))
}

/// The governor's damping time, clamped to [0.01, 15] s. `modified` is the
/// key's damping time after the instrument's random modifier (unchanged
/// when the modifier is inactive).
pub fn voice_damping_time(modified: f32) -> f32 {
    minss(15.0, maxss(0.01, modified))
}

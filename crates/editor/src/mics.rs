//! The preset's microphones as the window edits them: the engine's frame
//! (x along the keyboard from its left end, y towards the tail, z up, metres)
//! and the 3D model's, the mixer's values, and the classic stereo techniques.
use crate::model::{Model, V3};
use omnicoustic::{MicModel, MicSend, Microphone, Microphones, mic_setup};

/// The strips of the mixer.
pub(crate) const SLOTS: usize = 8;
pub(crate) const OFF_DB: f32 = -60.;

/// The mic models the menu offers, in the engine's table order.
pub(crate) const MODELS: [(u32, &str); 21] = [
    (0, "Perfect Omni"),
    (18, "Perfect Cardioid"),
    (1, "Perfect Figure 8"),
    (2, "U87 (Omni)"),
    (3, "U87 (Cardioid)"),
    (4, "U87 (Figure 8)"),
    (5, "DPA4007"),
    (6, "DPA4011"),
    (7, "C414 (Omni)"),
    (8, "C414 (Cardioid)"),
    (9, "C414 (Figure 8)"),
    (10, "DPA4006"),
    (11, "DPA4041"),
    (12, "CMC6MK2"),
    (13, "CMC6MK4"),
    (14, "SF12"),
    (16, "SF24"),
    (17, "R84"),
    (19, "M49 (Omni)"),
    (20, "M49 (Cardioid)"),
    (21, "M49 (Figure 8)"),
];
/// Electric instruments' direct outputs.
pub(crate) const LINE_OUTS: [(u32, &str); 2] = [(10001, "Line-out"), (10002, "Line-out 2")];

pub(crate) fn model_name(model: u32) -> &'static str {
    match MicModel(model) {
        MicModel::LEFT_EAR => "Left ear",
        MicModel::RIGHT_EAR => "Right ear",
        _ => MODELS.iter().chain(&LINE_OUTS).find(|m| m.0 == model).map_or("Unknown", |m| m.1),
    }
}

/// Whether a mic is one of the Binaural pair's ears.
pub(crate) fn is_ear(r: &Microphone) -> bool {
    mic_setup::model(r).is_ear()
}

/// The model is centred on its bounds, the engine's frame starts at the instrument's left end.
fn left_end(m: &Model) -> f32 {
    m.bounds.c[0] - (m.bounds.hi[0] - m.bounds.lo[0]) / 2.
}

/// A position in the engine's frame as a point of the 3D model.
pub(crate) fn to_model(m: &Model, p: [f32; 3]) -> V3 {
    [p[0] + left_end(m), p[2], -p[1]]
}

pub(crate) fn from_model(m: &Model, w: V3) -> [f32; 3] {
    [w[0] - left_end(m), -w[2], w[1]]
}

/// The direction a mic points in the 3D model: azimuth 0 looks along the
/// engine's y, towards the tail; positive turns towards the bass.
pub(crate) fn axis(azimuth: f32, elevation: f32) -> V3 {
    let (a, e) = (azimuth.to_radians(), elevation.to_radians());
    [-a.sin() * e.cos(), e.sin(), -a.cos() * e.cos()]
}

/// The azimuth that points along a direction in the 3D model.
pub(crate) fn azimuth_of(d: V3) -> f32 {
    (-d[0]).atan2(-d[2]).to_degrees()
}

/// A mic's send to the first bus, the one the strip shows.
pub(crate) fn send(r: &Microphone) -> Option<&MicSend> {
    r.sends.first()
}

fn send_mut(r: &mut Microphone) -> Option<&mut MicSend> {
    r.sends.first_mut()
}

/// A value the mixer or the inspector edits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Field {
    Level(usize),
    Pan(usize),
    DelayL(usize),
    DelayR(usize),
    X(usize),
    Y(usize),
    Z(usize),
    Azimuth(usize),
    Elevation(usize),
    BusVolume,
    BusPan,
    HeadDiameter,
    HeadAngle,
}

impl Field {
    pub(crate) fn range(self) -> (f32, f32) {
        match self {
            Field::Level(_) => (OFF_DB, 12.),
            Field::Pan(_) | Field::BusPan => (-1., 1.),
            Field::DelayL(_) | Field::DelayR(_) => (0., 0.05),
            Field::X(_) | Field::Y(_) => (-5., 8.),
            Field::Z(_) => (0., 5.),
            Field::Azimuth(_) | Field::HeadAngle => (-180., 180.),
            Field::Elevation(_) => (-90., 90.),
            Field::BusVolume => (OFF_DB, 12.),
            Field::HeadDiameter => (10., 50.),
        }
    }

    pub(crate) fn text(self, v: f32) -> String {
        match self {
            Field::Level(_) | Field::BusVolume if v <= OFF_DB => "Off".into(),
            Field::Level(_) | Field::BusVolume => format!("{v:+.1} dB"),
            Field::Pan(_) | Field::BusPan if v.abs() < 0.005 => "C".into(),
            Field::Pan(_) | Field::BusPan => format!("{}{:.0}", if v < 0. { "L" } else { "R" }, v.abs() * 100.),
            Field::DelayL(_) | Field::DelayR(_) => format!("{:.1}", v * 1000.),
            Field::X(_) | Field::Y(_) | Field::Z(_) => format!("{v:.2} m"),
            Field::Azimuth(_) | Field::Elevation(_) | Field::HeadAngle => format!("{v:.0}°"),
            Field::HeadDiameter => format!("{v:.0} cm"),
        }
    }

    /// A strip's value from its record (the strip's send, 0 without one).
    pub(crate) fn get_from(self, r: &Microphone) -> f32 {
        send(r).map_or(0., |x| match self {
            Field::Level(_) => x.level_db,
            Field::Pan(_) => x.pan,
            Field::DelayL(_) => x.delay_l,
            Field::DelayR(_) => x.delay_r,
            _ => 0.,
        })
    }

    pub(crate) fn get(self, s: &Microphones) -> Option<f32> {
        let mic = |i: usize| s.mics.get(i);
        match self {
            Field::Level(i) => send(mic(i)?).map(|x| x.level_db),
            Field::Pan(i) => send(mic(i)?).map(|x| x.pan),
            Field::DelayL(i) => send(mic(i)?).map(|x| x.delay_l),
            Field::DelayR(i) => send(mic(i)?).map(|x| x.delay_r),
            Field::X(i) => mic(i).map(|m| m.position[0]),
            Field::Y(i) => mic(i).map(|m| m.position[1]),
            Field::Z(i) => mic(i).map(|m| m.position[2]),
            Field::Azimuth(i) => mic(i).map(|m| wrap(m.azimuth)),
            Field::Elevation(i) => mic(i).map(|m| wrap(m.elevation)),
            Field::BusVolume => s.buses.first().map(|b| b.volume_db),
            Field::BusPan => s.buses.first().map(|b| b.pan),
            Field::HeadDiameter => Some(s.head.diameter_cm),
            Field::HeadAngle => Some(wrap(s.head.angle_deg)),
        }
    }

    pub(crate) fn set(self, s: &mut Microphones, v: f32) {
        let (lo, hi) = self.range();
        let v = v.clamp(lo, hi);
        match self {
            Field::Level(i) | Field::Pan(i) | Field::DelayL(i) | Field::DelayR(i) => {
                let Some(x) = s.mics.get_mut(i).and_then(send_mut) else { return };
                match self {
                    Field::Level(_) => x.level_db = v,
                    Field::Pan(_) => x.pan = v,
                    Field::DelayL(_) => x.delay_l = v,
                    _ => x.delay_r = v,
                }
            }
            Field::X(i) | Field::Y(i) | Field::Z(i) => {
                let Some(mut p) = s.mics.get(i).map(|_| mic_setup::position(s, i)) else { return };
                p[match self {
                    Field::X(_) => 0,
                    Field::Y(_) => 1,
                    _ => 2,
                }] = v;
                move_mic(s, i, p);
            }
            Field::Azimuth(i) => turn_mic(s, i, v),
            Field::Elevation(i) => {
                if let Some(m) = s.mics.get_mut(i) {
                    m.elevation = v;
                }
            }
            Field::BusVolume => {
                if let Some(b) = s.buses.first_mut() {
                    b.volume_db = v;
                }
            }
            Field::BusPan => {
                if let Some(b) = s.buses.first_mut() {
                    b.pan = v;
                }
            }
            Field::HeadDiameter => s.head.diameter_cm = v,
            Field::HeadAngle => s.head.angle_deg = v,
        }
    }
}

/// Angles into -180..=180 (presets also store 271.9 and the like).
fn wrap(a: f32) -> f32 {
    (a + 180.).rem_euclid(360.) - 180.
}

/// Moves a mic to `p` (the engine's frame). An ear takes the whole head with it.
pub(crate) fn move_mic(s: &mut Microphones, i: usize, p: [f32; 3]) {
    let Some(ear) = s.mics.get(i).map(is_ear) else { return };
    if ear {
        let now = mic_setup::position(s, i);
        (0..3).for_each(|k| s.head.position[k] += p[k] - now[k]);
    } else {
        s.mics[i].position = p;
    }
}

/// Points a mic at an azimuth. An ear turns the whole head.
pub(crate) fn turn_mic(s: &mut Microphones, i: usize, azimuth: f32) {
    let Some(ear) = s.mics.get(i).map(is_ear) else { return };
    if ear {
        s.head.angle_deg = azimuth;
    } else {
        s.mics[i].azimuth = azimuth;
    }
}

/// A slot's mute, solo, polarity or switch.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Toggle {
    On,
    Mute,
    Solo,
    InvertL,
    InvertR,
    Proximity,
}

impl Toggle {
    pub(crate) fn get(self, r: &Microphone) -> bool {
        match self {
            Toggle::On => r.on,
            Toggle::Proximity => r.proximity,
            Toggle::Mute => send(r).is_some_and(|x| x.mute),
            Toggle::Solo => send(r).is_some_and(|x| x.solo),
            Toggle::InvertL => send(r).is_some_and(|x| x.invert_l),
            Toggle::InvertR => send(r).is_some_and(|x| x.invert_r),
        }
    }

    pub(crate) fn flip(self, r: &mut Microphone) {
        match self {
            Toggle::On => r.on = !r.on,
            Toggle::Proximity => r.proximity = !r.proximity,
            _ => {
                let Some(x) = send_mut(r) else { return };
                let b = match self {
                    Toggle::Mute => &mut x.mute,
                    Toggle::Solo => &mut x.solo,
                    Toggle::InvertL => &mut x.invert_l,
                    _ => &mut x.invert_r,
                };
                *b = !*b;
            }
        }
    }
}

/// The stereo techniques of the Mic Presets menu.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Technique {
    #[default]
    Preset,
    AB,
    XY,
    Ortf,
    MS,
    Binaural,
}

impl Technique {
    pub(crate) const ALL: [Technique; 6] =
        [Technique::Preset, Technique::AB, Technique::XY, Technique::Ortf, Technique::MS, Technique::Binaural];

    pub(crate) fn title(self) -> &'static str {
        match self {
            Technique::Preset => "Preset",
            Technique::AB => "A–B",
            Technique::XY => "X–Y",
            Technique::Ortf => "ORTF",
            Technique::MS => "M–S",
            Technique::Binaural => "Binaural",
        }
    }
}

/// Sets `s` up with `t`, standing where the setup's mics stand now and aimed
/// at the instrument. `factory` is the preset's own setup, whose mics,
/// mixer and head the Preset technique puts back (the stereo width and the
/// speed of sound stay as they are). The stereo techniques need two mics; a
/// setup with fewer is left as it is.
pub(crate) fn apply(s: &mut Microphones, t: Technique, m: &Model, factory: &Microphones) {
    if t == Technique::Preset {
        *s = Microphones { stereo_width: s.stereo_width, sound_speed: s.sound_speed, ..factory.clone() };
        return;
    }
    if s.mics.len() < 2 {
        return;
    }
    if t == Technique::Binaural {
        pair(s, [(MicModel::LEFT_EAR.0, -1., false), (MicModel::RIGHT_EAR.0, 1., false)]);
        return;
    }
    let free = |r: &&Microphone| r.on && r.model < 1000;
    let standing: Vec<[f32; 3]> = s.mics.iter().filter(free).map(|r| r.position).take(2).collect();
    let centre = from_model(m, m.bounds.c);
    let at = if standing.is_empty() {
        from_model(m, [m.bounds.c[0], 1.5, m.bounds.hi[2] + 1.])
    } else {
        (0..3)
            .map(|k| standing.iter().map(|p| p[k]).sum::<f32>() / standing.len() as f32)
            .collect::<Vec<_>>()
            .try_into()
            .expect("three coordinates")
    };
    let to = [centre[0] - at[0], centre[1] - at[1]];
    let reach = to[0].hypot(to[1]).max(1e-3);
    let (dx, dy) = (to[0] / reach, to[1] / reach);
    let facing = (-dx).atan2(dy).to_degrees();
    // Two capsules `spacing` metres apart, each turned `splay` degrees off the aim.
    let (spacing, splay, models, sides): (f32, f32, [u32; 2], [(f32, bool); 2]) = match t {
        Technique::AB => (0.5, 0., [2, 2], [(-1., false), (1., false)]),
        Technique::XY => (0., 45., [3, 3], [(-1., false), (1., false)]),
        Technique::Ortf => (0.17, 55., [3, 3], [(-1., false), (1., false)]),
        // Mid straight ahead and the side figure of eight across it: S goes
        // to the left as it is and to the right inverted.
        _ => (0., 0., [2, 4], [(0., false), (0., true)]),
    };
    pair(s, [(models[0], sides[0].0, sides[0].1), (models[1], sides[1].0, sides[1].1)]);
    for (i, side) in [-1f32, 1.].into_iter().enumerate() {
        let r = &mut s.mics[i];
        r.position = [at[0] + side * spacing / 2. * dy, at[1] - side * spacing / 2. * dx, at[2]];
        r.azimuth = facing + side * -splay;
        r.elevation = 0.;
    }
    if t == Technique::MS {
        s.mics[1].azimuth = facing + 90.;
    }
}

/// Mics 1 and 2 on with these models, pans and right-channel polarities; the others off.
fn pair(s: &mut Microphones, mics: [(u32, f32, bool); 2]) {
    for (i, r) in s.mics.iter_mut().enumerate() {
        r.on = i < 2;
        if let Some(&(model, pan, invert)) = mics.get(i) {
            r.model = model;
            if let Some(x) = send_mut(r) {
                x.level_db = 0.;
                x.pan = pan;
                x.delay_l = 0.;
                x.delay_r = 0.;
                x.invert_l = false;
                x.invert_r = invert;
                x.solo = false;
                x.mute = false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::Catalog;
    use crate::model::build;
    use omnicoustic::{BinauralHead, Bus, OutputMode};

    fn setup() -> Microphones {
        let send = MicSend {
            level_db: 0.,
            pan: 0.,
            delay_l: 0.,
            delay_r: 0.,
            invert_l: false,
            invert_r: false,
            solo: false,
            mute: false,
        };
        let mic = |x: f32| Microphone {
            on: true,
            position: [x, -1., 1.5],
            azimuth: 0.,
            elevation: 0.,
            model: 2,
            proximity: true,
            sends: vec![send],
        };
        Microphones {
            mode: OutputMode::SoundRecording,
            mics: (0..SLOTS).map(|i| mic(i as f32 * 0.1)).collect(),
            buses: vec![Bus { volume_db: 0., pan: 0. }],
            level_compensation: false,
            delay_compensation: false,
            head: BinauralHead { position: [0.8, -0.3, 1.2], diameter_cm: 18., angle_deg: 0. },
            sound_speed: 343.,
            stereo_width: 1.,
        }
    }

    #[test]
    fn frames_round_trip() {
        let m = build(Catalog::load().get("steinwayny").unwrap());
        let p = [1.2, -0.4, 1.5];
        let q = from_model(&m, to_model(&m, p));
        (0..3).for_each(|k| assert!((p[k] - q[k]).abs() < 1e-5));
        // In front of the keyboard is towards the player.
        assert!(to_model(&m, [0.8, -0.3, 1.2])[2] > 0.);
    }

    #[test]
    fn azimuth_round_trips() {
        for a in [-170f32, -90., -30., 0., 45., 135.] {
            assert!((azimuth_of(axis(a, 0.)) - a).abs() < 1e-3, "{a}");
        }
    }

    /// The stored aims point at the instrument: az 45 from its treble side.
    #[test]
    fn a_mic_on_the_treble_side_aims_at_the_instrument() {
        let d = axis(45., 0.);
        assert!(d[0] < 0., "towards the bass");
    }

    #[test]
    fn dragging_an_ear_moves_the_head() {
        let mut s = setup();
        s.mics[0].model = MicModel::LEFT_EAR.0;
        let was = mic_setup::position(&s, 0);
        move_mic(&mut s, 0, [was[0] + 0.5, was[1], was[2]]);
        assert!((s.head.position[0] - 1.3).abs() < 1e-5);
    }

    #[test]
    fn techniques_leave_two_mics_on() {
        let m = build(Catalog::load().get("steinwayny").unwrap());
        let factory = setup();
        for t in Technique::ALL {
            let mut s = setup();
            apply(&mut s, t, &m, &factory);
            let on = s.mics.iter().filter(|r| r.on).count();
            assert_eq!(on, if t == Technique::Preset { SLOTS } else { 2 }, "{t:?}");
        }
    }

    #[test]
    fn values_stay_in_range() {
        let mut s = setup();
        Field::Level(0).set(&mut s, 100.);
        assert_eq!(Field::Level(0).get(&s), Some(12.));
        Field::Pan(1).set(&mut s, -3.);
        assert_eq!(Field::Pan(1).get(&s), Some(-1.));
    }
}

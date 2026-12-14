//! Writes the violin's part of the instrument library: its model (the
//! bodies) and its factory presets. The library's RON files are what the
//! app reads; this is where they come from, and it is run again when a
//! body or a factory preset changes:
//!
//!   cargo run -p violin --example library -- [LIBRARY_DIR]
//!
//! (the repository's `library/` without an argument). The other
//! instruments' files are kept.
//!
//! The bodies are our own ([`violin::body`]): a set of resonances laid
//! out from what is published about violins. Four signature modes (the air
//! mode A0 near 275 Hz, the corpus modes near 405, 465 and 545 Hz), a few
//! broad ones between them, then a field of modes from 600 Hz up with
//! random signs: 8 an octave of quality 8 at 600 Hz, growing to 28 an
//! octave of quality 25 from 2.4 kHz, where they overlap, as a body's
//! damping rises. A partial that lands on one rings out and its neighbour
//! a semitone away may fall in a dip, so the body sounds unevenly from
//! note to note and from partial to partial, as wood does.
//!
//! Classic's modes are then moved (level, frequency within reach of the
//! neighbours, quality) until the body adds, in each band a semitone wide
//! from 196 Hz up, what the reference's default body adds on the full test:
//! the bands' long-term levels on played renders, within 0.3 dB rms
//! (magnitudes per semitone, nothing finer and no impulse response). Bright and Dark are Classic with their
//! signature modes moved inside the range instruments are reported in,
//! the field 3 % higher or lower, and the levels tilted.
use library::ModelKind;
use library::files::Writer;
use library::preset::Reverb;
use violin::body::Mode;
use violin::chain::Mute;
use violin::controller::Speed;
use violin::instrument::{Lines, Profile, Settings};
use violin::pluck::{Kind, Play};
use violin::preset::{Body, Model, Preset};

const NAME: &str = "violin";

/// A body's modes: frequency in Hz, quality, level.
type Modes = &'static [(f64, f64, f32)];

/// Classic: the reference's default body's level in each semitone band.
const CLASSIC: Modes = &[
    (271.2, 9.7, 3.156),
    (406.2, 7.0, -5.512),
    (454.9, 11.4, 7.201),
    (523.1, 14.8, -6.716),
    (229.7, 17.4, 0.534),
    (249.1, 13.9, 1.054),
    (334.7, 12.7, 0.341),
    (359.8, 13.5, 0.968),
    (470.2, 15.0, 0.143),
    (595.9, 15.3, 1.392),
    (656.8, 8.7, 0.710),
    (734.4, 9.1, 1.669),
    (796.9, 11.8, -1.517),
    (816.3, 13.4, -1.485),
    (810.5, 10.7, -1.175),
    (923.4, 12.8, 0.994),
    (992.8, 15.6, 0.964),
    (992.8, 15.6, 0.646),
    (1036.6, 14.3, -0.648),
    (1071.4, 17.4, 1.331),
    (1121.1, 15.3, -1.474),
    (1216.5, 16.0, -1.099),
    (1321.5, 16.4, -2.039),
    (1369.9, 18.4, 0.993),
    (1398.5, 17.7, -0.970),
    (1460.9, 19.3, 1.111),
    (1522.8, 19.7, 0.984),
    (1556.9, 19.1, -0.861),
    (1557.3, 19.6, -0.982),
    (1640.2, 20.7, 0.659),
    (1753.7, 21.5, 1.090),
    (1790.3, 20.9, -1.413),
    (1824.0, 23.2, 2.387),
    (1927.1, 20.5, -3.013),
    (1936.3, 24.6, 2.943),
    (1952.5, 21.5, -2.529),
    (2055.9, 22.2, -2.084),
    (2121.5, 22.0, -2.778),
    (2206.4, 23.2, -1.410),
    (2290.8, 23.5, -1.921),
    (2371.7, 25.4, 0.972),
    (2380.6, 25.7, 1.170),
    (2445.1, 25.7, 1.191),
    (2613.3, 25.6, 0.723),
    (2659.8, 25.6, 0.586),
    (2724.1, 25.8, 0.645),
    (2723.3, 25.7, 0.481),
    (2911.3, 24.9, -0.696),
    (2922.0, 24.9, -0.590),
    (2917.1, 24.4, -0.426),
    (3043.8, 24.9, 0.535),
    (3266.5, 25.4, -0.389),
    (3261.3, 24.6, 0.508),
    (3296.0, 24.7, 0.474),
    (3353.8, 24.7, 0.482),
    (3607.5, 24.6, 0.597),
    (3689.4, 24.3, 1.049),
    (3759.3, 24.3, 1.147),
    (3857.8, 24.0, 1.359),
    (3930.2, 25.7, -1.149),
    (3933.0, 26.0, -1.316),
    (4124.3, 24.4, 0.942),
    (4250.0, 24.2, 1.197),
    (4190.0, 25.4, -0.632),
    (4423.2, 24.7, 0.643),
    (4432.2, 24.8, 0.345),
    (4831.4, 24.7, 0.264),
    (4708.9, 25.0, -0.122),
    (4880.0, 25.0, -0.121),
    (4974.3, 25.0, 0.191),
    (5113.8, 25.0, 0.187),
    (5349.9, 25.1, -0.155),
    (5359.3, 25.0, -0.125),
    (5348.5, 25.2, -0.289),
    (5778.2, 24.7, 0.372),
    (5687.8, 25.4, -0.407),
    (5994.7, 24.4, 0.752),
    (6213.4, 25.7, -0.655),
    (6098.3, 24.3, 0.591),
    (6541.7, 25.5, -0.954),
    (6515.6, 24.7, 0.546),
    (6684.0, 24.9, 0.770),
    (6990.5, 24.7, 0.707),
    (6971.6, 25.2, -0.360),
    (6994.9, 25.0, -0.341),
    (7469.0, 24.8, 0.316),
    (7937.0, 24.8, 0.323),
    (7713.2, 25.2, -0.208),
    (8103.8, 25.2, -0.222),
    (8247.3, 25.2, -0.229),
    (8520.0, 24.8, 0.320),
    (8771.3, 25.2, -0.292),
    (8743.1, 24.8, 0.216),
    (9049.8, 24.8, 0.227),
    (9376.7, 25.2, -0.246),
    (9329.2, 24.8, 0.326),
    (9754.4, 24.8, 0.303),
    (9755.4, 25.2, -0.180),
    (10463.1, 25.1, -0.123),
    (10447.4, 25.1, -0.099),
    (10401.3, 24.9, 0.190),
    (11218.3, 25.0, -0.069),
    (11396.5, 25.1, 0.067),
    (11394.3, 25.0, -0.019),
    (11424.0, 25.1, 0.097),
    (12266.9, 25.0, -0.079),
    (12538.2, 24.9, -0.073),
    (12707.1, 25.0, -0.018),
    (13171.8, 24.9, -0.084),
    (13435.8, 25.2, 0.029),
    (13448.5, 25.2, 0.007),
    (13996.7, 25.3, -0.060),
    (14854.5, 24.2, -0.061),
    (14942.7, 20.4, -0.239),
];
/// Bright: the signature modes a little higher, 3 dB less under 1.3 kHz,
/// 2.5 to 4 dB more from the bridge hill up.
const BRIGHT: Modes = &[
    (282.0, 9.7, 2.209),
    (415.0, 7.0, -3.858),
    (478.0, 11.4, 5.040),
    (560.0, 14.8, -4.700),
    (236.6, 17.4, 0.374),
    (256.6, 13.9, 0.738),
    (344.7, 12.7, 0.239),
    (370.6, 13.5, 0.677),
    (484.3, 15.0, 0.100),
    (613.8, 15.3, 0.974),
    (676.5, 8.7, 0.497),
    (756.4, 9.1, 1.168),
    (820.8, 11.8, -1.062),
    (840.8, 13.4, -1.039),
    (834.8, 10.7, -0.822),
    (951.1, 12.8, 0.696),
    (1022.6, 15.6, 0.675),
    (1022.6, 15.6, 0.452),
    (1067.7, 14.3, -0.453),
    (1103.5, 17.4, 0.931),
    (1154.7, 15.3, -1.032),
    (1253.0, 16.0, -0.769),
    (1361.1, 16.4, -1.475),
    (1411.0, 18.4, 0.773),
    (1440.5, 17.7, -0.787),
    (1504.7, 19.3, 0.985),
    (1568.5, 19.7, 0.949),
    (1603.6, 19.1, -0.862),
    (1604.0, 19.6, -0.984),
    (1689.4, 20.7, 0.673),
    (1806.3, 21.5, 1.143),
    (1844.0, 20.9, -1.493),
    (1878.7, 23.2, 2.540),
    (1984.9, 20.5, -3.274),
    (1994.4, 24.6, 3.203),
    (2011.1, 21.5, -2.762),
    (2117.6, 22.2, -2.321),
    (2185.1, 22.0, -3.131),
    (2272.6, 23.2, -1.613),
    (2359.5, 23.5, -2.229),
    (2442.9, 25.4, 1.143),
    (2452.0, 25.7, 1.378),
    (2518.5, 25.7, 1.417),
    (2691.7, 25.6, 0.882),
    (2739.6, 25.6, 0.720),
    (2805.8, 25.8, 0.800),
    (2805.0, 25.7, 0.596),
    (2998.6, 24.9, -0.885),
    (3009.7, 24.9, -0.751),
    (3004.6, 24.4, -0.542),
    (3135.1, 24.9, 0.692),
    (3364.5, 25.4, -0.517),
    (3359.1, 24.6, 0.674),
    (3394.9, 24.7, 0.632),
    (3454.4, 24.7, 0.647),
    (3715.7, 24.6, 0.818),
    (3800.1, 24.3, 1.445),
    (3872.1, 24.3, 1.587),
    (3973.5, 24.0, 1.893),
    (4048.1, 25.7, -1.608),
    (4051.0, 26.0, -1.842),
    (4248.0, 24.4, 1.335),
    (4377.5, 24.2, 1.709),
    (4315.7, 25.4, -0.899),
    (4555.9, 24.7, 0.927),
    (4565.2, 24.8, 0.498),
    (4976.3, 24.7, 0.389),
    (4850.2, 25.0, -0.179),
    (5026.4, 25.0, -0.179),
    (5123.5, 25.0, 0.284),
    (5267.2, 25.0, 0.280),
    (5510.4, 25.1, -0.235),
    (5520.1, 25.0, -0.189),
    (5509.0, 25.2, -0.438),
    (5951.5, 24.7, 0.574),
    (5858.4, 25.4, -0.626),
    (6174.5, 24.4, 1.172),
    (6399.8, 25.7, -1.030),
    (6281.2, 24.3, 0.925),
    (6738.0, 25.5, -1.520),
    (6711.1, 24.7, 0.869),
    (6884.5, 24.9, 1.234),
    (7200.2, 24.7, 1.122),
    (7180.7, 25.2, -0.572),
    (7204.7, 25.0, -0.541),
    (7693.1, 24.8, 0.494),
    (8175.1, 24.8, 0.498),
    (7944.6, 25.2, -0.323),
    (8346.9, 25.2, -0.340),
    (8494.7, 25.2, -0.350),
    (8775.6, 24.8, 0.485),
    (9034.4, 25.2, -0.440),
    (9005.4, 24.8, 0.325),
    (9321.3, 24.8, 0.340),
    (9658.0, 25.2, -0.368),
    (9609.1, 24.8, 0.488),
    (10047.0, 24.8, 0.453),
    (10048.1, 25.2, -0.269),
    (10777.0, 25.1, -0.184),
    (10760.8, 25.1, -0.148),
    (10713.3, 24.9, 0.284),
    (11554.8, 25.0, -0.103),
    (11738.4, 25.1, 0.100),
    (11736.1, 25.0, -0.028),
    (11766.7, 25.1, 0.145),
    (12634.9, 25.0, -0.118),
    (12914.3, 24.9, -0.109),
    (13088.3, 25.0, -0.027),
    (13567.0, 24.9, -0.126),
    (13838.9, 25.2, 0.043),
    (13852.0, 25.2, 0.010),
    (14416.6, 25.3, -0.090),
    (15300.1, 24.2, -0.091),
    (15391.0, 20.4, -0.358),
];
/// Dark: the signature modes a little lower and a little stronger, 2.5 dB
/// less through the bridge hill and 6 dB less from 4.5 kHz up.
const DARK: Modes = &[
    (268.0, 9.7, 3.460),
    (392.0, 7.0, -6.044),
    (448.0, 11.4, 7.896),
    (524.0, 14.8, -7.364),
    (222.8, 17.4, 0.586),
    (241.6, 13.9, 1.156),
    (324.7, 12.7, 0.374),
    (349.0, 13.5, 1.061),
    (456.1, 15.0, 0.157),
    (578.0, 15.3, 1.526),
    (637.1, 8.7, 0.778),
    (712.4, 9.1, 1.830),
    (773.0, 11.8, -1.663),
    (791.8, 13.4, -1.628),
    (786.2, 10.7, -1.288),
    (895.7, 12.8, 1.090),
    (963.0, 15.6, 1.057),
    (963.0, 15.6, 0.708),
    (1005.5, 14.3, -0.711),
    (1039.3, 17.4, 1.459),
    (1087.5, 15.3, -1.616),
    (1180.0, 16.0, -1.205),
    (1281.9, 16.4, -2.236),
    (1328.8, 18.4, 1.089),
    (1356.5, 17.7, -1.064),
    (1417.1, 19.3, 1.218),
    (1477.1, 19.7, 1.079),
    (1510.2, 19.1, -0.938),
    (1510.6, 19.6, -1.069),
    (1591.0, 20.7, 0.664),
    (1701.1, 21.5, 0.994),
    (1736.6, 20.9, -1.250),
    (1769.3, 23.2, 2.053),
    (1869.3, 20.5, -2.388),
    (1878.2, 24.6, 2.316),
    (1893.9, 21.5, -1.966),
    (1994.2, 22.2, -1.563),
    (2057.9, 22.0, -2.083),
    (2140.2, 23.2, -1.057),
    (2222.1, 23.5, -1.441),
    (2300.5, 25.4, 0.729),
    (2309.2, 25.7, 0.877),
    (2371.7, 25.7, 0.893),
    (2534.9, 25.6, 0.542),
    (2580.0, 25.6, 0.439),
    (2642.4, 25.8, 0.484),
    (2641.6, 25.7, 0.361),
    (2824.0, 24.9, -0.522),
    (2834.3, 24.9, -0.442),
    (2829.6, 24.4, -0.319),
    (2952.5, 24.9, 0.401),
    (3168.5, 25.4, -0.292),
    (3163.5, 24.6, 0.381),
    (3197.1, 24.7, 0.355),
    (3253.2, 24.7, 0.361),
    (3499.3, 24.6, 0.411),
    (3578.7, 24.3, 0.699),
    (3646.5, 24.3, 0.744),
    (3742.1, 24.0, 0.850),
    (3812.3, 25.7, -0.700),
    (3815.0, 26.0, -0.800),
    (4000.6, 24.4, 0.535),
    (4122.5, 24.2, 0.651),
    (4064.3, 25.4, -0.351),
    (4290.5, 24.7, 0.330),
    (4299.2, 24.8, 0.177),
    (4686.5, 24.7, 0.132),
    (4567.6, 25.0, -0.061),
    (4733.6, 25.0, -0.061),
    (4825.1, 25.0, 0.096),
    (4960.4, 25.0, 0.094),
    (5189.4, 25.1, -0.078),
    (5198.5, 25.0, -0.063),
    (5188.0, 25.2, -0.145),
    (5604.9, 24.7, 0.186),
    (5517.2, 25.4, -0.204),
    (5814.9, 24.4, 0.377),
    (6027.0, 25.7, -0.328),
    (5915.4, 24.3, 0.296),
    (6345.4, 25.5, -0.478),
    (6320.1, 24.7, 0.274),
    (6483.5, 24.9, 0.386),
    (6780.8, 24.7, 0.354),
    (6762.5, 25.2, -0.180),
    (6785.1, 25.0, -0.171),
    (7244.9, 24.8, 0.158),
    (7698.9, 24.8, 0.162),
    (7481.8, 25.2, -0.104),
    (7860.7, 25.2, -0.111),
    (7999.9, 25.2, -0.115),
    (8264.4, 24.8, 0.160),
    (8508.2, 25.2, -0.146),
    (8480.8, 24.8, 0.108),
    (8778.3, 24.8, 0.114),
    (9095.4, 25.2, -0.123),
    (9049.3, 24.8, 0.163),
    (9461.8, 24.8, 0.152),
    (9462.7, 25.2, -0.090),
    (10149.2, 25.1, -0.062),
    (10134.0, 25.1, -0.050),
    (10089.3, 24.9, 0.095),
    (10881.8, 25.0, -0.035),
    (11054.6, 25.1, 0.034),
    (11052.5, 25.0, -0.010),
    (11081.3, 25.1, 0.049),
    (11898.9, 25.0, -0.040),
    (12162.1, 24.9, -0.037),
    (12325.9, 25.0, -0.009),
    (12776.6, 24.9, -0.042),
    (13032.7, 25.2, 0.015),
    (13045.0, 25.2, 0.004),
    (13576.8, 25.3, -0.030),
    (14408.9, 24.2, -0.031),
    (14494.4, 20.4, -0.120),
];

/// A resonant body: under 160 Hz it gives little, `direct` of the
/// bridge's motion passes beside the modes, and nothing shapes it after.
fn body(name: &str, description: &str, modes: Modes, direct: f32) -> Body {
    Body {
        name: name.to_owned(),
        description: description.to_owned(),
        low_corner: 160.0,
        direct,
        modes: modes.iter().map(|&(hz, q, level)| Mode { hz, q, level }).collect(),
        peak: (1000.0, 1.0, 0.0),
        shelf: (6000.0, 0.7, 0.0),
        gain_db: 0.0,
    }
}

fn model() -> Model {
    Model {
        identity: library::instrument::Identity { name: NAME.to_owned(), variant: String::new() },
        display_name: "Violin".to_owned(),
        description: "A violin of bowed, plucked and struck waveguide strings.".to_owned(),
        bodies: vec![
            body("Classic", "Full around 450 Hz with a clear bridge hill near 2.3 kHz.", CLASSIC, 0.193),
            body("Bright", "Leaner between 650 and 1300 Hz, more through the bridge hill and above.", BRIGHT, 0.289),
            body("Dark", "Stronger low modes, a lower and softer bridge hill, less air.", DARK, 0.097),
            Body::plain(),
        ],
    }
}

/// A room of the library at a mix, with the piano presets' usual figures.
fn room(name: &str, mix_db: f32, size: f32, duration: f32) -> Reverb {
    Reverb {
        on: true,
        room: name.to_owned(),
        mix_db,
        size,
        duration,
        pre_delay: 0.02,
        early_reflections_db: 0.0,
        tone: 0.0,
        highpass_hz: 20.0,
    }
}

/// The engine's defaults without the instrument's own small ambience: the
/// library's room does that.
fn dry() -> Settings {
    let mut settings = Settings::default();
    settings.room.room_mix = 0.0;
    settings.room.early_reflections = 0.0;
    settings
}

fn preset(name: &str, description: &str, tags: &[&str], body: &str, reverb: Reverb, settings: Settings) -> Preset {
    Preset {
        identity: library::preset::Identity {
            name: name.to_owned(),
            description: description.to_owned(),
            instrument: NAME.to_owned(),
            variant: String::new(),
            extra: String::new(),
        },
        author: "Omnicoustic".to_owned(),
        tags: tags.iter().map(|&tag| tag.to_owned()).collect(),
        body: body.to_owned(),
        expression: 0.5,
        vibrato: 0.0,
        settings,
        reverb,
    }
}

fn presets() -> Vec<Preset> {
    let hall = || room("Small Hall", -8.0, 14.0, 1.4);
    let studio = || room("Jazz studio", -12.0, 10.0, 0.8);
    let concert = || room("Concert Hall", -7.0, 24.0, 2.2);
    let off = || Reverb { on: false, ..room("Small Hall", -8.0, 14.0, 1.4) };
    let with = |change: fn(&mut Settings)| {
        let mut settings = dry();
        change(&mut settings);
        settings
    };
    vec![
        preset("Violin", "The Classic body in a small hall.", &["Solo"], "Classic", hall(), dry()),
        preset("Violin Studio", "Close and dry, for a mix.", &["Solo", "Studio"], "Classic", studio(), dry()),
        preset(
            "Violin Soloist",
            "The Bright body with a firm bow, in a concert hall.",
            &["Solo", "Concert"],
            "Bright",
            concert(),
            with(|s| {
                s.controller.pressure = 0.6;
                s.bow_position = 0.1;
            }),
        ),
        preset(
            "Violin Chamber",
            "The Dark body, the bow over the fingerboard's end.",
            &["Chamber"],
            "Dark",
            hall(),
            with(|s| {
                s.controller.pressure = 0.42;
                s.bow_position = 0.14;
            }),
        ),
        preset(
            "Violin Con Sordino",
            "The mute on the bridge.",
            &["Solo"],
            "Classic",
            hall(),
            with(|s| s.chain.mute = Mute::On),
        ),
        preset(
            "Violin Sul Ponticello",
            "The bow at the bridge, in a fast tremolo by the beat.",
            &["Effect"],
            "Bright",
            hall(),
            with(|s| {
                s.bow_position = 0.05;
                s.tremolo.speed = Some(Speed::Fast);
            }),
        ),
        preset(
            "Violin Pizzicato",
            "Plucked, every string ringing on.",
            &["Plucked"],
            "Classic",
            hall(),
            with(|s| s.play = Play::Plucked(Kind::Pizzicato)),
        ),
        preset(
            "Violin Col Legno",
            "Struck with the wood of the bow.",
            &["Effect"],
            "Classic",
            hall(),
            with(|s| s.play = Play::Plucked(Kind::ColLegno)),
        ),
        preset(
            "Fiddle",
            "Double stops when two keys go down together, the strings ringing, a wide bend.",
            &["Folk"],
            "Bright",
            studio(),
            with(|s| {
                s.lines = Lines::Auto;
                s.chain.open_strings = 0.8;
                s.notes.bend_range = [2.0, 2.0];
                s.notes.portamento = Some(1.5);
            }),
        ),
        preset(
            "Violin Breath",
            "For a breath controller: the breath starts and shapes each bow.",
            &["Controller"],
            "Classic",
            hall(),
            with(|s| s.player.breath = Some(violin::player::Breath::default())),
        ),
        preset(
            "Violin MPE",
            "For an MPE controller: each key's pressure is its bow, its slide the bow's weight, its bend the finger.",
            &["Controller"],
            "Classic",
            hall(),
            with(|s| {
                s.profile = Profile::Mpe;
                s.notes.bend_range = [48.0, 48.0];
            }),
        ),
        preset(
            "Violin Plain",
            "No body resonances and no room: the strings, with the instrument's own small ambience.",
            &["Reference"],
            "Plain",
            off(),
            Settings::default(),
        ),
    ]
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir =
        std::env::args().nth(1).unwrap_or_else(|| concat!(env!("CARGO_MANIFEST_DIR"), "/../../library").to_owned());
    let model = model();
    let mut writer = Writer::create(&dir, ModelKind::Violin)?;
    writer.model(&model.identity, &model)?;
    let presets = presets();
    for preset in &presets {
        writer.preset_of(&model.identity, &preset.identity.name, preset)?;
    }
    writer.finish()?;
    println!("{dir}: {NAME} with {} bodies and {} presets", model.bodies.len(), presets.len());
    Ok(())
}

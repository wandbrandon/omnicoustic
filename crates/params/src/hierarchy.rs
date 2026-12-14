//! Where each parameter sits in the instrument pipeline, MIDI through the
//! instrument and its microphones to the effects and the output, with a
//! stable name for saved patches, plugin automation and the coding API.
//! The ids are those of [`crate::entries::ENTRIES`], which a test keeps this
//! table in step with.

/// The stages of the pipeline, in signal order, and what is not part of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Layer {
    /// Turns MIDI into what a model plays: velocity curves, aftertouch.
    Midi,
    /// Belongs to one kind of instrument: pedals, hammers, pickups.
    Model,
    /// Any instrument model may take it, if it declares it: tuning, action.
    Shared,
    /// What listens to the instrument: mic placement, models and sends.
    Microphones,
    /// Works on the mixed audio: delay, chorus, reverb.
    Effects,
    /// The end of the chain: volume, limiter.
    Output,
    /// Settings of the host program, not of a patch: rate, polyphony.
    Host,
    /// How a patch combines other patches.
    Patch,
    /// In the table for its ids, with nothing to set.
    Internal,
}

/// A parameter's place in the pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    pub(crate) id: u16,
    pub(crate) layer: Layer,
    /// The graph node it is edited on.
    pub(crate) node: &'static str,
    /// Its name within the node.
    pub(crate) name: &'static str,
}

impl Place {
    /// The stable name, such as `tuning.diapason`.
    pub fn stable_name(&self) -> String {
        format!("{}.{}", self.node, self.name)
    }
}

const fn p(id: u16, layer: Layer, node: &'static str, name: &'static str) -> Place {
    Place { id, layer, node, name }
}

use Layer::*;

/// Every parameter, by id.
pub static PLACES: [Place; 325] = [
    p(0, Internal, "internal", "invalid"),
    p(1, Host, "engine", "sample_rate"),
    p(2, Host, "engine", "internal_sample_rate"),
    p(3, Host, "engine", "max_polyphony"),
    p(4, Host, "engine", "polyphony_cpu"),
    p(5, Host, "engine", "multicore"),
    p(6, Model, "pedals", "pedal"),
    p(7, Model, "pedals", "sustain"),
    p(8, Model, "pedals", "soft"),
    p(9, Model, "pedals", "sostenuto"),
    p(10, Model, "pedals", "super_sostenuto"),
    p(11, Model, "pedals", "harmonic"),
    p(12, Model, "pedals", "rattle"),
    p(13, Model, "pedals", "buff_stop"),
    p(14, Model, "pedals", "celeste"),
    p(15, Model, "pedals", "pinch_harmonic"),
    p(16, Model, "pedals", "glissando"),
    p(17, Model, "pedals", "mozart_rail"),
    p(18, Model, "pedals", "thunder"),
    p(19, Model, "pedals", "reversed_sustain"),
    p(20, Midi, "midi", "pitch_bend"),
    p(21, Midi, "midi", "aftertouch"),
    p(22, Model, "gestures", "bow"),
    p(23, Model, "gestures", "fret"),
    p(24, Output, "output", "volume"),
    p(25, Shared, "dynamics", "note_volume"),
    p(26, Output, "output", "post_effect_gain"),
    p(27, Microphones, "microphones", "stereo_width"),
    p(28, Shared, "tuning", "diapason"),
    p(29, Shared, "tuning", "detune"),
    p(30, Shared, "tuning", "octave_stretching"),
    p(31, Shared, "tuning", "stretch_points"),
    p(32, Shared, "tuning", "stretch_roughness"),
    p(33, Shared, "tuning", "unison"),
    p(34, Shared, "tuning", "unison_per_note"),
    p(35, Shared, "tuning", "unison_balance"),
    p(36, Shared, "tuning", "unison_balance_per_note"),
    p(37, Shared, "tuning", "smear"),
    p(38, Shared, "tuning", "direct_sound"),
    p(39, Shared, "tuning", "direct_sound_per_note"),
    p(40, Shared, "condition", "amount"),
    p(41, Shared, "condition", "seed"),
    p(42, Model, "body", "virtuosity"),
    p(43, Model, "voicing", "hardness_piano"),
    p(44, Model, "voicing", "hardness_piano_per_note"),
    p(45, Model, "voicing", "hardness_mezzo"),
    p(46, Model, "voicing", "hardness_mezzo_per_note"),
    p(47, Model, "voicing", "hardness_forte"),
    p(48, Model, "voicing", "hardness_forte_per_note"),
    p(49, Model, "voicing", "hardness"),
    p(50, Model, "voicing", "hardness_per_note"),
    p(51, Model, "voicing", "spectrum_profile"),
    p(52, Model, "voicing", "spectrum_profile_per_note"),
    p(53, Model, "voicing", "hammer_noise"),
    p(54, Model, "voicing", "hammer_noise_per_note"),
    p(55, Model, "voicing", "strike_point"),
    p(56, Model, "voicing", "strike_point_per_note"),
    p(57, Model, "voicing", "hammer_tone"),
    p(58, Model, "voicing", "hammer_tone_per_note"),
    p(59, Model, "pedals", "pinch_harmonic_point"),
    p(60, Model, "pedals", "pinch_harmonic_point_per_note"),
    p(61, Model, "voicing", "character"),
    p(62, Model, "voicing", "character_per_note"),
    p(63, Model, "body", "blooming_energy"),
    p(64, Model, "body", "blooming_energy_per_note"),
    p(65, Model, "body", "blooming_inertia"),
    p(66, Model, "body", "blooming_inertia_per_note"),
    p(67, Model, "pickups", "pickup_symmetry"),
    p(68, Model, "pickups", "pickup_symmetry_per_note"),
    p(69, Model, "pickups", "pickup_distance"),
    p(70, Model, "pickups", "pickup_distance_per_note"),
    p(71, Model, "pickups", "clavinet_low"),
    p(72, Model, "pickups", "clavinet_high"),
    p(73, Model, "pickups", "clavinet_ab"),
    p(74, Model, "pickups", "clavinet_cd"),
    p(75, Model, "pickups", "clavinet_brilliant"),
    p(76, Model, "pickups", "clavinet_treble"),
    p(77, Model, "pickups", "clavinet_medium"),
    p(78, Model, "pickups", "clavinet_soft"),
    p(79, Model, "voicing", "soft_level"),
    p(80, Model, "body", "impedance"),
    p(81, Model, "body", "impedance_per_note"),
    p(82, Model, "body", "impedance_cutoff"),
    p(83, Model, "body", "impedance_cutoff_per_note"),
    p(84, Model, "body", "impedance_slope"),
    p(85, Model, "body", "impedance_slope_per_note"),
    p(86, Model, "body", "string_length"),
    p(87, Model, "body", "string_length_per_note"),
    p(88, Model, "body", "sympathetic_resonance"),
    p(89, Model, "body", "sympathetic_resonance_per_note"),
    p(90, Model, "body", "duplex_scale"),
    p(91, Model, "body", "duplex_scale_per_note"),
    p(92, Model, "external_audio", "mix"),
    p(93, Model, "external_audio", "tone"),
    p(94, Model, "body", "quadratic_effect"),
    p(95, Model, "body", "quadratic_effect_per_note"),
    p(96, Shared, "dynamics", "amount"),
    p(97, Shared, "dynamics", "amount_per_note"),
    p(98, Microphones, "microphones", "sound_speed"),
    p(99, Model, "lid", "position"),
    p(100, Model, "lid", "open"),
    p(101, Shared, "action", "noises"),
    p(102, Model, "voicing", "hammer_tine_noise"),
    p(103, Model, "voicing", "hammer_tine_noise_per_note"),
    p(104, Midi, "midi", "aftertouch_sensitivity"),
    p(105, Midi, "midi", "aftertouch_sensitivity_per_note"),
    p(106, Shared, "action", "damper_noise"),
    p(107, Shared, "action", "damper_noise_per_note"),
    p(108, Model, "pedals", "felt_thickness"),
    p(109, Shared, "action", "damper_position"),
    p(110, Shared, "action", "damper_position_per_note"),
    p(111, Shared, "action", "last_damper"),
    p(112, Shared, "action", "mute"),
    p(113, Shared, "action", "mute_per_note"),
    p(114, Shared, "note_effects", "attack_envelope"),
    p(115, Shared, "note_effects", "attack_envelope_per_note"),
    p(116, Shared, "bounce", "attack_envelope"),
    p(117, Shared, "bounce", "attack_envelope_per_note"),
    p(118, Model, "harpsichord", "register"),
    p(119, Model, "harpsichord", "register_level"),
    p(120, Model, "harpsichord", "register_detune"),
    p(121, Model, "harpsichord", "register_buff"),
    p(122, Model, "pedals", "pedal_noise"),
    p(123, Shared, "action", "key_release_noise"),
    p(124, Shared, "action", "key_release_noise_per_note"),
    p(125, Shared, "action", "damping_duration"),
    p(126, Shared, "action", "damping_duration_per_note"),
    p(127, Model, "keyboard", "diatonic_mode"),
    p(128, Model, "keyboard", "range_extension"),
    p(129, Model, "guitar", "easy_fingering"),
    p(130, Model, "guitar", "legato"),
    p(131, Model, "guitar", "body"),
    p(132, Effects, "reverb", "on"),
    p(133, Effects, "reverb", "duration"),
    p(134, Effects, "reverb", "mix"),
    p(135, Effects, "reverb", "room_size"),
    p(136, Effects, "reverb", "pre_delay"),
    p(137, Effects, "reverb", "early_reflections"),
    p(138, Effects, "reverb", "tone"),
    p(139, Effects, "reverb", "low_cut"),
    p(140, Effects, "reverb", "envelope"),
    p(141, Effects, "reverb", "resampling"),
    p(142, Shared, "bounce", "on"),
    p(143, Shared, "bounce", "delay"),
    p(144, Shared, "bounce", "sync"),
    p(145, Shared, "bounce", "sync_speed"),
    p(146, Shared, "bounce", "velocity_sensitivity"),
    p(147, Shared, "bounce", "delay_loss"),
    p(148, Shared, "bounce", "velocity_loss"),
    p(149, Shared, "bounce", "humanization"),
    p(150, Effects, "effect_slot", "slot"),
    p(151, Effects, "tremolo", "params"),
    p(152, Effects, "wah", "params"),
    p(153, Effects, "chorus", "params"),
    p(154, Effects, "flanger", "params"),
    p(155, Effects, "phaser", "params"),
    p(156, Effects, "noise", "params"),
    p(157, Effects, "amp", "params"),
    p(158, Effects, "fuzz", "params"),
    p(159, Effects, "delay", "params"),
    p(160, Effects, "compressor", "params"),
    p(161, Effects, "compressor2", "params"),
    p(162, Effects, "eq5", "params"),
    p(163, Effects, "effect_slot", "on"),
    p(164, Effects, "effect_slot", "sync"),
    p(165, Effects, "effect_slot", "sync_speed"),
    p(166, Effects, "effect_slot", "param"),
    p(167, Effects, "tremolo", "depth"),
    p(168, Effects, "tremolo", "rate"),
    p(169, Effects, "tremolo", "mono"),
    p(170, Effects, "tremolo", "lfo_shape"),
    p(171, Effects, "tremolo", "lfo_skew"),
    p(172, Effects, "wah", "mix"),
    p(173, Effects, "wah", "pedal"),
    p(174, Effects, "wah", "threshold"),
    p(175, Effects, "wah", "rate"),
    p(176, Effects, "wah", "depth"),
    p(177, Effects, "chorus", "mix"),
    p(178, Effects, "chorus", "rate"),
    p(179, Effects, "chorus", "depth"),
    p(180, Effects, "chorus", "stereo"),
    p(181, Effects, "flanger", "delay"),
    p(182, Effects, "flanger", "mix"),
    p(183, Effects, "flanger", "rate"),
    p(184, Effects, "flanger", "depth"),
    p(185, Effects, "flanger", "stereo"),
    p(186, Effects, "flanger", "feedback"),
    p(187, Effects, "phaser", "pedal"),
    p(188, Effects, "phaser", "mix"),
    p(189, Effects, "phaser", "spread"),
    p(190, Effects, "phaser", "feedback"),
    p(191, Effects, "phaser", "stages"),
    p(192, Effects, "phaser", "rate"),
    p(193, Effects, "phaser", "intensity"),
    p(194, Effects, "noise", "noise_db"),
    p(195, Effects, "noise", "noise_crackle_db"),
    p(196, Effects, "noise", "noise_crackle_density"),
    p(197, Effects, "noise", "noise_dust"),
    p(198, Effects, "noise", "air_lows"),
    p(199, Effects, "noise", "air_high"),
    p(200, Effects, "amp", "mix"),
    p(201, Effects, "amp", "drive"),
    p(202, Effects, "amp", "tone_bass"),
    p(203, Effects, "amp", "tone_midrange"),
    p(204, Effects, "amp", "tone_treble"),
    p(205, Effects, "fuzz", "mix"),
    p(206, Effects, "fuzz", "level"),
    p(207, Effects, "fuzz", "drive"),
    p(208, Effects, "delay", "mix"),
    p(209, Effects, "delay", "polarity"),
    p(210, Effects, "delay", "time"),
    p(211, Effects, "delay", "feedback"),
    p(212, Effects, "delay", "tone"),
    p(213, Effects, "delay", "ping_pong"),
    p(214, Effects, "compressor", "mix"),
    p(215, Effects, "compressor", "ratio"),
    p(216, Effects, "compressor", "threshold"),
    p(217, Effects, "compressor", "knee"),
    p(218, Effects, "compressor", "attack"),
    p(219, Effects, "compressor", "release"),
    p(220, Effects, "compressor", "makeup_gain"),
    p(221, Effects, "compressor2", "mix"),
    p(222, Effects, "compressor2", "ratio"),
    p(223, Effects, "compressor2", "threshold"),
    p(224, Effects, "compressor2", "attack"),
    p(225, Effects, "compressor2", "release"),
    p(226, Effects, "compressor2", "makeup_gain"),
    p(227, Effects, "eq5", "band1_frequency"),
    p(228, Effects, "eq5", "band1_q"),
    p(229, Effects, "eq5", "band1_gain"),
    p(230, Effects, "eq5", "band1_kind"),
    p(231, Effects, "eq5", "band1_on"),
    p(232, Effects, "eq5", "band2_frequency"),
    p(233, Effects, "eq5", "band2_q"),
    p(234, Effects, "eq5", "band2_gain"),
    p(235, Effects, "eq5", "band2_kind"),
    p(236, Effects, "eq5", "band2_on"),
    p(237, Effects, "eq5", "band3_frequency"),
    p(238, Effects, "eq5", "band3_q"),
    p(239, Effects, "eq5", "band3_gain"),
    p(240, Effects, "eq5", "band3_kind"),
    p(241, Effects, "eq5", "band3_on"),
    p(242, Effects, "eq5", "band4_frequency"),
    p(243, Effects, "eq5", "band4_q"),
    p(244, Effects, "eq5", "band4_gain"),
    p(245, Effects, "eq5", "band4_kind"),
    p(246, Effects, "eq5", "band4_on"),
    p(247, Effects, "eq5", "band5_frequency"),
    p(248, Effects, "eq5", "band5_q"),
    p(249, Effects, "eq5", "band5_gain"),
    p(250, Effects, "eq5", "band5_kind"),
    p(251, Effects, "eq5", "band5_on"),
    p(252, Output, "output", "limiter"),
    p(253, Output, "output", "limiter_sharpness"),
    p(254, Output, "output", "limiter_threshold"),
    p(255, Output, "output", "limiter_gain"),
    p(256, Shared, "note_effects", "lfo_shape"),
    p(257, Shared, "note_effects", "lfo_skew"),
    p(258, Shared, "note_effects", "lfo_rate"),
    p(259, Shared, "note_effects", "lfo_phase"),
    p(260, Shared, "note_effects", "lfo_phase_locked"),
    p(261, Shared, "note_effects", "onset"),
    p(262, Shared, "note_effects", "onset_fine"),
    p(263, Shared, "note_effects", "vibrato"),
    p(264, Shared, "note_effects", "vibrato_fine"),
    p(265, Shared, "note_effects", "vibrato_offset"),
    p(266, Shared, "note_effects", "tremolo"),
    p(267, Shared, "note_effects", "tremolo_fine"),
    p(268, Shared, "note_effects", "tremolo_phase"),
    p(269, Shared, "note_effects", "monophonic"),
    p(270, Shared, "note_effects", "legato"),
    p(271, Shared, "note_effects", "portamento"),
    p(272, Shared, "note_effects", "portamento_constant_rate"),
    p(273, Host, "metronome", "on"),
    p(274, Host, "metronome", "bpm"),
    p(275, Host, "metronome", "volume"),
    p(276, Model, "pedals", "recall"),
    p(277, Microphones, "microphones", "wall_distance"),
    p(278, Microphones, "microphones", "wall_reflection"),
    p(279, Microphones, "microphones", "mic"),
    p(280, Output, "output", "bus_routing"),
    p(281, Microphones, "microphones", "level_compensation"),
    p(282, Microphones, "microphones", "delay_compensation"),
    p(283, Microphones, "microphones", "on"),
    p(284, Microphones, "microphones", "proximity_compensation"),
    p(285, Microphones, "microphones", "x"),
    p(286, Microphones, "microphones", "y"),
    p(287, Microphones, "microphones", "z"),
    p(288, Microphones, "microphones", "azimuth"),
    p(289, Microphones, "microphones", "elevation"),
    p(290, Microphones, "microphones", "send"),
    p(291, Microphones, "microphones", "send_level"),
    p(292, Microphones, "microphones", "send_pan"),
    p(293, Microphones, "microphones", "send_invert_left"),
    p(294, Microphones, "microphones", "send_invert_right"),
    p(295, Microphones, "microphones", "send_delay_left"),
    p(296, Microphones, "microphones", "send_delay_right"),
    p(297, Microphones, "microphones", "send_solo"),
    p(298, Microphones, "microphones", "send_mute"),
    p(299, Output, "output", "bus_volume"),
    p(300, Output, "output", "bus_pan"),
    p(301, Microphones, "microphones", "head"),
    p(302, Microphones, "microphones", "head_diameter"),
    p(303, Microphones, "microphones", "head_angle"),
    p(304, Shared, "equalizer", "curve"),
    p(305, Shared, "equalizer", "on"),
    p(306, Shared, "equalizer", "resonance_curve"),
    p(307, Shared, "equalizer", "resonance_duration"),
    p(308, Midi, "midi", "velocity_curve"),
    p(309, Midi, "midi", "velocity_offset"),
    p(310, Midi, "midi", "velocity_offset_per_note"),
    p(311, Midi, "midi", "note_off_curve"),
    p(312, Midi, "midi", "sustain_curve"),
    p(313, Midi, "midi", "aftertouch_curve"),
    p(314, Midi, "midi", "global_curves"),
    p(315, Midi, "midi", "global_velocity_curve"),
    p(316, Midi, "midi", "global_note_off_curve"),
    p(317, Midi, "midi", "global_sustain_curve"),
    p(318, Midi, "midi", "damper_velocity_threshold"),
    p(319, Patch, "morphing", "ingredient_weight"),
    p(320, Patch, "morphing", "layer_weight"),
    p(321, Patch, "morphing", "amount"),
    p(322, Patch, "morphing", "smooth"),
    p(323, Internal, "internal", "mid"),
    p(324, Internal, "internal", "ctrl"),
];

/// The place of a parameter.
pub fn place(id: u16) -> Option<&'static Place> {
    PLACES.get(id as usize)
}

/// The place with this stable name, such as `tuning.diapason`.
pub fn by_stable_name(name: &str) -> Option<&'static Place> {
    let (node, within) = name.split_once('.')?;
    PLACES.iter().find(|p| p.node == node && p.name == within)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entries::ENTRIES;
    use std::collections::HashSet;

    #[test]
    fn every_parameter_has_one_place() {
        assert_eq!(PLACES.len(), ENTRIES.len());
        for (i, place) in PLACES.iter().enumerate() {
            assert_eq!(place.id as usize, i, "{}", place.stable_name());
        }
    }

    #[test]
    fn stable_names_are_unique_and_well_formed() {
        let mut seen = HashSet::new();
        for place in &PLACES {
            let name = place.stable_name();
            assert!(seen.insert(name.clone()), "{name} is used twice");
            assert!(
                name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'.'),
                "{name}"
            );
        }
    }

    /// A curve per note belongs with the value it refines.
    #[test]
    fn per_note_curves_sit_beside_their_value() {
        for (place, entry) in PLACES.iter().zip(&ENTRIES) {
            if entry.kind == 4 && place.name.ends_with("_per_note") {
                let base = place.name.trim_end_matches("_per_note");
                assert!(PLACES.iter().any(|p| p.node == place.node && p.name == base), "{}", place.stable_name());
            }
        }
    }

    /// The hierarchy as first asked for.
    #[test]
    fn the_examples_are_where_they_were_asked_for() {
        for (name, layer) in [
            ("pedals.sustain", Model),
            ("pedals.pinch_harmonic", Model),
            ("pedals.pedal_noise", Model),
            ("output.limiter", Output),
            ("output.volume", Output),
            ("dynamics.amount", Shared),
            ("microphones.x", Microphones),
            ("tuning.diapason", Shared),
            ("action.damper_position", Shared),
            ("midi.velocity_curve", Midi),
            ("midi.aftertouch", Midi),
            ("eq5.band1_gain", Effects),
            ("delay.time", Effects),
            ("reverb.mix", Effects),
        ] {
            assert_eq!(by_stable_name(name).map(|p| p.layer), Some(layer), "{name}");
        }
    }
}

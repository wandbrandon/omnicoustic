//! A [`Patch`]: the preset of whichever kind of instrument plays it, as
//! the session, a window and a project hold it.
use crate::{Parameter, Preset, Result};
use ::library::ParameterError;
use ::library::preset::organ::OrganPreset;
use ::violin::preset::Preset as ViolinPreset;
use serde::{Deserialize, Serialize};

/// A preset of a keyed instrument, of an organ or of a violin.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Patch {
    Keyed(Preset),
    Organ(OrganPreset),
    Violin(ViolinPreset),
}

impl From<Preset> for Patch {
    fn from(preset: Preset) -> Self {
        Patch::Keyed(preset)
    }
}

impl From<OrganPreset> for Patch {
    fn from(preset: OrganPreset) -> Self {
        Patch::Organ(preset)
    }
}

/// What every kind of preset gives a [`Patch`].
trait Settings {
    fn name(&self) -> &str;
    fn parameters(&self) -> Vec<Parameter>;
    fn parameter(&self, identifier: &str) -> std::result::Result<Parameter, ParameterError>;
    fn set(&mut self, identifier: &str, value: f32) -> std::result::Result<(), ParameterError>;
    fn to_ron(&self) -> Result<String>;
    fn check(&self) -> Result<()>;
}

/// The library's preset types give the same things under the same names.
macro_rules! settings {
    ($($preset:ty),+) => {$(
        impl Settings for $preset {
            fn name(&self) -> &str {
                &self.identity.name
            }

            fn parameters(&self) -> Vec<Parameter> {
                <$preset>::parameters(self)
            }

            fn parameter(&self, identifier: &str) -> std::result::Result<Parameter, ParameterError> {
                <$preset>::parameter(self, identifier)
            }

            fn set(&mut self, identifier: &str, value: f32) -> std::result::Result<(), ParameterError> {
                <$preset>::set(self, identifier, value).map(drop)
            }

            fn to_ron(&self) -> Result<String> {
                Ok(ron::ser::to_string_pretty(self, ron::ser::PrettyConfig::default())?)
            }

            fn check(&self) -> Result<()> {
                Ok(::library::finite::check(self)?)
            }
        }
    )+};
}

settings!(Preset, OrganPreset, ViolinPreset);

impl Patch {
    fn settings(&self) -> &dyn Settings {
        match self {
            Patch::Keyed(preset) => preset,
            Patch::Organ(preset) => preset,
            Patch::Violin(preset) => preset,
        }
    }

    fn settings_mut(&mut self) -> &mut dyn Settings {
        match self {
            Patch::Keyed(preset) => preset,
            Patch::Organ(preset) => preset,
            Patch::Violin(preset) => preset,
        }
    }

    pub fn name(&self) -> &str {
        self.settings().name()
    }

    pub fn keyed(&self) -> Option<&Preset> {
        match self {
            Patch::Keyed(preset) => Some(preset),
            Patch::Organ(_) | Patch::Violin(_) => None,
        }
    }

    pub fn keyed_mut(&mut self) -> Option<&mut Preset> {
        match self {
            Patch::Keyed(preset) => Some(preset),
            Patch::Organ(_) | Patch::Violin(_) => None,
        }
    }

    pub fn organ(&self) -> Option<&OrganPreset> {
        match self {
            Patch::Organ(preset) => Some(preset),
            Patch::Keyed(_) | Patch::Violin(_) => None,
        }
    }

    pub fn organ_mut(&mut self) -> Option<&mut OrganPreset> {
        match self {
            Patch::Organ(preset) => Some(preset),
            Patch::Keyed(_) | Patch::Violin(_) => None,
        }
    }

    pub fn violin(&self) -> Option<&ViolinPreset> {
        match self {
            Patch::Violin(preset) => Some(preset),
            Patch::Keyed(_) | Patch::Organ(_) => None,
        }
    }

    pub fn violin_mut(&mut self) -> Option<&mut ViolinPreset> {
        match self {
            Patch::Violin(preset) => Some(preset),
            Patch::Keyed(_) | Patch::Organ(_) => None,
        }
    }

    /// Every scalar setting, in its table's order.
    pub fn parameters(&self) -> Vec<Parameter> {
        self.settings().parameters()
    }

    /// A scalar setting, by its identifier.
    ///
    /// # Errors
    ///
    /// [`ParameterError::Unknown`] for an identifier this kind of preset does not have.
    pub fn parameter(&self, identifier: &str) -> std::result::Result<Parameter, ParameterError> {
        self.settings().parameter(identifier)
    }

    /// Sets a scalar setting; values outside its range are rejected.
    ///
    /// # Errors
    ///
    /// An unknown identifier, a value outside the setting's range, or a fraction for a
    /// switch or a choice.
    pub fn set(&mut self, identifier: &str, value: f32) -> std::result::Result<(), ParameterError> {
        self.settings_mut().set(identifier, value)
    }

    /// The RON the preset is saved as: its own, without the kind, which
    /// its instrument tells ([`crate::Instrument::saved`]).
    ///
    /// # Errors
    ///
    /// [`crate::Error::Write`] when the preset does not serialize.
    pub fn to_ron(&self) -> Result<String> {
        self.settings().to_ron()
    }

    /// Checks a patch that came from outside (a file, a host's project):
    /// every number in it is finite.
    ///
    /// # Errors
    ///
    /// [`crate::Error::NotFinite`] naming the first number that is not.
    pub fn check(&self) -> Result<()> {
        self.settings().check()
    }
}

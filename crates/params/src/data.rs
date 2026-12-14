//! The 9.2.5 trial's host parameter list (`data/public.ron`) and skin slider
//! bindings (`data/bindings.ron`), from its host-list builder and slider
//! constructors run under emulation.
use crate::Rows;
use crate::rows::embedded;
use crate::table::{Binding, PublicParam};

/// The host-visible parameter list, in host order,
/// one row per parameter.
pub static PUBLIC: Rows<PublicParam> = Rows::new(|| embedded!("public.ron"));

/// XUIParamSlider / XUIParamSliderWithFineTune construction sites.
pub static BINDINGS: Rows<Binding> = Rows::new(|| embedded!("bindings.ron"));

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_files_hold_215_public_parameters_and_157_bindings() {
        assert_eq!(PUBLIC.len(), 215);
        assert_eq!(BINDINGS.len(), 157);
        let mut paths: Vec<[u16; 6]> = PUBLIC.iter().map(|p| p.path).collect();
        paths.sort();
        paths.dedup();
        assert_eq!(paths.len(), PUBLIC.len(), "one row per parameter");
    }
}

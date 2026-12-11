//! Film negative conversion: the edit side of the Negative section.
//!
//! A camera scan of a film negative is a picture of transmittance:
//! high where the film is thin (the scene's shadows), low where it
//! is dense (the scene's highlights). The conversion inverts that
//! by density, in linear working space, in the engine's Negative
//! stage (`greycard_core::develop::negative`), which this struct's
//! fields parameterize. The film base is the zero of density: the
//! clear film, sampled with the dropper in the panel, or the
//! fallback below when nothing has been sampled.
//!
//! The section is global only, like the black and white: a mask
//! does not carry a Negative look. A picture is a negative or it
//! is not, for the whole frame.

use serde::{Deserialize, Serialize};

/// The density a scan can hold before the pipeline calls it the
/// ceiling: the same number as the core op's, kept beside it so the
/// panel's sliders read in the same units. The op's is the
/// authority; this one is only the panel's range.
pub const DENSITY_CEILING: f32 = 4.0;

/// The white point's default, in density: the densest scene
/// content a normal negative holds, relative to its base. The auto
/// points the op measures per frame replace it whenever the auto
/// toggle is on, which it is by default, so this is what a frame
/// converts at only once the user has turned the auto off without
/// moving a slider.
pub const WHITE_DEFAULT: f32 = 2.0;

/// The black point's default, in density: the thinnest scene
/// content, at the base itself. As with the white point, the auto
/// points replace it while the auto toggle is on.
pub const BLACK_DEFAULT: f32 = 0.0;

/// A generic C-41 base, in linear working space, per channel: the
/// fallback the conversion uses when no base has been sampled, so a
/// negative still converts, approximately, with a visible warning
/// in the panel. These are provisional typical values for an orange
/// base, not measured from a named roll: replace them with a base
/// measured from a reference roll of Portra 400 on the A7R V when
/// that frame exists, and say which roll in the comment then. For
/// black and white the fallback is `[1.0, 1.0, 1.0]`, no mask,
/// because black and white film has none.
pub const FALLBACK_BASE: [f32; 3] = [0.80, 0.50, 0.30];

/// What kind of film the frame is: what the conversion does with
/// the base and the black and white points.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FilmType {
    /// C-41 or ECN-2: an orange mask, removed by the base
    /// subtraction, and per-channel black and white points.
    ColorNegative,
    /// A mono negative: no orange mask, and the three channels
    /// share one black and one white point, and one base, so the
    /// output is neutral.
    BlackWhiteNegative,
    /// A positive, E-6: the section does nothing. The stage is not
    /// added to the list at all, so a slide frame with the section
    /// on renders exactly as with it off.
    Slide,
    /// A type a later build writes: color negative here, so it
    /// renders neutral rather than failing to open, following the
    /// white balance's unknown-mode pattern.
    #[serde(other)]
    Unknown,
}

impl FilmType {
    /// The types the panel offers, in order.
    pub const ALL: [FilmType; 3] = [
        FilmType::ColorNegative,
        FilmType::BlackWhiteNegative,
        FilmType::Slide,
    ];

    /// The panel's word for it.
    pub fn name(self) -> &'static str {
        match self {
            FilmType::ColorNegative => "Color negative",
            FilmType::BlackWhiteNegative => "Black and white negative",
            FilmType::Slide => "Slide",
            FilmType::Unknown => "Color negative",
        }
    }

    /// The type by its serialized name; none for one this build
    /// does not know.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.serialized() == name)
    }

    /// The name as written in a sidecar.
    pub fn serialized(self) -> &'static str {
        match self {
            FilmType::ColorNegative => "color-negative",
            FilmType::BlackWhiteNegative => "black-white-negative",
            FilmType::Slide => "slide",
            FilmType::Unknown => "color-negative",
        }
    }

    /// The type as the conversion reads it: an unknown type is a
    /// color negative, neutral.
    pub fn known(self) -> Self {
        match self {
            FilmType::Unknown => FilmType::ColorNegative,
            known => known,
        }
    }
}

/// How the stored base was got, so the panel can show "sampled",
/// "manual", "from roll", or "fallback", and so a roll sync can
/// tell a sampled base from a guessed one. It is not in the develop
/// key beyond the base values themselves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BaseSource {
    /// The dropper in the panel, on clear unexposed film.
    Sampled,
    /// Typed in by hand, in the fields beside the swatch.
    Manual,
    /// No base sampled yet: the fallback in [`FALLBACK_BASE`], or
    /// `[1.0, 1.0, 1.0]` for black and white.
    Fallback,
    /// A source a later build writes: the fallback here, so it
    /// renders approximately rather than failing to open.
    #[serde(other)]
    Unknown,
}

impl BaseSource {
    /// The panel's word for it.
    pub fn name(self) -> &'static str {
        match self {
            BaseSource::Sampled => "sampled",
            BaseSource::Manual => "manual",
            BaseSource::Fallback => "fallback",
            BaseSource::Unknown => "fallback",
        }
    }

    /// The source as the conversion reads it: an unknown source is
    /// the fallback.
    pub fn known(self) -> Self {
        match self {
            BaseSource::Unknown => BaseSource::Fallback,
            known => known,
        }
    }
}

/// The Negative section: off by default, so a picture is a positive
/// until it is asked to be a negative converted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Negative {
    /// The section's switch.
    pub enabled: bool,
    /// What kind of film the frame is.
    pub film_type: FilmType,
    /// The sampled film base, in linear working space, per channel.
    /// `[1.0, 1.0, 1.0]` at the default, which means no base: with
    /// the source at Fallback the conversion uses
    /// [`Self::effective_base`], not this.
    pub base: [f32; 3],
    /// How the base was got.
    pub base_source: BaseSource,
    /// The conversion exposure, in stops, applied in density space.
    /// Plus brightens the positive. Zero by default: with the auto
    /// points measured after it, a nonzero default would move
    /// nothing visible.
    pub exposure: f32,
    /// Filtration, in stops per channel, applied in density space
    /// before the inversion. Plus brightens that channel in the
    /// positive: the opposite of the darkroom printing direction,
    /// where adding filtration holds a channel back, so the panel
    /// says so.
    pub balance: [f32; 3],
    /// The black point, in density, per channel: the thinnest scene
    /// content. Used only when [`Self::auto_black_white`] is off.
    pub black: [f32; 3],
    /// The white point, in density, per channel: the densest scene
    /// content. Used only when [`Self::auto_black_white`] is off.
    pub white: [f32; 3],
    /// Whether the black and white points are measured from the
    /// frame's histogram (the 0.1th and 99.9th percentiles of
    /// density), rather than the stored values above. The panel's
    /// sliders rest while this is on; turn it off to edit the
    /// stored values by hand, and the toggle turns it back on.
    /// Without this flag there is no way to tell a manual 0.0
    /// from an auto one.
    pub auto_black_white: bool,
    /// Whether the three channels share one black and one white
    /// point, taken as the median of the three. The panel edits the
    /// points shared in Phase 1; black and white film shares them
    /// always.
    pub black_white_linked: bool,
}

impl Default for Negative {
    fn default() -> Self {
        Self::OFF
    }
}

impl Negative {
    /// The section off, its base unsampled, its points at their
    /// defaults.
    pub const OFF: Self = Self {
        enabled: false,
        film_type: FilmType::ColorNegative,
        base: [1.0; 3],
        base_source: BaseSource::Fallback,
        exposure: 0.0,
        balance: [0.0; 3],
        black: [BLACK_DEFAULT; 3],
        white: [WHITE_DEFAULT; 3],
        auto_black_white: true,
        black_white_linked: true,
    };

    /// Whether this is the default: what the sidecar leaves out, so
    /// a sidecar with the section off writes exactly what it wrote
    /// before the feature. A section turned off after a base was
    /// sampled is not the default: the stored base and balance are
    /// kept, so turning it back on restores them.
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn is_off(&self) -> bool {
        !self.enabled
    }

    /// What acts: this conversion, or [`Self::OFF`] with the switch
    /// off, as `BlackWhite::effective` does it.
    pub fn effective(&self) -> Negative {
        if self.enabled {
            self.clone()
        } else {
            Self::OFF
        }
    }

    /// The section on, for a film type, at that type's defaults:
    /// what the panel turns on to. The exposure is zero for every
    /// type; a base is still unsampled, and the points are still
    /// auto.
    pub fn on(film_type: FilmType) -> Self {
        Self {
            enabled: true,
            film_type,
            ..Self::OFF
        }
    }

    /// The base the conversion subtracts, in linear working space:
    /// the stored base when one was sampled or typed, and the
    /// fallback when none was. For black and white the fallback is
    /// `[1.0, 1.0, 1.0]`, no mask. A black and white conversion
    /// shares the base as the mean of its channels, as the engine
    /// does, so the swatch shows the neutral mean a tinted sampled
    /// base converts with, not the tint itself.
    pub fn effective_base(&self) -> [f32; 3] {
        let base = match self.base_source.known() {
            BaseSource::Fallback => match self.film_type.known() {
                FilmType::BlackWhiteNegative => [1.0; 3],
                _ => FALLBACK_BASE,
            },
            _ => self.base,
        };
        match self.film_type.known() {
            FilmType::BlackWhiteNegative => {
                let mean = (base[0] + base[1] + base[2]) / 3.0;
                [mean; 3]
            }
            _ => base,
        }
    }

    /// Whether the conversion shares one black and one white point
    /// across the channels: always for black and white film, and
    /// for color when the link is on.
    pub fn shares_points(&self) -> bool {
        self.black_white_linked || matches!(self.film_type.known(), FilmType::BlackWhiteNegative)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_is_off_with_no_base_and_auto_points() {
        let n = Negative::default();
        assert!(n.is_off());
        assert!(n.is_default());
        assert_eq!(n.film_type, FilmType::ColorNegative);
        assert_eq!(n.base, [1.0; 3]);
        assert_eq!(n.base_source, BaseSource::Fallback);
        assert_eq!(n.exposure, 0.0);
        assert_eq!(n.balance, [0.0; 3]);
        assert_eq!(n.black, [BLACK_DEFAULT; 3]);
        assert_eq!(n.white, [WHITE_DEFAULT; 3]);
        assert!(n.auto_black_white);
        assert!(n.black_white_linked);
        assert_eq!(n.effective(), Negative::OFF);
        // The section on its own writes every field; it is the
        // edit that leaves it out at its default (see `Edit`).
    }

    #[test]
    fn turning_on_takes_zero_exposure_for_every_film_type() {
        for t in FilmType::ALL {
            let on = Negative::on(t);
            assert!(on.enabled);
            assert_eq!(on.exposure, 0.0, "{t:?}");
            assert!(on.auto_black_white);
            assert_eq!(on.base_source, BaseSource::Fallback);
        }
    }

    #[test]
    fn the_fallback_base_is_the_orange_mask_for_color_and_none_for_mono() {
        let color = Negative::OFF;
        assert_eq!(color.effective_base(), FALLBACK_BASE);
        let mono = Negative {
            film_type: FilmType::BlackWhiteNegative,
            ..Negative::OFF
        };
        assert_eq!(mono.effective_base(), [1.0; 3]);
        let sampled = Negative {
            base: [0.7, 0.4, 0.25],
            base_source: BaseSource::Sampled,
            ..Negative::OFF
        };
        assert_eq!(sampled.effective_base(), [0.7, 0.4, 0.25]);
        // A base typed by hand is used as typed, even at [1, 1, 1].
        let manual = Negative {
            base_source: BaseSource::Manual,
            ..Negative::OFF
        };
        assert_eq!(manual.effective_base(), [1.0; 3]);
    }

    #[test]
    fn black_and_white_shares_its_sampled_base_as_the_mean() {
        // A tinted sampled base converts neutrally for mono, so
        // the effective base is the mean, and the swatch shows it.
        // The values sum exactly, so the mean is exact.
        let mono = Negative {
            film_type: FilmType::BlackWhiteNegative,
            base: [0.75, 0.5, 0.25],
            base_source: BaseSource::Sampled,
            ..Negative::OFF
        };
        assert_eq!(mono.effective_base(), [0.5; 3]);
    }

    #[test]
    fn a_section_turned_off_keeps_its_base_and_is_not_the_default() {
        let mut n = Negative::on(FilmType::ColorNegative);
        n.base = [0.7, 0.4, 0.25];
        n.base_source = BaseSource::Sampled;
        n.balance = [0.2, 0.0, -0.1];
        n.enabled = false;
        assert!(!n.is_default());
        assert!(n.is_off());
        assert_eq!(n.effective(), Negative::OFF);
        // But it still writes, so turning it back on restores the base.
        let json = serde_json::to_string(&n).unwrap();
        assert!(json.contains("sampled"), "{json}");
        assert_eq!(serde_json::from_str::<Negative>(&json).unwrap(), n);
    }

    #[test]
    fn every_film_type_round_trips_by_name() {
        for t in FilmType::ALL {
            assert_eq!(FilmType::from_name(t.serialized()), Some(t));
            assert_eq!(t.known(), t);
        }
        assert_eq!(FilmType::from_name("slide"), Some(FilmType::Slide));
        assert_eq!(FilmType::from_name("positive"), None);
    }

    #[test]
    fn an_unknown_film_type_reads_as_color_negative_and_an_unknown_source_as_fallback() {
        let json = r#"{"enabled":true,"film_type":"infrared","base_source":"roll-call"}"#;
        let n: Negative = serde_json::from_str(json).expect("reads, not fails");
        assert!(n.enabled);
        assert_eq!(n.film_type, FilmType::Unknown);
        assert_eq!(n.film_type.known(), FilmType::ColorNegative);
        assert_eq!(n.base_source, BaseSource::Unknown);
        assert_eq!(n.base_source.known(), BaseSource::Fallback);
        assert_eq!(n.base_source.name(), "fallback");
        // And a sidecar from before the feature reads as off.
        let old: Negative = serde_json::from_str("{}").unwrap();
        assert_eq!(old, Negative::default());
    }

    #[test]
    fn a_full_section_round_trips() {
        let n = Negative {
            enabled: true,
            film_type: FilmType::ColorNegative,
            base: [0.72, 0.41, 0.26],
            base_source: BaseSource::Sampled,
            exposure: 0.5,
            balance: [0.1, 0.0, -0.2],
            black: [0.05, 0.04, 0.06],
            white: [1.9, 1.85, 1.95],
            auto_black_white: false,
            black_white_linked: false,
        };
        let json = serde_json::to_string(&n).expect("serializes");
        assert_eq!(
            serde_json::from_str::<Negative>(&json).expect("round trips"),
            n
        );
    }

    #[test]
    fn black_and_white_shares_its_points_and_color_shares_them_linked() {
        let mono = Negative::on(FilmType::BlackWhiteNegative);
        assert!(mono.shares_points());
        let color_linked = Negative::on(FilmType::ColorNegative);
        assert!(color_linked.shares_points());
        let color_unlinked = Negative {
            black_white_linked: false,
            ..color_linked
        };
        assert!(!color_unlinked.shares_points());
    }
}

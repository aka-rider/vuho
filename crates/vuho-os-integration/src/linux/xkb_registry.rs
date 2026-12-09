//! The xkb registry (`rules/evdev.xml`): which language each keyboard
//! layout types.
//!
//! Sway reports the active layout by its human-readable description
//! (`xkb_active_layout_name`, e.g. "English (US)", "German (Switzerland)").
//! The registry lists every layout and variant with that description and a
//! `<languageList>` of ISO 639-2/T codes; a variant without its own list
//! types its layout's languages. [`LayoutLanguages`] turns that file into a
//! description → Whisper-code map, keeping only languages
//! [`map_bcp47_to_whisper`] supports. A layout that types several supported
//! languages (Belgian: Dutch, French, German) names none of them: guessing
//! one would force the engine into the wrong language, so it maps to no
//! language and the engine auto-detects (ADR-009).

use std::collections::HashMap;

use roxmltree::Node;

use crate::language::map_bcp47_to_whisper;

/// ISO 639-2/T (the form the xkb registry uses) → ISO 639-1 for every
/// language in [`crate::mapped_languages`]. A test pins that each mapped
/// language is reachable from here, so the two lists cannot drift apart
/// silently.
const ISO_639_2_TO_1: [(&str, &str); 29] = [
    ("bul", "bg"),
    ("ces", "cs"),
    ("dan", "da"),
    ("deu", "de"),
    ("ell", "el"),
    ("eng", "en"),
    ("spa", "es"),
    ("est", "et"),
    ("fin", "fi"),
    ("fra", "fr"),
    ("hrv", "hr"),
    ("hun", "hu"),
    ("ita", "it"),
    ("jpn", "ja"),
    ("kor", "ko"),
    ("lit", "lt"),
    ("lav", "lv"),
    ("mlt", "mt"),
    ("nld", "nl"),
    ("pol", "pl"),
    ("por", "pt"),
    ("ron", "ro"),
    ("rus", "ru"),
    ("slk", "sk"),
    ("slv", "sl"),
    ("swe", "sv"),
    ("ukr", "uk"),
    ("vie", "vi"),
    ("zho", "zh"),
];

/// Why the registry could not be read as one.
#[derive(thiserror::Error, Debug)]
pub(crate) enum RegistryError {
    /// The text is not well-formed XML.
    #[error("malformed xkb registry: {0}")]
    Xml(#[from] roxmltree::Error),
    /// Well-formed XML, but without the `<layoutList>` every xkb registry has.
    #[error("not an xkb registry: no <layoutList> element")]
    NoLayoutList,
}

/// Layout description → the Whisper code of the one supported language it
/// types, or `None` when it types several. Descriptions whose languages are
/// all unsupported are absent.
#[derive(Debug)]
pub(crate) struct LayoutLanguages(HashMap<String, Option<&'static str>>);

impl LayoutLanguages {
    /// Parse the contents of an xkb registry file (`evdev.xml`).
    ///
    /// # Errors
    ///
    /// [`RegistryError::Xml`] for malformed XML (including an empty string),
    /// [`RegistryError::NoLayoutList`] for XML that is not a registry.
    pub(crate) fn parse(xml: &str) -> Result<Self, RegistryError> {
        // The installed registry starts with `<!DOCTYPE … "xkb.dtd">`, which
        // roxmltree refuses unless told to accept it.
        let options = roxmltree::ParsingOptions {
            allow_dtd: true,
            ..roxmltree::ParsingOptions::default()
        };
        let doc = roxmltree::Document::parse_with_options(xml, options)?;
        let layout_list = doc
            .root_element()
            .children()
            .find(|n| n.has_tag_name("layoutList"))
            .ok_or(RegistryError::NoLayoutList)?;
        let mut map = HashMap::new();
        for layout in layout_list.children().filter(|n| n.has_tag_name("layout")) {
            add_layout(&mut map, layout);
        }
        Ok(Self(map))
    }

    /// Add the layouts of `extras` (`evdev.extras.xml`) this registry does
    /// not describe; where both describe a layout, this one wins.
    pub(crate) fn merge(&mut self, extras: Self) {
        for (description, language) in extras.0 {
            self.0.entry(description).or_insert(language);
        }
    }

    /// The Whisper code for the layout Sway names `description`, or `None`
    /// when the registry has no such layout, or it types no supported
    /// language, or several.
    pub(crate) fn language_of(&self, description: &str) -> Option<&'static str> {
        self.0.get(description).copied().flatten()
    }
}

/// Add one `<layout>` and its `<variant>`s. A variant with no (or an empty)
/// `<languageList>` types its layout's languages.
fn add_layout(map: &mut HashMap<String, Option<&'static str>>, layout: Node<'_, '_>) {
    let Some((description, layout_langs)) = config_item(layout) else {
        return;
    };
    insert(map, description, &layout_langs);
    let variants = child(layout, "variantList")
        .into_iter()
        .flat_map(|list| list.children().filter(|n| n.has_tag_name("variant")));
    for variant in variants {
        if let Some((description, langs)) = config_item(variant) {
            let langs = if langs.is_empty() {
                &layout_langs
            } else {
                &langs
            };
            insert(map, description, langs);
        }
    }
}

/// Record `description` → the one supported language in `iso639`, or
/// `None` when it lists several; a description with none is left out.
fn insert(map: &mut HashMap<String, Option<&'static str>>, description: &str, iso639: &[&str]) {
    let mut codes: Vec<&'static str> = iso639.iter().filter_map(|id| whisper_code(id)).collect();
    codes.sort_unstable();
    codes.dedup();
    let language = match codes.as_slice() {
        [] => return,
        [code] => Some(*code),
        [_, _, ..] => None,
    };
    map.insert(description.to_owned(), language);
}

/// A `<layout>`/`<variant>`'s `configItem`: its description and its own
/// ISO 639 ids (empty when it lists none).
fn config_item<'a>(node: Node<'a, '_>) -> Option<(&'a str, Vec<&'a str>)> {
    let item = child(node, "configItem")?;
    let description = child(item, "description")?.text()?;
    let languages = child(item, "languageList")
        .into_iter()
        .flat_map(|list| list.children().filter(|n| n.has_tag_name("iso639Id")))
        .filter_map(|id| id.text())
        .collect();
    Some((description, languages))
}

fn child<'a, 'input>(node: Node<'a, 'input>, name: &str) -> Option<Node<'a, 'input>> {
    node.children().find(|n| n.has_tag_name(name))
}

/// ISO 639-2/T → the Whisper code, for supported languages only.
fn whisper_code(iso639_2: &str) -> Option<&'static str> {
    let (_, iso639_1) = ISO_639_2_TO_1
        .iter()
        .find(|(three, _)| *three == iso639_2.trim())?;
    map_bcp47_to_whisper(iso639_1)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A trimmed-down `evdev.xml` with the shapes the real file has: a model
    /// list that also has descriptions, a layout with variants that inherit
    /// or override its languages, a layout listing one supported and one
    /// unsupported language, layouts listing several supported languages, a
    /// layout whose language is unsupported, an empty `<languageList>`, and a
    /// layout with no `<languageList>` at all.
    const FIXTURE: &str = include_str!("testdata/evdev_fixture.xml");

    /// An `evdev.extras.xml` that redescribes main-file layouts differently
    /// and adds one of its own.
    const EXTRAS: &str = r"<xkbConfigRegistry><layoutList>
        <layout><configItem><description>English (US)</description>
            <languageList><iso639Id>rus</iso639Id></languageList></configItem></layout>
        <layout><configItem><description>Belgian</description>
            <languageList><iso639Id>nld</iso639Id></languageList></configItem></layout>
        <layout><configItem><description>Russian (phonetic, extra)</description>
            <languageList><iso639Id>rus</iso639Id></languageList></configItem></layout>
    </layoutList></xkbConfigRegistry>";

    fn fixture() -> LayoutLanguages {
        LayoutLanguages::parse(FIXTURE).expect("fixture is a valid registry")
    }

    #[test]
    fn a_layout_maps_to_its_listed_language() {
        assert_eq!(fixture().language_of("English (US)"), Some("en"));
        assert_eq!(fixture().language_of("Russian"), Some("ru"));
    }

    #[test]
    fn a_variant_without_its_own_languages_types_its_layouts_language() {
        assert_eq!(fixture().language_of("English (Dvorak)"), Some("en"));
    }

    #[test]
    fn a_variant_with_its_own_languages_overrides_its_layout() {
        assert_eq!(fixture().language_of("Cherokee"), None);
        assert_eq!(
            fixture().language_of("Russian (Ukraine, standard RSTU)"),
            Some("uk")
        );
    }

    #[test]
    fn unsupported_languages_do_not_make_a_layout_ambiguous() {
        assert_eq!(fixture().language_of("German (Switzerland)"), Some("de"));
    }

    #[test]
    fn a_layout_typing_several_supported_languages_maps_to_nothing() {
        assert_eq!(fixture().language_of("Belgian"), None);
        assert_eq!(fixture().language_of("Serbo-Croatian (US)"), None);
    }

    #[test]
    fn a_language_listed_twice_is_one_language() {
        assert_eq!(fixture().language_of("English (doubled)"), Some("en"));
    }

    #[test]
    fn merged_extras_add_layouts_but_never_override() {
        let mut languages = fixture();
        let extras = LayoutLanguages::parse(EXTRAS).expect("extras parse");
        languages.merge(extras);
        assert_eq!(languages.language_of("English (US)"), Some("en"));
        assert_eq!(languages.language_of("Belgian"), None);
        assert_eq!(
            languages.language_of("Russian (phonetic, extra)"),
            Some("ru")
        );
    }

    #[test]
    fn a_variant_with_an_empty_language_list_inherits_its_layouts() {
        assert_eq!(fixture().language_of("French (legacy)"), Some("fr"));
    }

    #[test]
    fn a_layout_with_no_or_an_empty_language_list_maps_to_nothing() {
        assert_eq!(fixture().language_of("Braille"), None);
        assert_eq!(fixture().language_of("Empty list"), None);
    }

    #[test]
    fn unknown_and_degenerate_descriptions_map_to_nothing() {
        let languages = fixture();
        for description in ["lizard", "", " English (US)", "english (us)", "pc105"] {
            assert_eq!(languages.language_of(description), None, "{description:?}");
        }
    }

    #[test]
    fn malformed_xml_is_an_error() {
        assert!(matches!(
            LayoutLanguages::parse("<xkbConfigRegistry><layoutList>"),
            Err(RegistryError::Xml(_))
        ));
        assert!(matches!(
            LayoutLanguages::parse(""),
            Err(RegistryError::Xml(_))
        ));
    }

    #[test]
    fn xml_that_is_not_a_registry_is_an_error() {
        assert!(matches!(
            LayoutLanguages::parse("<lizard/>"),
            Err(RegistryError::NoLayoutList)
        ));
    }

    #[test]
    fn every_mapped_language_is_reachable_from_iso_639_2() {
        for code in crate::mapped_languages() {
            assert!(
                ISO_639_2_TO_1.iter().any(|(_, two)| two == code),
                "{code} has no ISO 639-2 entry"
            );
        }
    }

    /// The installed registry (and its extras), when there is one: the
    /// descriptions Sway actually reports must resolve. Skips cleanly where
    /// xkeyboard-config is not installed at the FHS path (e.g. NixOS).
    #[test]
    fn the_installed_registry_maps_common_layouts() {
        use super::super::language::{load_registry, xkb_config_root};
        let root = xkb_config_root();
        if !root.join("rules/evdev.xml").exists() {
            eprintln!("skipping: no xkb registry under {}", root.display());
            return;
        }
        let languages = load_registry(&root).expect("installed registry parses");
        for (description, code) in [
            ("English (US)", Some("en")),
            ("Russian", Some("ru")),
            ("German (Switzerland)", Some("de")),
            ("Ukrainian", Some("uk")),
            ("Belgian", None),
        ] {
            assert_eq!(languages.language_of(description), code, "{description}");
        }
    }
}

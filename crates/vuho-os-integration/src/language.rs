//! Keyboard input language: the OS-neutral half.
//!
//! Each OS has its own watcher that observes the active keyboard layout
//! (macOS: TIS on the main thread; Linux: Sway IPC on a background thread)
//! and writes the mapped language into one shared cache through
//! [`store_cached_language`]. The dictation pipeline reads that cache with
//! [`cached_input_language`] from any thread. Unmapped languages are cached
//! as `None`, which means engine auto-detect (ADR-009).

use std::sync::RwLock;

/// Last keyboard language the OS watcher observed. `None` until the
/// watcher (`install_language_watcher`) runs, or when the language is unmapped —
/// both mean "let the engine auto-detect" downstream.
static CACHED_LANGUAGE: RwLock<Option<String>> = RwLock::new(None);

/// Every BCP-47 primary subtag this module maps, and — since every mapping
/// is the identity — every Whisper code it can produce. The single source
/// both [`map_bcp47_to_whisper`] and [`mapped_languages`] read, so the
/// supported set cannot drift from the mapper (CONSTITUTION rule 26).
const MAPPED_LANGUAGES: [&str; 29] = [
    "bg", "cs", "da", "de", "el", "en", "es", "et", "fi", "fr", "hr", "hu", "it", "ja", "ko", "lt",
    "lv", "mt", "nl", "pl", "pt", "ro", "ru", "sk", "sl", "sv", "uk", "vi", "zh",
];

/// Map a BCP-47 language tag to a Whisper language code.
///
/// Extracts the primary subtag (everything before the first `-`, e.g. `"en"`
/// from `"en-US"`) and looks *only that* up in [`MAPPED_LANGUAGES`] — the
/// primary subtag by construction never contains a `-`, so full tags like
/// `"en-US"` are never themselves listed. Returns `None` for unmapped
/// languages, which signals the caller to use engine auto-detect (ADR-009).
///
/// See [`mapped_languages`] for the supported set.
#[must_use]
pub fn map_bcp47_to_whisper(tag: &str) -> Option<&'static str> {
    let primary = tag.split('-').next()?;
    MAPPED_LANGUAGES.into_iter().find(|&code| code == primary)
}

/// Every Whisper language code [`map_bcp47_to_whisper`] can return.
///
/// Callers intersect this with a speech model's own supported set to tell
/// the user which languages that model can actually be reached in.
#[must_use]
pub fn mapped_languages() -> &'static [&'static str] {
    &MAPPED_LANGUAGES
}

/// Read the last keyboard language observed by the OS watcher.
///
/// Safe from any thread. Returns `None` until `install_language_watcher`
/// has run (or when the current language is unmapped) — callers treat that
/// as "engine auto-detect" (ADR-009).
#[must_use]
pub fn cached_input_language() -> Option<String> {
    CACHED_LANGUAGE
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

/// Replace the cached keyboard language. Called only by the OS watcher —
/// the single producer of this fact (CONSTITUTION rule 2). Logs changes
/// only: Sway sends one layout event per keyboard device for a single
/// switch, which would otherwise log the same language once per device.
pub(crate) fn store_cached_language(lang: Option<String>) {
    let mut cached = CACHED_LANGUAGE
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if *cached != lang {
        log::info!("language watcher: keyboard language = {lang:?}");
        *cached = lang;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_en_us() {
        assert_eq!(map_bcp47_to_whisper("en-US"), Some("en"));
    }

    #[test]
    fn map_en_gb() {
        assert_eq!(map_bcp47_to_whisper("en-GB"), Some("en"));
    }

    #[test]
    fn map_zh_hans() {
        assert_eq!(map_bcp47_to_whisper("zh-Hans"), Some("zh"));
    }

    #[test]
    fn map_de_at() {
        assert_eq!(map_bcp47_to_whisper("de-AT"), Some("de"));
    }

    #[test]
    fn map_vi_vn() {
        assert_eq!(map_bcp47_to_whisper("vi-VN"), Some("vi"));
    }

    #[test]
    fn map_ja_jp() {
        assert_eq!(map_bcp47_to_whisper("ja-JP"), Some("ja"));
    }

    #[test]
    fn map_ko_kr() {
        assert_eq!(map_bcp47_to_whisper("ko-KR"), Some("ko"));
    }

    #[test]
    fn map_es_es() {
        assert_eq!(map_bcp47_to_whisper("es-ES"), Some("es"));
    }

    #[test]
    fn map_pt_br() {
        assert_eq!(map_bcp47_to_whisper("pt-BR"), Some("pt"));
    }

    #[test]
    fn map_nl_nl() {
        assert_eq!(map_bcp47_to_whisper("nl-NL"), Some("nl"));
    }

    #[test]
    fn map_ru_ru() {
        assert_eq!(map_bcp47_to_whisper("ru-RU"), Some("ru"));
    }

    #[test]
    fn map_it_it() {
        assert_eq!(map_bcp47_to_whisper("it-IT"), Some("it"));
    }

    #[test]
    fn map_fr_fr() {
        assert_eq!(map_bcp47_to_whisper("fr-FR"), Some("fr"));
    }

    #[test]
    fn map_zh_hant() {
        assert_eq!(map_bcp47_to_whisper("zh-Hant"), Some("zh"));
    }

    #[test]
    fn map_bg_bg() {
        assert_eq!(map_bcp47_to_whisper("bg-BG"), Some("bg"));
    }

    #[test]
    fn map_hr_hr() {
        assert_eq!(map_bcp47_to_whisper("hr-HR"), Some("hr"));
    }

    #[test]
    fn map_cs_cz() {
        assert_eq!(map_bcp47_to_whisper("cs-CZ"), Some("cs"));
    }

    #[test]
    fn map_da_dk() {
        assert_eq!(map_bcp47_to_whisper("da-DK"), Some("da"));
    }

    #[test]
    fn map_et_ee() {
        assert_eq!(map_bcp47_to_whisper("et-EE"), Some("et"));
    }

    #[test]
    fn map_fi_fi() {
        assert_eq!(map_bcp47_to_whisper("fi-FI"), Some("fi"));
    }

    #[test]
    fn map_el_gr() {
        assert_eq!(map_bcp47_to_whisper("el-GR"), Some("el"));
    }

    #[test]
    fn map_hu_hu() {
        assert_eq!(map_bcp47_to_whisper("hu-HU"), Some("hu"));
    }

    #[test]
    fn map_lv_lv() {
        assert_eq!(map_bcp47_to_whisper("lv-LV"), Some("lv"));
    }

    #[test]
    fn map_lt_lt() {
        assert_eq!(map_bcp47_to_whisper("lt-LT"), Some("lt"));
    }

    #[test]
    fn map_mt_mt() {
        assert_eq!(map_bcp47_to_whisper("mt-MT"), Some("mt"));
    }

    #[test]
    fn map_pl_pl() {
        assert_eq!(map_bcp47_to_whisper("pl-PL"), Some("pl"));
    }

    #[test]
    fn map_ro_ro() {
        assert_eq!(map_bcp47_to_whisper("ro-RO"), Some("ro"));
    }

    #[test]
    fn map_sk_sk() {
        assert_eq!(map_bcp47_to_whisper("sk-SK"), Some("sk"));
    }

    #[test]
    fn map_sl_si() {
        assert_eq!(map_bcp47_to_whisper("sl-SI"), Some("sl"));
    }

    #[test]
    fn map_sv_se() {
        assert_eq!(map_bcp47_to_whisper("sv-SE"), Some("sv"));
    }

    #[test]
    fn map_uk_ua() {
        assert_eq!(map_bcp47_to_whisper("uk-UA"), Some("uk"));
    }

    #[test]
    fn map_plain_uk() {
        assert_eq!(map_bcp47_to_whisper("uk"), Some("uk"));
    }

    #[test]
    fn every_mapped_language_maps_to_itself() {
        for code in mapped_languages() {
            assert_eq!(map_bcp47_to_whisper(code), Some(*code));
            assert_eq!(map_bcp47_to_whisper(&format!("{code}-XX")), Some(*code));
        }
    }

    #[test]
    fn mapped_languages_are_unique_two_letter_codes() {
        let mut seen = mapped_languages().to_vec();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), mapped_languages().len());
        assert!(mapped_languages().iter().all(|code| code.len() == 2));
    }

    #[test]
    fn map_xx_unmapped() {
        assert_eq!(map_bcp47_to_whisper("xx"), None);
    }

    #[test]
    fn map_empty() {
        assert_eq!(map_bcp47_to_whisper(""), None);
    }

    #[test]
    fn map_plain_en() {
        assert_eq!(map_bcp47_to_whisper("en"), Some("en"));
    }

    #[test]
    fn map_plain_de() {
        assert_eq!(map_bcp47_to_whisper("de"), Some("de"));
    }

    #[test]
    fn map_plain_zh() {
        assert_eq!(map_bcp47_to_whisper("zh"), Some("zh"));
    }
}

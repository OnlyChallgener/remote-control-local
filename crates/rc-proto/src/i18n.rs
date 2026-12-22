//! Language for locally generated UI messages. Never translate protocol values or peer data.
use std::sync::atomic::{AtomicBool, Ordering};

static ENGLISH: AtomicBool = AtomicBool::new(false);

pub fn set_english(english: bool) {
    ENGLISH.store(english, Ordering::Relaxed);
}

pub fn lang_is_english(lang: &str) -> bool {
    let tag = lang.trim();
    let primary = tag.split_once(['-', '_']).map_or(tag, |(primary, _)| primary);
    primary.eq_ignore_ascii_case("en")
}

/// Apply the UI's resolved locale. Only English tags opt in to English.
///
/// ```
/// use rc_proto::i18n::{set_lang, tr};
/// set_lang("en-US");
/// assert_eq!(tr("中文", "English"), "English");
/// set_lang("zh-Hans");
/// assert_eq!(tr("中文", "English"), "中文");
/// ```
pub fn set_lang(lang: &str) {
    set_english(lang_is_english(lang));
}

pub fn is_english() -> bool {
    ENGLISH.load(Ordering::Relaxed)
}

pub fn tr_for(en: bool, zh: &'static str, english: &'static str) -> &'static str {
    if en { english } else { zh }
}

pub fn tr(zh: &'static str, english: &'static str) -> &'static str {
    tr_for(is_english(), zh, english)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_lang_parses_the_primary_language_only() {
        for lang in ["en", "EN", "en-GB", " En_US ", "en-Latn-US"] {
            assert!(lang_is_english(lang), "{lang}");
        }
        for lang in ["", "zh", "zh-Hans", "fr", "english", "enough", "zh-en"] {
            assert!(!lang_is_english(lang), "{lang}");
        }
        assert_eq!(tr_for(true, "中文", "English"), "English");
        assert_eq!(tr_for(false, "中文", "English"), "中文");
    }
}

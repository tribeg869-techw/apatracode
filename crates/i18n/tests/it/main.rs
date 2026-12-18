use apatracode_i18n::{ENTRIES, Language, language, set_language, t, translate};

#[test]
fn every_english_key_has_non_empty_indonesian() {
    let mut seen = std::collections::HashSet::new();
    for (english, indonesian) in ENTRIES {
        assert!(!english.is_empty(), "empty English key");
        assert!(!indonesian.is_empty(), "empty Indonesian for `{english}`");
        assert!(seen.insert(*english), "duplicate key `{english}`");
    }
}

#[test]
fn unknown_key_returns_key_itself() {
    assert_eq!(translate(Language::Id, "Not a real key"), "Not a real key");
    assert_eq!(translate(Language::En, "Not a real key"), "Not a real key");
}

#[test]
fn switching_language_changes_lookup() {
    set_language(Language::En);
    assert_eq!(language(), Language::En);
    assert_eq!(t("Settings"), "Settings");
    set_language(Language::Id);
    assert_eq!(language(), Language::Id);
    assert_eq!(t("Settings"), "Pengaturan");
    set_language(Language::En);
}

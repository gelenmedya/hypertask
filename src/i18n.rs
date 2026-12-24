//! Interface language, in rustyfiles' format so its maintainer's translation tools work on it: `t!("key")` returns
//! the text for the active language; English comes from `i18n_en::EN`, other languages from `locales/<code>.json`
//! (`{"<id>": "text"}`, embedded at build time, see build.rs), where the id of a key is its FNV-1a 32 hash in hex and
//! `locales/_source.json` lists every key with its id. A missing text falls back to English, then to the key.
//!
//! The language is set once at start from `--lang`, which rustyfiles passes when it starts the add-on (its own
//! language setting: "system", "tr", "en" or a locale code such as "ru-RU"). Without it, Windows' UI language is used.

use std::collections::HashMap;
use std::sync::OnceLock;

use crate::i18n_en::EN;

include!(concat!(env!("OUT_DIR"), "/locales.rs"));

struct Active {
    /// The locale file's texts by id; `None` for English (and for Turkish until there are Turkish keys).
    table: Option<HashMap<u32, &'static str>>,
    /// The language writes 1,5 rather than 1.5.
    decimal_comma: bool,
}

static ACTIVE: OnceLock<Active> = OnceLock::new();

/// Sets the language for the rest of the run. `arg` is `--lang`'s value; `None` or "system" follows Windows.
pub fn init(arg: Option<&str>) {
    let tag = match arg.map(str::trim) {
        Some(a) if !a.is_empty() && !a.eq_ignore_ascii_case("system") => a.to_string(),
        _ => system_tag().unwrap_or_else(|| "en".into()),
    };
    let code = match_tag(&tag);
    let table = code.and_then(|c| LOCALES.iter().find(|l| l.0 == c)).and_then(|l| parse(l.1));
    // English and Turkish (whose texts are English for now) keep the decimal point their texts are written with.
    let decimal_comma = table.is_some() && uses_decimal_comma(&tag);
    let _ = ACTIVE_TAG.set(tag);
    let _ = ACTIVE.set(Active { table, decimal_comma });
}

/// The locale file for a language tag: the exact tag ("pt-BR"), then the language alone ("ru" for "ru-RU"). `None` is
/// English. Chinese has two scripts: a tag like
/// "zh-TW" (Windows' for Traditional Chinese) picks "zh-Hant", the rest ("zh-CN", "zh-Hans") "zh-Hans", as
/// rustyfiles' own `match_tag` does, since it starts this add-on with its locale code ("zh-Hans"/"zh-Hant").
fn match_tag(tag: &str) -> Option<&'static str> {
    let lower = tag.to_ascii_lowercase();
    let lang = lower.split(['-', '_']).next().unwrap_or("");
    if lang == "en" {
        return None;
    }
    let pick = |code: &str| LOCALES.iter().find(|l| l.0.eq_ignore_ascii_case(code)).map(|l| l.0);
    // exact tag first ("pt-BR", "zh-Hans")
    if let Some(code) = pick(tag) {
        return Some(code);
    }
    // Chinese: the script decides, not the region (as in rustyfiles' `match_tag`); "_" separators count too.
    if lang == "zh" {
        let hant = ["-tw", "-hk", "-mo", "-hant"].iter().any(|s| lower.contains(s))
            || ["_tw", "_hk", "_mo", "_hant"].iter().any(|s| lower.contains(s));
        if let Some(code) = pick(if hant { "zh-Hant" } else { "zh-Hans" }) {
            return Some(code);
        }
    }
    LOCALES
        .iter()
        .find(|l| l.0.split('-').next().is_some_and(|p| p.eq_ignore_ascii_case(lang)))
        .map(|l| l.0)
}

fn parse(json: &'static str) -> Option<HashMap<u32, &'static str>> {
    let map: HashMap<&'static str, &'static str> = match serde_json::from_str(json) {
        Ok(m) => m,
        Err(e) => {
            log::warn!("a locale file does not parse: {e}");
            return None;
        }
    };
    Some(
        map.into_iter()
            .filter_map(|(id, text)| Some((u32::from_str_radix(id, 16).ok()?, text)))
            .collect(),
    )
}

/// The language Windows shows its own interface in, as rustyfiles reads it.
fn system_tag() -> Option<String> {
    use windows::Win32::Globalization::{GetUserDefaultUILanguage, LCIDToLocaleName};
    let mut buf = [0u16; 85];
    let n = unsafe { LCIDToLocaleName(GetUserDefaultUILanguage() as u32, Some(&mut buf), 0) };
    (n > 1).then(|| String::from_utf16_lossy(&buf[..n as usize - 1]))
}

/// The language of this run, for handing on to a helper process: the `--lang` value it was started with,
/// or the Windows tag it fell back to. Stored at `init` so the elevated helper speaks the user's language.
static ACTIVE_TAG: OnceLock<String> = OnceLock::new();

/// The tag `init` settled on (see `ACTIVE_TAG`).
pub fn active_tag() -> String {
    ACTIVE_TAG.get().cloned().unwrap_or_else(|| "en".to_string())
}

/// Languages that write a decimal point; the rest of those HyperTask can be shown in use a comma.
fn uses_decimal_comma(tag: &str) -> bool {
    const POINT: &[&str] = &["en", "ja", "ko", "zh", "he", "hi", "th", "ms", "fil", "km", "ga"];
    let lang = tag.split(['-', '_']).next().unwrap_or("").to_ascii_lowercase();
    !POINT.contains(&lang.as_str())
}

pub fn decimal_comma() -> bool {
    ACTIVE.get().is_some_and(|a| a.decimal_comma)
}

/// The id of a key: FNV-1a 32 over its UTF-8 bytes, as rustyfiles' `i18n::key_id` and its scripts.
pub fn key_id(key: &str) -> u32 {
    key.bytes().fold(0x811C_9DC5u32, |h, b| (h ^ b as u32).wrapping_mul(0x0100_0193))
}

fn english(key: &'static str) -> &'static str {
    static MAP: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    MAP.get_or_init(|| EN.iter().copied().collect()).get(key).copied().unwrap_or(key)
}

/// The text of `key` in the active language. Missing texts fall back to English, then to the key.
pub fn tr(key: &'static str) -> &'static str {
    match ACTIVE.get().and_then(|a| a.table.as_ref()) {
        Some(table) => table.get(&key_id(key)).copied().unwrap_or_else(|| english(key)),
        None => english(key),
    }
}

/// Puts values into a text's `{name}` placeholders.
pub fn fill(text: &str, args: &[(&str, &str)]) -> String {
    args.iter()
        .fold(text.to_string(), |s, (name, value)| s.replace(&format!("{{{name}}}"), value))
}

macro_rules! t {
    ($s:literal) => {
        $crate::i18n::tr($s)
    };
}
pub(crate) use t;

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[derive(serde::Deserialize)]
    struct SourceEntry {
        id: String,
        key: String,
        en: String,
    }

    fn source() -> Vec<SourceEntry> {
        serde_json::from_str(include_str!("../locales/_source.json")).unwrap()
    }

    fn placeholders(s: &str) -> Vec<&str> {
        let mut v: Vec<&str> = s.split('{').skip(1).filter_map(|p| p.split('}').next()).collect();
        v.sort_unstable();
        v
    }

    #[test]
    fn every_text_in_the_code_has_an_english_entry() {
        let keys: HashSet<&str> = EN.iter().map(|e| e.0).collect();
        let text = include_str!("text.rs");
        // `t!("`, not the end of `format!("`
        let used: Vec<&str> = text
            .match_indices("t!(\"")
            .filter(|(i, _)| !text.as_bytes()[i - 1].is_ascii_alphabetic())
            .filter_map(|(i, m)| text[i + m.len()..].split("\")").next())
            .collect();
        assert!(used.len() > 40, "found only {} texts", used.len());
        for k in &used {
            assert!(keys.contains(k), "{k:?} is not in i18n_en.rs");
        }
        for k in &keys {
            assert!(used.contains(k), "{k:?} is in i18n_en.rs but no longer used");
        }
    }

    #[test]
    fn the_source_list_matches_the_english_table() {
        let src = source();
        assert_eq!(src.len(), EN.len(), "locales/_source.json is behind i18n_en.rs");
        for (e, (key, en)) in src.iter().zip(EN) {
            assert_eq!(e.key, *key);
            assert_eq!(e.en, *en);
            assert_eq!(e.id, format!("{:08x}", key_id(key)));
        }
    }

    #[test]
    fn locale_files_have_known_ids_and_the_same_placeholders() {
        let src: HashMap<u32, String> = source()
            .into_iter()
            .map(|e| (u32::from_str_radix(&e.id, 16).unwrap(), e.en))
            .collect();
        assert!(!LOCALES.is_empty());
        for (code, json) in LOCALES {
            let table = parse(json).unwrap_or_else(|| panic!("{code} does not parse"));
            for (id, text) in table {
                let en = src.get(&id).unwrap_or_else(|| panic!("{code}: unknown id {id:08x}"));
                assert_eq!(placeholders(text), placeholders(en), "{code}: {text:?}");
            }
        }
    }

    #[test]
    fn tags_pick_the_locale_file() {
        assert_eq!(match_tag("ru-RU"), Some("ru-RU"));
        assert_eq!(match_tag("ru"), Some("ru-RU"));
        assert_eq!(match_tag("vi-VN"), Some("vi-VN"));
        assert_eq!(match_tag("vi"), Some("vi-VN"));
        assert_eq!(match_tag("ko-KR"), Some("ko-KR"));
        assert_eq!(match_tag("ko"), Some("ko-KR"));
        assert_eq!(match_tag("en-US"), None);
        assert_eq!(match_tag("tr"), Some("tr-TR"));
        assert_eq!(match_tag("xx-YY"), None);
        assert!(uses_decimal_comma("ru-RU") && !uses_decimal_comma("en-GB"));
        assert!(uses_decimal_comma("vi-VN"));
        assert!(!uses_decimal_comma("ko-KR"));
    }

    #[test]
    fn chinese_tags_pick_the_script() {
        // rustyfiles starts the add-on with its own codes ("zh-Hans"/"zh-Hant"); Windows' tags are regions.
        assert_eq!(match_tag("zh-Hans"), Some("zh-Hans"));
        assert_eq!(match_tag("zh-Hant"), Some("zh-Hant"));
        assert_eq!(match_tag("zh-CN"), Some("zh-Hans"));
        assert_eq!(match_tag("zh-SG"), Some("zh-Hans"));
        assert_eq!(match_tag("zh"), Some("zh-Hans"));
        assert_eq!(match_tag("zh-TW"), Some("zh-Hant"));
        assert_eq!(match_tag("zh-HK"), Some("zh-Hant"));
        assert_eq!(match_tag("zh-MO"), Some("zh-Hant"));
        assert_eq!(match_tag("zh_tw"), Some("zh-Hant"));
        assert!(!uses_decimal_comma("zh-CN") && !uses_decimal_comma("zh-TW"));
    }

    #[test]
    fn placeholders_are_filled() {
        assert_eq!(fill("End “{name}” (PID {pid})?", &[("name", "a.exe"), ("pid", "7")]), "End “a.exe” (PID 7)?");
    }

    #[test]
    fn the_key_id_is_rustyfiles_fnv() {
        // the first entry of rustyfiles' locales/_source.json
        assert_eq!(format!("{:08x}", key_id("Aranacak metin")), "29b4f21c");
    }
}

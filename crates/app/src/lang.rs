//! The texts people see, from `lang/*.json`: a flat list of key → text, shared with the page
//! (`ui/index.html`, which explains plural forms and markup). `{name}` in a text is replaced
//! by a value.

use std::collections::HashMap;
use std::fmt::Display;
use std::path::PathBuf;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicUsize, Ordering};

/// A language of the program. How to add one: `lang/README.md`.
struct Lang {
    /// Two letters, as in the name of the file.
    code: &'static str,
    /// What the people who speak it call it.
    name: &'static str,
    /// For dates and numbers.
    locale: &'static str,
    file: &'static str,
}

/// The first one is what the program always spoke; [`FALLBACK`] fills gaps in the others.
static LANGS: &[Lang] = &[
    Lang {
        code: "pl",
        name: "Polski",
        locale: "pl-PL",
        file: include_str!("../../../lang/pl.json"),
    },
    Lang {
        code: "en",
        name: "English",
        locale: "en-GB",
        file: include_str!("../../../lang/en.json"),
    },
];
const FALLBACK: usize = 1;

/// The chosen language (a place in [`LANGS`]).
static CURRENT: AtomicUsize = AtomicUsize::new(0);

static TEXTS: LazyLock<Vec<HashMap<String, String>>> = LazyLock::new(|| {
    LANGS
        .iter()
        .map(|l| serde_json::from_str(l.file).expect("lang/*.json: a flat list of texts"))
        .collect()
});

fn index(code: &str) -> Option<usize> {
    LANGS.iter().position(|l| l.code == code)
}

/// The chosen language, in the person's settings folder.
fn file() -> PathBuf {
    cutnduck_engine::paths::config_dir().join("language.json")
}

/// Takes the language chosen before. At the first start it is the system's language if the
/// program speaks it, else English; someone who has used the program before there was a
/// choice (`used_before`) keeps Polish. Called once, before the window is made.
pub(crate) fn init(used_before: bool) {
    let saved = std::fs::read(file())
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| index(v["language"].as_str()?));
    let lang = saved.unwrap_or_else(|| first_choice(used_before, system().as_deref()));
    CURRENT.store(lang, Ordering::Relaxed);
    if saved.is_none() {
        // from now on the program counts as used before
        if let Err(err) = save(lang) {
            crate::crash::log("WARN", &format!("could not remember the language: {err}"));
        }
    }
}

fn first_choice(used_before: bool, system: Option<&str>) -> usize {
    if used_before {
        return 0;
    }
    system.and_then(index).unwrap_or(FALLBACK)
}

fn save(lang: usize) -> std::io::Result<()> {
    let file = file();
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let text = serde_json::json!({ "language": LANGS[lang].code }).to_string();
    std::fs::write(file, text)
}

/// Changes the language, now and for the next starts. The page then loads itself again.
pub(crate) fn choose(code: &str) -> Result<(), String> {
    let lang = index(code).ok_or_else(|| format!("no language '{code}'"))?;
    save(lang).map_err(|err| crate::api::e(err.into()))?;
    CURRENT.store(lang, Ordering::Relaxed);
    Ok(())
}

/// The language of the system's own windows, as two letters.
#[cfg(windows)]
fn system() -> Option<String> {
    // SAFETY: takes nothing and only returns a number
    let id = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() };
    windows_language(id).map(String::from)
}

#[cfg(not(windows))]
fn system() -> Option<String> {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
        .map(|v| v.chars().take_while(char::is_ascii_alphabetic).collect())
}

/// Windows numbers its languages; the lower 10 bits are the language without the country.
/// (Others are at "Language Identifier Constants and Strings" in Microsoft's documentation.)
#[cfg(any(windows, test))]
fn windows_language(id: u16) -> Option<&'static str> {
    match id & 0x3ff {
        0x15 => Some("pl"),
        0x09 => Some("en"),
        _ => None,
    }
}

/// The text for `key`: in the chosen language, else in English, else the key itself.
pub(crate) fn txt(key: &str) -> String {
    [CURRENT.load(Ordering::Relaxed), FALLBACK]
        .iter()
        .find_map(|&l| TEXTS[l].get(key))
        .map_or(key, String::as_str)
        .to_string()
}

/// The text for `key` with `{name}` replaced by each value.
pub(crate) fn txt_with(key: &str, values: &[(&str, &dyn Display)]) -> String {
    fill(&txt(key), values)
}

/// One pass, so braces inside a value (a file name) are left alone.
fn fill(text: &str, values: &[(&str, &dyn Display)]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find('{') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let found = rest
            .find('}')
            .and_then(|j| Some((j, values.iter().find(|v| v.0 == &rest[1..j])?.1)));
        match found {
            Some((j, v)) => {
                out.push_str(&v.to_string());
                rest = &rest[j + 1..];
            }
            None => {
                out.push('{');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// The script that hands the texts to the page, run before the page's own: every language,
/// so that a change needs only the page to load again, and the one chosen at the start.
pub(crate) fn page_script() -> String {
    let all: Vec<String> = LANGS
        .iter()
        .map(|l| {
            // "</" would end the script where it stands inside the page (the dev bridge)
            let texts = l.file.replace("</", "<\\/");
            format!(
                "{{ code: '{}', name: '{}', locale: '{}', texts: {texts} }}",
                l.code, l.name, l.locale
            )
        })
        .collect();
    format!(
        "window.LANGS = [{}]; window.LANG_START = '{}'; window.LANG_FALLBACK = '{}';",
        all.join(", "),
        LANGS[CURRENT.load(Ordering::Relaxed)].code,
        LANGS[FALLBACK].code
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_go_in_once_and_as_they_are() {
        assert_eq!(
            fill("{a} i {b}, {a}", &[("a", &"{b}"), ("b", &2)]),
            "{b} i 2, {b}"
        );
        assert_eq!(fill("{x} {", &[("a", &1)]), "{x} {");
        assert_eq!(txt("no.such.key"), "no.such.key");
        assert_eq!(
            txt_with("err.maxTracks", &[("max", &10)]),
            "najwyżej 10 ścieżek"
        );
    }

    #[test]
    fn the_first_start_follows_the_system_but_nobody_loses_polish() {
        let (pl, en) = (index("pl").unwrap(), index("en").unwrap());
        assert_eq!(first_choice(false, Some("pl")), pl);
        assert_eq!(first_choice(false, Some("en")), en);
        assert_eq!(first_choice(false, Some("de")), en, "no German: English");
        assert_eq!(first_choice(false, None), en);
        assert_eq!(first_choice(true, Some("en")), pl, "used before");
        assert_eq!(windows_language(0x0415), Some("pl")); // Poland
        assert_eq!(windows_language(0x0809), Some("en")); // United Kingdom
        assert_eq!(windows_language(0x0407), None);
    }
}

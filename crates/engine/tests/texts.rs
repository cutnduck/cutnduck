//! The texts of the program (`lang/*.json`) against the places that use them: the page and
//! the app's Rust code. It has little to do with the engine, but the engine's tests are the
//! ones that run on GitHub, and this needs no window system.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The languages, with the plural forms each needs (the names of `Intl.PluralRules`). The
/// program is written in Polish texts, so that one is complete; so is English, which stands
/// in for what the others do not have yet.
const PLURALS: &[(&str, &[&str])] = &[("pl", &["one", "few", "many"]), ("en", &["one", "other"])];
const COMPLETE: &[&str] = &["pl", "en"];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn texts(code: &str) -> BTreeMap<String, String> {
    let file = std::fs::read_to_string(root().join(format!("lang/{code}.json"))).unwrap();
    serde_json::from_str(&file).unwrap()
}

/// The key without a plural ending, and the ending.
fn plural(key: &str) -> Option<(&str, &str)> {
    let (base, form) = key.rsplit_once('_')?;
    ["zero", "one", "two", "few", "many", "other"]
        .contains(&form)
        .then_some((base, form))
}

/// The key without its plural ending, if it has one.
fn base(key: &str) -> &str {
    plural(key).map_or(key, |p| p.0)
}

/// The `{names}` in a text.
fn names(text: &str) -> BTreeSet<&str> {
    between(text, "{", '}').into_iter().collect()
}

/// Everything between `open` and `close` that follows it.
fn between<'a>(s: &'a str, open: &str, close: char) -> Vec<&'a str> {
    s.split(open)
        .skip(1)
        .filter_map(|r| r.split_once(close).map(|x| x.0))
        .collect()
}

/// The keys the page and the program ask for.
fn used() -> BTreeSet<String> {
    let page = std::fs::read_to_string(root().join("ui/index.html")).unwrap();
    let mut keys: Vec<&str> = Vec::new();
    for call in ["txt('", "te('", "rich('"] {
        keys.extend(between(&page, call, '\''));
    }
    for list in between(&page, "data-html=\"", '"') {
        keys.extend(list.split(' '));
    }
    keys.extend(
        between(&page, "{{", '}')
            .into_iter()
            .filter(|k| !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '.')),
    );
    let mut out: BTreeSet<String> = keys.into_iter().map(String::from).collect();
    for f in std::fs::read_dir(root().join("crates/app/src")).unwrap() {
        let code = std::fs::read_to_string(f.unwrap().path()).unwrap();
        // git on Windows may check the files out with \r\n
        let code = code.replace('\r', "");
        let code = code.split("#[cfg(test)]\nmod").next().unwrap();
        // the call may be split over lines
        let code: String = code.split_whitespace().collect();
        for call in ["txt(\"", "txt_with(\""] {
            out.extend(between(&code, call, '"').into_iter().map(String::from));
        }
    }
    out
}

#[test]
fn every_text_asked_for_exists_and_none_is_left_over() {
    let have: BTreeSet<String> = texts("pl").keys().map(|k| base(k).to_string()).collect();
    let used = used();
    assert!(used.len() > 400, "the search works: {}", used.len());
    let missing: Vec<_> = used.difference(&have).collect();
    assert!(missing.is_empty(), "no text for {missing:?}");
    let unused: Vec<_> = have.difference(&used).collect();
    assert!(unused.is_empty(), "never used: {unused:?}");
}

#[test]
fn counted_texts_have_every_plural_form() {
    for (code, forms) in PLURALS {
        let mut found: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for k in texts(code).keys() {
            if let Some((base, form)) = plural(k) {
                found.entry(base.into()).or_default().insert(form.into());
            }
        }
        let want: BTreeSet<String> = forms.iter().map(|f| f.to_string()).collect();
        for (key, have) in found {
            assert_eq!(have, want, "{code}: {key}");
        }
    }
}

#[test]
fn texts_hold_only_the_markup_the_page_expects() {
    // some texts go into the page as markup: anything but these tags could run code there
    let ok = [
        "<b>",
        "</b>",
        "<kbd>",
        "</kbd>",
        "<b class=\"voice\">",
        "<b class=\"music\">",
    ];
    for (code, _) in PLURALS {
        for (key, text) in texts(code) {
            assert!(!text.trim().is_empty(), "{code}: {key} is empty");
            let mut rest = text.clone();
            for t in ok {
                rest = rest.replace(t, "");
            }
            assert!(!rest.contains(['<', '>']), "{code}: {key}: {text}");
            assert_eq!(
                text.matches("<b").count(),
                text.matches("</b>").count(),
                "{code}: {key}"
            );
        }
    }
}

#[test]
fn every_language_file_is_in_the_program_and_in_this_check() {
    let files: BTreeSet<String> = std::fs::read_dir(root().join("lang"))
        .unwrap()
        .map(|f| f.unwrap().file_name().into_string().unwrap())
        .filter_map(|f| f.strip_suffix(".json").map(String::from))
        .collect();
    let checked: BTreeSet<String> = PLURALS.iter().map(|p| p.0.to_string()).collect();
    assert_eq!(files, checked);
    let code = std::fs::read_to_string(root().join("crates/app/src/lang.rs")).unwrap();
    let offered: BTreeSet<String> = between(&code, "/lang/", '.')
        .into_iter()
        .filter(|c| c.len() == 2)
        .map(String::from)
        .collect();
    assert_eq!(files, offered, "LANGS in crates/app/src/lang.rs");
}

#[test]
fn translations_match_the_polish_texts() {
    let polish = texts("pl");
    // what each text gives the translator to use (all plural forms together), and its markup
    let mut given: BTreeMap<&str, (BTreeSet<&str>, bool)> = BTreeMap::new();
    for (k, v) in &polish {
        let g = given.entry(base(k)).or_default();
        g.0.extend(names(v));
        g.1 |= v.contains('<');
    }
    let counted: BTreeSet<&str> = polish.keys().filter_map(|k| Some(plural(k)?.0)).collect();
    for (code, _) in PLURALS.iter().filter(|p| p.0 != "pl") {
        let there = texts(code);
        let mut used: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for (k, v) in &there {
            let b = base(k);
            let (values, markup) = given
                .get(b)
                .unwrap_or_else(|| panic!("{code}: {k} is not in pl.json"));
            assert_eq!(
                plural(k).is_some(),
                counted.contains(b),
                "{code}: {k}: plural forms"
            );
            assert!(
                *markup || !v.contains('<'),
                "{code}: {k}: no markup here: {v}"
            );
            used.entry(b).or_default().extend(names(v));
            assert!(
                names(v).is_subset(values),
                "{code}: {k}: only {values:?}: {v}"
            );
        }
        for (b, have) in &used {
            assert_eq!(have, &given[b].0, "{code}: {b}: a value is left out");
        }
        let missing: Vec<_> = given.keys().filter(|b| !used.contains_key(*b)).collect();
        if !missing.is_empty() {
            println!(
                "{code}: {} texts not translated yet: {missing:?}",
                missing.len()
            );
        }
        assert!(
            missing.is_empty() || !COMPLETE.contains(code),
            "{code}: {missing:?}"
        );
    }
}

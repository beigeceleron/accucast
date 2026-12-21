//! The wording of the windows and menus: read from `locales/en-US.toml`, the one file to
//! edit to change what a label says (and, copied under another language's name, to
//! translate it). The `rust-i18n` crate builds the file into the program.
//!
//! [`tr!`] stands where a label's text would: `tr!("console.pause")` is `pause` under
//! `[console]` in the file. Each place that asks looks its text up once and keeps it (the
//! menu is drawn anew every frame: after the first, a label costs what a literal did).
//! So the language is chosen before the first window shows, and holds until the program
//! ends.
//!
//! With values, `tr!("console.save_vmu_port", port = "A")` fills the text's `%{port}`: a
//! new `String` each time, as `format!` made before.

use std::borrow::Cow;
use std::fmt::{Display, Write};

/// The wording file, as built in. (Naming it here also has the compiler build again when
/// it changes: `rust-i18n` reads it without saying so.)
#[cfg_attr(not(test), allow(dead_code))]
pub const ENGLISH: &str = include_str!("../locales/en-US.toml");

/// The text under `key`, or the key itself where the file has none (the tests see that
/// none is so).
macro_rules! tr {
    ($key:literal) => {{
        static TEXT: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
        *TEXT.get_or_init(|| $crate::text::kept(rust_i18n::t!($key)))
    }};
    ($key:literal, $($name:ident = $value:expr),+ $(,)?) => {
        $crate::text::fill(tr!($key), &[$((stringify!($name), &$value as &dyn std::fmt::Display)),+])
    };
}

/// A window's, header's or tab's title: its text, with its key as what Dear ImGui knows it
/// by (`Output###tools.output`), so the widget is the same one whatever the text says.
macro_rules! tr_id {
    ($key:literal) => {{
        static TEXT: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
        *TEXT.get_or_init(|| format!("{}###{}", tr!($key), $key).leak())
    }};
}

/// A text looked up, for the rest of the run.
pub fn kept(text: Cow<'static, str>) -> &'static str {
    match text {
        Cow::Borrowed(s) => s,
        Cow::Owned(s) => s.leak(),
    }
}

/// `text` with each `%{name}` replaced by the value of that name (left as it is where
/// there is none: it shows, to be put right).
pub fn fill(text: &str, values: &[(&str, &dyn Display)]) -> String {
    let mut out = String::with_capacity(text.len() + 16 * values.len());
    let mut rest = text;
    while let Some(at) = rest.find("%{") {
        let Some(end) = rest[at..].find('}') else { break };
        let name = &rest[at + 2..at + end];
        out.push_str(&rest[..at]);
        match values.iter().find(|(n, _)| *n == name) {
            Some((_, v)) => write!(out, "{v}").expect("writing to a String does not fail"),
            None => out.push_str(&rest[at..=at + end]),
        }
        rest = &rest[at + end + 1..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};

    #[test]
    fn values_fill_their_places() {
        assert_eq!(fill("Save (%{port}1) at %{pct}%", &[("pct", &format_args!("{:.0}", 49.6)), ("port", &'B')]), "Save (B1) at 50%");
        assert_eq!(fill("%{a}%{a} %{none} %{open", &[("a", &1)]), "11 %{none} %{open");
        // What the file says, whatever that is.
        let file = file();
        assert_eq!(tr!("console.pause"), file["console.pause"]);
        assert_eq!(tr!("console.save_vmu_port", port = "C"), file["console.save_vmu_port"].replace("%{port}", "C"));
        assert_eq!(tr_id!("mapping.title"), format!("{}###mapping.title", file["mapping.title"]));
    }

    /// The file's texts by their keys (`console.pause`).
    fn file() -> BTreeMap<String, String> {
        fn walk(prefix: &str, t: &toml::Table, out: &mut BTreeMap<String, String>) {
            for (k, v) in t {
                let key = if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") };
                match v {
                    toml::Value::Table(t) => walk(&key, t, out),
                    toml::Value::String(s) => drop(out.insert(key, s.clone())),
                    _ => {}
                }
            }
        }
        let mut out = BTreeMap::new();
        walk("", &ENGLISH.parse().expect("the wording file is TOML"), &mut out);
        out
    }

    /// The names between a text's `%{` and `}`.
    fn places(text: &str) -> BTreeSet<String> {
        text.split("%{").skip(1).filter_map(|s| s.split_once('}')).map(|(n, _)| n.to_string()).collect()
    }

    /// Every `tr!` in the program's source: its key and the names of its values.
    fn asked() -> Vec<(String, BTreeSet<String>, String)> {
        fn sources(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for e in std::fs::read_dir(dir).expect("the source directory").flatten() {
                let p = e.path();
                if p.is_dir() {
                    sources(&p, out);
                } else if p.extension().is_some_and(|x| x == "rs") && !p.ends_with("text.rs") {
                    out.push(p);
                }
            }
        }
        let mut files = Vec::new();
        sources(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut files);
        let mut out = Vec::new();
        for f in files {
            let source = std::fs::read_to_string(&f).expect("a source file");
            // (`tr_id!` is a `tr!` with no values.)
            let source = source.replace("tr_id!(\"", "tr!(\"");
            for (n, (at, start)) in source.match_indices("tr!(\"").enumerate() {
                let (key, after) = source[at + start.len()..].split_once('"').expect("a key's closing quote");
                // Its values, `name = value`, between the commas of the call itself (not of
                // a call or a string among the values), up to its closing bracket.
                let (mut depth, mut quoted, mut escaped) = (1, false, false);
                let (mut names, mut value) = (BTreeSet::new(), String::new());
                for c in after.chars() {
                    match c {
                        _ if escaped => escaped = false,
                        '\\' if quoted => escaped = true,
                        '"' => quoted = !quoted,
                        '(' | '[' | '{' if !quoted => depth += 1,
                        ')' | ']' | '}' if !quoted => depth -= 1,
                        _ => {}
                    }
                    if depth == 0 || (depth == 1 && !quoted && c == ',') {
                        if let Some((name, _)) = value.split_once(" = ") {
                            names.insert(name.trim().to_string());
                        }
                        value.clear();
                    } else {
                        value.push(c);
                    }
                    if depth == 0 {
                        break;
                    }
                }
                assert_eq!(depth, 0, "{}: the tr! of \"{key}\" does not close", f.display());
                out.push((key.to_string(), names, format!("{}, tr! number {}", f.display(), n + 1)));
            }
        }
        out
    }

    /// The source and the file agree: each key asked for is there, with a value for each
    /// of its places and no other, and no text is left unused.
    #[test]
    fn every_text_asked_for_is_in_the_file_and_every_text_is_used() {
        let file = file();
        let asked = asked();
        assert!(!asked.is_empty());
        for (key, names, at) in &asked {
            let text = file.get(key).unwrap_or_else(|| panic!("{at}: no \"{key}\" in locales/en-US.toml"));
            assert_eq!(&places(text), names, "{at}: the values given for \"{key}\" are not those of \"{text}\"");
        }
        let used: BTreeSet<&String> = asked.iter().map(|(k, ..)| k).collect();
        let unused: Vec<&String> = file.keys().filter(|k| *k != "_version" && !used.contains(k)).collect();
        assert!(unused.is_empty(), "in locales/en-US.toml but asked for nowhere: {unused:?}");
    }

    /// The built-in font draws these only.
    #[test]
    fn the_texts_are_latin_1() {
        for (key, text) in file() {
            assert!(text.chars().all(|c| (' '..='\u{ff}').contains(&c)), "\"{key}\" has a letter the font lacks: {text}");
        }
    }
}

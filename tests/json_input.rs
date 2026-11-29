//! Guard: JSON a request controls is read into `serde_json::Value` only
//! through `src/safe_json.rs`.
//!
//! The module's rule (its doc comment says why) holds only while nothing
//! reads a `Value` another way, and a new route that does compiles and
//! passes every other test. So this sweeps the non-test code of `src/` and
//! `drinkinggame/src/` for the ways that happen:
//!
//! - `Value::deserialize(…)`, or `<Value as Deserialize>`;
//! - `serde_json::from_str` / `from_slice` / `from_reader` / `from_value`
//!   into a type that names `Value`, by turbofish or by a `let` annotation;
//! - an extractor of one: `Json<Value>`, `Form<…Value…>`, `Query<…Value…>`;
//! - a field or variant naming `Value` (or `RawValue`) in a type that derives
//!   `Deserialize`, without `deserialize_with = "crate::safe_json::…"` in
//!   its attributes;
//! - a `type` alias of a type naming `Value`, or `use … Value as …`, which
//!   would hide the name from the checks above.
//!
//! It reads source text, not types, so it cannot see through every
//! indirection (a generic that is later instantiated with `Value`, say). It
//! catches the shapes this code base writes. Code inside `#[cfg(test)]` is
//! skipped: tests parse their own fixtures and the answers routes give.

use std::fs;
use std::path::{Path, PathBuf};

/// `src` with every string, char literal and comment blanked to spaces,
/// keeping line breaks, so a column in it is a column in `src`.
fn blank(src: &str) -> String {
    let c: Vec<char> = src.chars().collect();
    let mut out: Vec<char> = c.clone();
    let mut i = 0;
    let n = c.len();
    let wipe = |out: &mut Vec<char>, from: usize, to: usize| {
        for ch in out.iter_mut().take(to.min(n)).skip(from) {
            if *ch != '\n' {
                *ch = ' ';
            }
        }
    };
    while i < n {
        match c[i] {
            '/' if i + 1 < n && c[i + 1] == '/' => {
                let mut j = i;
                while j < n && c[j] != '\n' {
                    j += 1;
                }
                wipe(&mut out, i, j);
                i = j;
            }
            '/' if i + 1 < n && c[i + 1] == '*' => {
                let (mut j, mut level) = (i + 2, 1);
                while j < n && level > 0 {
                    if c[j] == '/' && j + 1 < n && c[j + 1] == '*' {
                        level += 1;
                        j += 2;
                    } else if c[j] == '*' && j + 1 < n && c[j + 1] == '/' {
                        level -= 1;
                        j += 2;
                    } else {
                        j += 1;
                    }
                }
                wipe(&mut out, i, j);
                i = j;
            }
            'r' if (i == 0 || !is_ident(c[i - 1]))
                && i + 1 < n
                && (c[i + 1] == '"' || c[i + 1] == '#') =>
            {
                // A raw string: r"…", r#"…"#, r##"…"##.
                let mut j = i + 1;
                let mut hashes = 0;
                while j < n && c[j] == '#' {
                    hashes += 1;
                    j += 1;
                }
                if j < n && c[j] == '"' {
                    let start = j + 1;
                    let mut k = start;
                    'scan: while k < n {
                        if c[k] == '"' && (0..hashes).all(|h| k + 1 + h < n && c[k + 1 + h] == '#')
                        {
                            break 'scan;
                        }
                        k += 1;
                    }
                    wipe(&mut out, start, k);
                    i = k + 1 + hashes;
                } else {
                    i += 1;
                }
            }
            '"' => {
                let mut j = i + 1;
                while j < n && c[j] != '"' {
                    if c[j] == '\\' {
                        j += 1;
                    }
                    j += 1;
                }
                wipe(&mut out, i + 1, j);
                i = j + 1;
            }
            '\'' => {
                // A char literal ('x', '\n', '\u{7b}'), or a lifetime ('a).
                if i + 1 < n && c[i + 1] == '\\' {
                    let mut j = i + 2;
                    while j < n && c[j] != '\'' {
                        j += 1;
                    }
                    wipe(&mut out, i + 1, j);
                    i = j + 1;
                } else if i + 2 < n && c[i + 2] == '\'' {
                    wipe(&mut out, i + 1, i + 2);
                    i += 3;
                } else {
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    out.into_iter().collect()
}

fn is_ident(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

/// Whether `word` appears in `text` as a whole identifier.
fn has_word(text: &str, word: &str) -> bool {
    let mut from = 0;
    while let Some(at) = text[from..].find(word) {
        let start = from + at;
        let end = start + word.len();
        let before = text[..start].chars().next_back();
        let after = text[end..].chars().next();
        if !before.is_some_and(is_ident) && !after.is_some_and(is_ident) {
            return true;
        }
        from = end;
    }
    false
}

fn names_value(text: &str) -> bool {
    has_word(text, "Value") || has_word(text, "RawValue")
}

/// The lines of `blanked` that are not inside an item marked
/// `#[cfg(test)]`, as (1-based line number, blanked line).
fn non_test_lines(blanked: &str) -> Vec<(usize, &str)> {
    let lines: Vec<&str> = blanked.lines().collect();
    let mut keep = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let squashed: String = lines[i].chars().filter(|c| !c.is_whitespace()).collect();
        if squashed.starts_with("#[cfg(test)]") {
            // Skip the item it marks: up to the brace that closes it, or the
            // `;` that ends it if it opens none.
            let mut level = 0i32;
            let mut opened = false;
            let mut j = i + 1;
            while j < lines.len() {
                for ch in lines[j].chars() {
                    match ch {
                        '{' => {
                            level += 1;
                            opened = true;
                        }
                        '}' => level -= 1,
                        _ => {}
                    }
                }
                let done =
                    (opened && level <= 0) || (!opened && lines[j].trim_end().ends_with(';'));
                j += 1;
                if done {
                    break;
                }
            }
            i = j;
            continue;
        }
        keep.push((i + 1, lines[i]));
        i += 1;
    }
    keep
}

/// Every place in one file's source that reads a `Value` without the module.
fn offences(src: &str) -> Vec<String> {
    let blanked = blank(src);
    let original: Vec<&str> = src.lines().collect();
    let lines = non_test_lines(&blanked);
    let mut found = Vec::new();
    let mut flag = |line: usize, why: &str| found.push(format!("line {line}: {why}"));

    // Line by line. A `let` is read up to its `;`, which rustfmt often puts
    // a line or two further down.
    for (at, &(no, line)) in lines.iter().enumerate() {
        let mut sq: String = line.chars().filter(|c| !c.is_whitespace()).collect();
        if sq.starts_with("let") {
            for &(_, next) in lines.iter().skip(at + 1).take(6) {
                if sq.contains(';') {
                    break;
                }
                sq.extend(next.chars().filter(|c| !c.is_whitespace()));
            }
        }
        if sq.contains("Value::deserialize(") || sq.contains("ValueasDeserialize") {
            flag(
                no,
                "Value::deserialize: read it through crate::safe_json::value",
            );
        }
        for f in ["from_str", "from_slice", "from_reader", "from_value"] {
            let fish = format!("{f}::<");
            if let Some(at) = sq.find(&fish) {
                if names_value(&sq[at + fish.len()..]) {
                    flag(
                        no,
                        "serde_json::from_* into a Value: use crate::safe_json::from_str",
                    );
                }
            }
            let call = format!("{f}(");
            if let (Some(colon), Some(eq)) = (sq.find(':'), sq.find('=')) {
                if sq.starts_with("let")
                    && colon < eq
                    && names_value(&sq[colon..eq])
                    && sq[eq..].contains(&call)
                {
                    flag(
                        no,
                        "a Value read with serde_json::from_*: use crate::safe_json::from_str",
                    );
                }
            }
        }
        for ex in ["Json<", "Form<", "Query<"] {
            let mut from = 0;
            while let Some(at) = sq[from..].find(ex) {
                let start = from + at + ex.len();
                let mut level = 1;
                let mut end = start;
                for (k, ch) in sq[start..].char_indices() {
                    match ch {
                        '<' => level += 1,
                        '>' => level -= 1,
                        _ => {}
                    }
                    if level == 0 {
                        end = start + k;
                        break;
                    }
                }
                if end > start && names_value(&sq[start..end]) {
                    flag(
                        no,
                        "an extractor of a Value: give it a struct read through crate::safe_json",
                    );
                }
                from = start;
            }
        }
        if sq.starts_with("type") || sq.starts_with("pubtype") || sq.starts_with("pub(crate)type") {
            if let Some(eq) = sq.find('=') {
                if names_value(&sq[eq..]) {
                    flag(no, "a type alias naming Value hides it from this guard");
                }
            }
        }
        if sq.starts_with("use") && (sq.contains("Valueas") || sq.contains("RawValueas")) {
            flag(no, "a renamed Value hides it from this guard");
        }
    }

    // Types that derive Deserialize.
    let mut k = 0;
    while k < lines.len() {
        let (_, line) = lines[k];
        let sq: String = line.chars().filter(|c| !c.is_whitespace()).collect();
        let derives = sq.starts_with("#[derive(") && has_word(&sq, "Deserialize");
        k += 1;
        if !derives {
            continue;
        }
        // Find the item's first line, then walk its body.
        while k < lines.len() && lines[k].1.trim_start().starts_with("#[") {
            k += 1;
        }
        let mut level = 0i32;
        let mut opened = false;
        let mut attrs = String::new();
        while k < lines.len() {
            let (no, line) = lines[k];
            let text = line.trim_start();
            let starts_at_body = opened && level >= 1;
            for ch in line.chars() {
                match ch {
                    '{' | '(' => {
                        level += 1;
                        opened = true;
                    }
                    '}' | ')' => level -= 1,
                    _ => {}
                }
            }
            if text.starts_with("#[") {
                // The original text, whose strings name the helper.
                attrs.push_str(original[no - 1]);
            } else if !text.is_empty() {
                let is_header = !starts_at_body;
                let in_scope = if is_header {
                    // A tuple struct or a one-line item: its fields are on
                    // this line, after the name.
                    text.find(['(', '{']).map(|at| &text[at..]).unwrap_or("")
                } else {
                    text
                };
                if names_value(in_scope) && !attrs.contains("safe_json::") {
                    flag(no, "a Deserialize type with a Value in it: add deserialize_with = \"crate::safe_json::value\" (or ::option)");
                }
                attrs.clear();
            }
            k += 1;
            if opened && level <= 0 || (!opened && text.ends_with(';')) {
                break;
            }
        }
    }
    found.sort();
    found.dedup();
    found
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn test_no_code_reads_a_value_without_safe_json() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    rust_files(&root.join("src"), &mut files);
    rust_files(&root.join("drinkinggame/src"), &mut files);
    assert!(files.len() > 20, "the sweep found {} files", files.len());
    let mut problems = Vec::new();
    for path in files {
        if path.ends_with("src/safe_json.rs") {
            continue;
        }
        let src = fs::read_to_string(&path).unwrap();
        for o in offences(&src) {
            problems.push(format!(
                "{}: {o}",
                path.strip_prefix(root).unwrap().display()
            ));
        }
    }
    assert!(
        problems.is_empty(),
        "request JSON must be read through src/safe_json.rs:\n{}",
        problems.join("\n")
    );
}

/// Each shape the guard is there for, planted in a snippet, is caught; the
/// module's own forms, tests, strings, comments and `Serialize`-only types
/// are not.
#[test]
fn test_the_guard_catches_each_shape() {
    let caught = [
        "fn f<'de, D: Deserializer<'de>>(d: D) { let v = serde_json::Value::deserialize(d)?; }",
        "fn f<'de, D: Deserializer<'de>>(d: D) { let v = <Value as Deserialize>::deserialize(d)?; }",
        "fn f(t: &str) { let v = serde_json::from_str::<serde_json::Value>(t); }",
        "fn f(t: &[u8]) { let v = serde_json::from_slice::<Vec<Value>>(t); }",
        "fn f(t: &str) {\n    let v: serde_json::Value = serde_json::from_str(t).unwrap();\n}",
        "fn f(t: &str) {\n    let v: Option<Value> = from_str(t).ok();\n}",
        "fn f(t: Value) {\n    let v: Map<String, Value> = serde_json::from_value(t).unwrap();\n}",
        "fn f(t: &str) {\n    let value: Value =\n        serde_json::from_str(t).map_err(|e| e.to_string())?;\n}",
        "async fn h(Json(v): Json<serde_json::Value>) {}",
        "async fn h(Query(q): Query<HashMap<String, Value>>) {}",
        "#[derive(Deserialize)]\nstruct B {\n    id: i64,\n    state: serde_json::Value,\n}",
        "#[derive(Debug, Deserialize)]\npub struct B {\n    #[serde(default)]\n    pub settings: Option<Value>,\n}",
        "#[derive(Deserialize)]\nstruct B {\n    #[serde(flatten)]\n    rest: BTreeMap<String, Value>,\n}",
        "#[derive(Deserialize)]\nstruct B {\n    raw: Box<RawValue>,\n}",
        "#[derive(Deserialize)]\nstruct B(Value);",
        "#[derive(Deserialize)]\n#[serde(untagged)]\nenum E {\n    Text(String),\n    Other(Value),\n}",
        "#[derive(Deserialize)]\nenum E {\n    A { inner: Value },\n}",
        "type Doc = serde_json::Value;",
        "use serde_json::Value as Doc;",
    ];
    for snippet in caught {
        assert!(!offences(snippet).is_empty(), "missed:\n{snippet}");
    }

    let fine = [
        // The module's own forms.
        "#[derive(Deserialize)]\nstruct B {\n    #[serde(deserialize_with = \"crate::safe_json::value\")]\n    state: serde_json::Value,\n    #[serde(default, deserialize_with = \"crate::safe_json::option\")]\n    settings: Option<Value>,\n}",
        "fn f(t: &str) { let v = crate::safe_json::from_str(t); }",
        // Serialize only: nothing is read.
        "#[derive(Serialize)]\nstruct Out {\n    options: serde_json::Value,\n}",
        // A typed read with no Value in it.
        "fn f(t: &str) { let p: Plan = serde_json::from_str(t).unwrap(); }",
        // Writing a Value is not reading one.
        "fn f() -> serde_json::Value { serde_json::json!({}) }",
        // Strings and comments.
        "// serde_json::from_str::<Value>(t)\nfn f() { let s = \"Value::deserialize(d)\"; let r = r#\"Json<Value>\"#; }",
        "/* let v: Value = serde_json::from_str(t); */ fn f() {}",
        // Code under #[cfg(test)], a module or a single item.
        "#[cfg(test)]\nmod tests {\n    fn f(t: &str) { let v: serde_json::Value = serde_json::from_str(t).unwrap(); let s = \"{\"; }\n}",
        "#[cfg(test)]\nfn f(t: &str) -> Value { serde_json::from_str::<Value>(t).unwrap() }",
        // A lifetime is not a char literal.
        "fn f<'a>(x: &'a str) -> &'a str { x }",
    ];
    for snippet in fine {
        assert!(
            offences(snippet).is_empty(),
            "flagged:\n{snippet}\n{:?}",
            offences(snippet)
        );
    }

    // Code after a test module is still swept.
    let after = "#[cfg(test)]\nmod tests {\n    fn t() {}\n}\nfn f(t: &str) { let v = serde_json::from_str::<Value>(t); }";
    assert_eq!(offences(after).len(), 1, "{:?}", offences(after));
}

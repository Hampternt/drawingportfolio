//! Guard: JSON a request controls is read into `serde_json::Value` only
//! through `src/safe_json.rs`.
//!
//! The module's rule (its doc comment says why) holds only while nothing
//! reads a `Value` another way, and a new route that does compiles and
//! passes every other test. So this sweeps the non-test code of `src/` and
//! `drinkinggame/src/` for the ways that happen. `Value` here also means
//! `RawValue` and sqlx's alias for it, `JsonValue`.
//!
//! - `Value::deserialize(…)`, or `<Value as Deserialize>`;
//! - a reader (`from_str`, `from_slice`, `from_reader`, `from_value`,
//!   `from_bytes`, `parse`, `into_iter`, `deserialize`) whose turbofish names
//!   `Value`;
//! - a statement that calls a reader and names `Value` anywhere else: a
//!   `let` annotation, a pattern (`if let Ok(Value::Object(m)) = …`),
//!   `Value::from_str(…)`;
//! - a reader call in a function that returns a type naming `Value`;
//! - an extractor of one: `Json<…Value…>`, `Json::<…>`, `Form<…>`,
//!   `Query<…>`;
//! - a field or variant naming `Value` in a type that derives `Deserialize`,
//!   without `deserialize_with = "crate::safe_json::…"` among its own
//!   attributes, however rustfmt wraps those;
//! - a `type` alias of a type naming `Value`, or `use … Value as …`, which
//!   would hide the name from the checks above.
//!
//! It reads source text, not types, so it cannot see through every
//! indirection: a parse whose type is inferred only from the argument it is
//! passed to, or a generic later instantiated with `Value`. Code inside
//! `#[cfg(test)]` is skipped: tests parse their own fixtures and the answers
//! routes give.

use std::fs;
use std::path::{Path, PathBuf};

/// `src` with every comment blanked to spaces and, unless `keep_strings`,
/// every string and char literal's contents too. Line breaks are kept, so a
/// line and column in it are a line and column in `src`.
fn blank(src: &str, keep_strings: bool) -> String {
    let c: Vec<char> = src.chars().collect();
    let n = c.len();
    let mut out = c.clone();
    let wipe = |out: &mut Vec<char>, from: usize, to: usize| {
        for ch in out.iter_mut().take(to.min(n)).skip(from) {
            if *ch != '\n' {
                *ch = ' ';
            }
        }
    };
    let mut i = 0;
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
                    while k < n
                        && !(c[k] == '"'
                            && (0..hashes).all(|h| k + 1 + h < n && c[k + 1 + h] == '#'))
                    {
                        k += 1;
                    }
                    if !keep_strings {
                        wipe(&mut out, start, k);
                    }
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
                if !keep_strings {
                    wipe(&mut out, i + 1, j);
                }
                i = j + 1;
            }
            '\'' => {
                // A char literal ('x', '\n', '\u{7b}'), or a lifetime ('a).
                if i + 1 < n && c[i + 1] == '\\' {
                    let mut j = i + 2;
                    while j < n && c[j] != '\'' {
                        j += 1;
                    }
                    if !keep_strings {
                        wipe(&mut out, i + 1, j);
                    }
                    i = j + 1;
                } else if i + 2 < n && c[i + 2] == '\'' {
                    if !keep_strings {
                        wipe(&mut out, i + 1, i + 2);
                    }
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

fn squash(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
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
    ["Value", "RawValue", "JsonValue"]
        .iter()
        .any(|w| has_word(text, w))
}

/// The readers a `Value` could come out of.
const READERS: [&str; 8] = [
    "from_str",
    "from_slice",
    "from_reader",
    "from_value",
    "from_bytes",
    "parse",
    "into_iter",
    "deserialize",
];

/// Whether `sq` (squashed) calls a reader, with or without a turbofish.
fn calls_a_reader(sq: &str) -> bool {
    READERS.iter().any(|r| {
        let mut from = 0;
        while let Some(at) = sq[from..].find(r) {
            let start = from + at;
            let end = start + r.len();
            let before = sq[..start].chars().next_back();
            let after = &sq[end..];
            if !before.is_some_and(is_ident) && (after.starts_with('(') || after.starts_with("::<"))
            {
                return true;
            }
            from = end;
        }
        false
    })
}

/// The text inside the `<…>` that starts at `start`, angle brackets matched.
fn generic_args(sq: &str, start: usize) -> &str {
    let mut level = 1;
    for (k, ch) in sq[start..].char_indices() {
        match ch {
            '<' => level += 1,
            '>' => level -= 1,
            _ => {}
        }
        if level == 0 {
            return &sq[start..start + k];
        }
    }
    &sq[start..]
}

/// Whether the line at `i` of `blanked` opens an item marked
/// `#[cfg(test)]`, and if so the index of the line after that item.
fn skip_test_item(lines: &[&str], i: usize) -> Option<usize> {
    if !squash(lines[i]).starts_with("#[cfg(test)]") {
        return None;
    }
    let (mut level, mut opened) = (0i32, false);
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
        let done = (opened && level <= 0) || (!opened && lines[j].trim_end().ends_with(';'));
        j += 1;
        if done {
            break;
        }
    }
    Some(j)
}

/// One line of non-test code: its number, its text with strings and
/// comments blanked, and its text with only comments blanked.
struct Line<'a> {
    no: usize,
    code: &'a str,
    text: &'a str,
}

fn non_test_lines<'a>(code: &'a str, text: &'a str) -> Vec<Line<'a>> {
    let code: Vec<&str> = code.lines().collect();
    let text: Vec<&str> = text.lines().collect();
    let mut keep = Vec::new();
    let mut i = 0;
    while i < code.len() {
        if let Some(next) = skip_test_item(&code, i) {
            i = next;
            continue;
        }
        keep.push(Line {
            no: i + 1,
            code: code[i],
            text: text[i],
        });
        i += 1;
    }
    keep
}

/// Lines joined into statements: up to a line that ends in `;`, `{` or `}`.
/// Each is (first line's number, squashed code, the `{` minus `}` it holds).
fn statements(lines: &[Line]) -> Vec<(usize, String, i32)> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut first = 0;
    for l in lines {
        let sq = squash(l.code);
        if sq.is_empty() {
            continue;
        }
        if cur.is_empty() {
            first = l.no;
        }
        cur.push_str(&sq);
        if sq.ends_with(';') || sq.ends_with('{') || sq.ends_with('}') {
            let braces = cur.matches('{').count() as i32 - cur.matches('}').count() as i32;
            out.push((first, std::mem::take(&mut cur), braces));
        }
    }
    if !cur.is_empty() {
        let braces = cur.matches('{').count() as i32 - cur.matches('}').count() as i32;
        out.push((first, cur, braces));
    }
    out
}

/// Every place in one file's source that reads a `Value` without the module.
fn offences(src: &str) -> Vec<String> {
    let code = blank(src, false);
    let text = blank(src, true);
    let lines = non_test_lines(&code, &text);
    let mut found = Vec::new();
    let mut flag = |line: usize, why: &str| found.push(format!("line {line}: {why}"));

    // Statement by statement.
    let mut returns_value_until: Option<i32> = None;
    let mut level = 0i32;
    for (no, sq, braces) in statements(&lines) {
        if sq.contains("safe_json::") {
            level += braces;
            continue;
        }
        if sq.contains("Value::deserialize(") || sq.contains("ValueasDeserialize") {
            flag(
                no,
                "Value::deserialize: read it through crate::safe_json::value",
            );
        }
        for r in READERS {
            let fish = format!("{r}::<");
            let mut from = 0;
            while let Some(at) = sq[from..].find(&fish) {
                let start = from + at + fish.len();
                if names_value(generic_args(&sq, start)) {
                    flag(no, "a reader into a Value: use crate::safe_json::from_str");
                }
                from = start;
            }
        }
        // A reader in the same statement as the name: a `let` annotation, a
        // pattern, `Value::from_str`. Signatures and items are not reads.
        let is_item = [
            "fn",
            "pubfn",
            "asyncfn",
            "pubasyncfn",
            "pub(crate)fn",
            "struct",
            "enum",
            "impl",
        ]
        .iter()
        .any(|k| sq.starts_with(k));
        if !is_item && calls_a_reader(&sq) && names_value(&sq) {
            flag(
                no,
                "a Value read without safe_json: use crate::safe_json::from_str",
            );
        }
        // A reader in a function that returns a Value.
        if let Some(until) = returns_value_until {
            if level > until && !is_item && calls_a_reader(&sq) {
                flag(
                    no,
                    "a reader in a function returning a Value: use crate::safe_json",
                );
            }
        }
        if is_item && sq.contains("fn") {
            if let Some(arrow) = sq.find("->") {
                if names_value(&sq[arrow..]) && sq.ends_with('{') {
                    returns_value_until = Some(level);
                }
            }
        }
        level += braces;
        if returns_value_until.is_some_and(|u| level <= u) {
            returns_value_until = None;
        }
        for ex in ["Json<", "Json::<", "Form<", "Query<"] {
            let mut from = 0;
            while let Some(at) = sq[from..].find(ex) {
                let start = from + at + ex.len();
                let before = sq[..from + at].chars().next_back();
                if !before.is_some_and(is_ident) && names_value(generic_args(&sq, start)) {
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
        if sq.starts_with("use")
            && ["Valueas", "RawValueas", "JsonValueas"]
                .iter()
                .any(|w| sq.contains(w))
        {
            flag(no, "a renamed Value hides it from this guard");
        }
    }

    // Types that derive Deserialize. Attributes are read whole, by their
    // square brackets, however many lines rustfmt spreads one over.
    let mut k = 0;
    let mut attrs = String::new();
    while k < lines.len() {
        let sq = squash(lines[k].code);
        if sq.starts_with("#[") {
            let (attr, next) = attribute(&lines, k);
            attrs.push_str(&attr);
            k = next;
            continue;
        }
        let derives = squash(&attrs).contains("derive(") && has_word(&attrs, "Deserialize");
        attrs.clear();
        let is_type = [
            "struct",
            "pubstruct",
            "pub(crate)struct",
            "enum",
            "pubenum",
            "pub(crate)enum",
        ]
        .iter()
        .any(|kw| sq.starts_with(kw));
        if !(derives && is_type) {
            k += 1;
            continue;
        }
        // A tuple struct or a one-line item: its fields are on this line.
        let header = lines[k].code;
        if let Some(at) = header.find('(') {
            if names_value(&header[at..]) {
                flag(lines[k].no, "a Deserialize type with a Value in it: add deserialize_with = \"crate::safe_json::value\"");
            }
        }
        if sq.ends_with(';') {
            k += 1;
            continue;
        }
        // The body, one field or variant at a time.
        let mut level = sq.matches('{').count() as i32 - sq.matches('}').count() as i32;
        let mut field = String::new();
        let mut field_attrs = String::new();
        let mut field_no = 0;
        k += 1;
        while k < lines.len() && level > 0 {
            let fsq = squash(lines[k].code);
            if fsq.starts_with("#[") {
                let (attr, next) = attribute(&lines, k);
                field_attrs.push_str(&attr);
                k = next;
                continue;
            }
            if !fsq.is_empty() {
                if field.is_empty() {
                    field_no = lines[k].no;
                }
                field.push_str(&fsq);
            }
            for ch in fsq.chars() {
                match ch {
                    '{' | '(' => level += 1,
                    '}' | ')' => level -= 1,
                    _ => {}
                }
            }
            let ends = fsq.ends_with(',') || fsq.ends_with('{') || fsq.ends_with('}') || level <= 0;
            if ends && !field.is_empty() {
                if names_value(&field) && !field_attrs.contains("safe_json::") {
                    flag(field_no, "a Deserialize type with a Value in it: add deserialize_with = \"crate::safe_json::value\" (or ::option)");
                }
                field.clear();
                field_attrs.clear();
            }
            k += 1;
        }
    }
    found.sort();
    found.dedup();
    found
}

/// The attribute starting at line `k`, read to its closing `]`, as its text
/// with comments blanked; and the index of the line after it.
fn attribute(lines: &[Line], k: usize) -> (String, usize) {
    let mut level = 0i32;
    let mut out = String::new();
    let mut j = k;
    while j < lines.len() {
        for ch in lines[j].code.chars() {
            match ch {
                '[' => level += 1,
                ']' => level -= 1,
                _ => {}
            }
        }
        out.push_str(lines[j].text);
        out.push(' ');
        j += 1;
        if level <= 0 {
            break;
        }
    }
    (out, j)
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
        // sqlx's name for the same type.
        "fn f(t: &str) {\n    let v: sqlx::types::JsonValue = serde_json::from_str(t).unwrap();\n}",
        "#[derive(Deserialize)]\nstruct B {\n    state: sqlx::types::JsonValue,\n}",
        // Other readers.
        "fn f(t: &str) {\n    let v = t.parse::<serde_json::Value>().unwrap();\n}",
        "fn f(t: &str) {\n    let v = serde_json::Value::from_str(t).unwrap();\n}",
        "fn f(t: &str) {\n    let mut de = serde_json::Deserializer::from_str(t);\n    let v: Value = serde::Deserialize::deserialize(&mut de).unwrap();\n}",
        "fn f(b: &[u8]) {\n    let v = axum::Json::<serde_json::Value>::from_bytes(b);\n}",
        "fn f(t: &str) {\n    for v in serde_json::Deserializer::from_str(t).into_iter::<Value>() {}\n}",
        // A type that comes from a pattern, or from the function's return.
        "fn f(t: &str) {\n    if let Ok(Value::Object(m)) = serde_json::from_str(t) {\n        let _ = m;\n    }\n}",
        "fn f(t: &str) {\n    if let Ok(Value::Object(m)) =\n        serde_json::from_str(t)\n    {\n        let _ = m;\n    }\n}",
        "fn f(t: &str) -> Option<Value> {\n    serde_json::from_str(t).ok()\n}",
        "pub fn f(t: &str) -> Result<serde_json::Value, String> {\n    let x = 1;\n    serde_json::from_str(t).map_err(|e| e.to_string())\n}",
        "async fn h(Json(v): Json<serde_json::Value>) {}",
        "async fn h(Query(q): Query<HashMap<String, Value>>) {}",
        "#[derive(Deserialize)]\nstruct B {\n    id: i64,\n    state: serde_json::Value,\n}",
        "#[derive(Debug, Deserialize)]\npub struct B {\n    #[serde(default)]\n    pub settings: Option<Value>,\n}",
        "#[derive(Deserialize)]\nstruct B {\n    #[serde(flatten)]\n    rest: BTreeMap<String, Value>,\n}",
        "#[derive(Deserialize)]\nstruct B {\n    raw: Box<RawValue>,\n}",
        "#[derive(Deserialize)]\nstruct B(Value);",
        "#[derive(Deserialize)]\n#[serde(untagged)]\nenum E {\n    Text(String),\n    Other(Value),\n}",
        "#[derive(Deserialize)]\nenum E {\n    A { inner: Value },\n}",
        "#[derive(Deserialize)]\nenum E {\n    A {\n        #[serde(default)]\n        inner: Value,\n    },\n}",
        // Attributes rustfmt has wrapped.
        "#[derive(Deserialize)]\n#[serde(\n    rename_all = \"camelCase\",\n    deny_unknown_fields\n)]\nstruct B {\n    state: Value,\n}",
        "#[derive(\n    Debug,\n    Clone,\n    PartialEq,\n    Eq,\n    serde::Serialize,\n    serde::Deserialize\n)]\nstruct B {\n    state: Value,\n}",
        "#[derive(Deserialize)]\nstruct B {\n    #[serde(\n        default,\n        rename = \"a_much_longer_name_than_fits_on_one_line_with_the_rest\"\n    )]\n    state: Option<Value>,\n}",
        // A field whose type rustfmt moved to its own line.
        "#[derive(Deserialize)]\nstruct B {\n    #[serde(default)]\n    pub a_field_with_a_long_name:\n        Option<serde_json::Value>,\n}",
        // A comment is not the helper.
        "#[derive(Deserialize)]\nstruct B {\n    #[serde(default)] // not crate::safe_json::value\n    state: Value,\n}",
        "type Doc = serde_json::Value;",
        "use serde_json::Value as Doc;",
    ];
    for snippet in caught {
        assert!(!offences(snippet).is_empty(), "missed:\n{snippet}");
    }

    let fine = [
        // The module's own forms, attributes wrapped or not.
        "#[derive(Deserialize)]\nstruct B {\n    #[serde(deserialize_with = \"crate::safe_json::value\")]\n    state: serde_json::Value,\n    #[serde(default, deserialize_with = \"crate::safe_json::option\")]\n    settings: Option<Value>,\n}",
        "#[derive(Deserialize)]\nstruct B {\n    #[serde(\n        default,\n        deserialize_with = \"crate::safe_json::option\"\n    )]\n    settings: Option<Value>,\n    id: i64,\n}",
        "fn f(t: &str) { let v = crate::safe_json::from_str(t); }",
        "fn f(t: &str) -> Option<Value> {\n    crate::safe_json::from_str(t).ok()\n}",
        // Serialize only: nothing is read.
        "#[derive(Serialize)]\nstruct Out {\n    options: serde_json::Value,\n}",
        // A typed read with no Value in it.
        "fn f(t: &str) { let p: Plan = serde_json::from_str(t).unwrap(); }",
        "fn f(t: &str) -> Option<Plan> {\n    serde_json::from_str(t).ok()\n}",
        // Writing a Value is not reading one.
        "fn f() -> serde_json::Value { serde_json::json!({}) }",
        "fn f(v: &Value) -> String {\n    v.to_string()\n}",
        // Strings and comments.
        "// serde_json::from_str::<Value>(t)\nfn f() { let s = \"Value::deserialize(d)\"; let r = r#\"Json<Value>\"#; }",
        "/* let v: Value = serde_json::from_str(t); */ fn f() {}",
        // Code under #[cfg(test)], a module or a single item.
        "#[cfg(test)]\nmod tests {\n    fn f(t: &str) { let v: serde_json::Value = serde_json::from_str(t).unwrap(); let s = \"{\"; }\n}",
        "#[cfg(test)]\nfn f(t: &str) -> Value { serde_json::from_str::<Value>(t).unwrap() }",
        // A lifetime is not a char literal.
        "fn f<'a>(x: &'a str) -> &'a str { x }",
        // After a function returning a Value has ended, its rule has too.
        "fn f() -> Value {\n    serde_json::json!(1)\n}\nfn g(t: &str) -> Option<Plan> {\n    serde_json::from_str(t).ok()\n}",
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

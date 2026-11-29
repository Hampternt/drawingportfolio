//! JSON that a request controls, read into a [`serde_json::Value`].
//!
//! **Request JSON goes through this module, never straight into `Value`.**
//! Use [`from_str`] where text is parsed by hand, and [`value`] / [`option`]
//! as `#[serde(deserialize_with = …)]` on a struct field of type `Value` /
//! `Option<Value>`. Stored text that a request once wrote is read the same
//! way. Text handed to a dependency that parses JSON itself is checked with
//! [`is_plain`] first. `tests/json_input.rs` fails the build when code reads
//! a `Value` any other way.
//!
//! The tree is built by a plain visitor, so it is the document a browser's
//! `JSON.parse` reads. A document that uses the object key serde_json
//! reserves for its own use is refused, anywhere in it, so no stored text
//! can carry that key either.
//!
//! Why. serde_json keeps a parser from recursing without end by counting
//! depth: 128 levels of nesting, then an error. Its own `Deserialize` for
//! `Value` has one way around that count. When the crate's `raw_value`
//! feature is on, an object whose key is the reserved one is not read as an
//! object: the string it holds is handed to a *new* parser, with a new count,
//! on the same stack. Nested inside itself, that recursion has no bound, and
//! a stack overflow is not an error a handler can answer: it ends the
//! process, the whole site with it. One unauthenticated request to the
//! passkey login was enough. The feature is on in this binary whatever our
//! own `Cargo.toml` says (cargo unifies features, and both axum and sqlx-core
//! ask for it), so it cannot be switched off from here. The same key also
//! let a document read differently here than in the browser, which is why it
//! is refused rather than read as an ordinary key: a document carrying it
//! could otherwise be stored, and read back later by code that does treat
//! it specially.
//!
//! [`Tree`] reads each member of a list or an object through the same seed,
//! so however deep the text goes it spends the one depth count of the parser
//! it came from. The tests at the end of this file show both: the module
//! refusing, and serde_json's own `Value` still behaving as described.

use indexmap::IndexMap;
use serde::de::{DeserializeSeed, Deserializer, Error as _, MapAccess, SeqAccess, Visitor};
use serde_json::{value::RawValue, Map, Number, Value};
use std::fmt;

/// The object key serde_json reserves for its own use. The crate does not
/// export it.
const RESERVED: &str = "$serde_json::private::RawValue";

/// What a refused document is told.
const REFUSED: &str = "uses a key the JSON library reserves for itself";

/// Builds a [`Value`], refusing [`RESERVED`] as a key.
#[derive(Clone, Copy)]
struct Tree;

impl<'de> DeserializeSeed<'de> for Tree {
    type Value = Value;

    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Value, D::Error> {
        d.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Tree {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("any JSON value")
    }

    fn visit_bool<E>(self, b: bool) -> Result<Value, E> {
        Ok(Value::Bool(b))
    }

    fn visit_i64<E>(self, n: i64) -> Result<Value, E> {
        Ok(Value::Number(n.into()))
    }

    fn visit_u64<E>(self, n: u64) -> Result<Value, E> {
        Ok(Value::Number(n.into()))
    }

    fn visit_f64<E>(self, n: f64) -> Result<Value, E> {
        // As serde_json does: a number JSON cannot write becomes null.
        Ok(Number::from_f64(n).map_or(Value::Null, Value::Number))
    }

    fn visit_str<E>(self, s: &str) -> Result<Value, E> {
        Ok(Value::String(s.to_owned()))
    }

    fn visit_string<E>(self, s: String) -> Result<Value, E> {
        Ok(Value::String(s))
    }

    fn visit_none<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<Value, D::Error> {
        d.deserialize_any(self)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = seq.next_element_seed(self)? {
            items.push(item);
        }
        Ok(Value::Array(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let mut object = Map::new();
        // Each key is checked as it is read, so an earlier value of a
        // repeated key is refused too, though the later one would replace it.
        while let Some(key) = map.next_key::<String>()? {
            if key == RESERVED {
                return Err(A::Error::custom(REFUSED));
            }
            // A repeated key: the last one wins, as in serde_json and
            // `JSON.parse`.
            object.insert(key, map.next_value_seed(self)?);
        }
        Ok(Value::Object(object))
    }
}

/// `serde_json::from_str::<Value>`, through this module.
pub fn from_str(text: &str) -> serde_json::Result<Value> {
    let mut de = serde_json::Deserializer::from_str(text);
    let value = Tree.deserialize(&mut de)?;
    de.end()?;
    Ok(value)
}

/// For `#[serde(deserialize_with = "crate::safe_json::value")]` on a field of
/// type `Value`.
pub fn value<'de, D: Deserializer<'de>>(d: D) -> Result<Value, D::Error> {
    Tree.deserialize(d)
}

/// For `#[serde(default, deserialize_with = "crate::safe_json::option")]` on
/// a field of type `Option<Value>`. A JSON `null` is `None`, as it is for
/// serde's own `Option`.
pub fn option<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Value>, D::Error> {
    Ok(Some(value(d)?).filter(|v| !v.is_null()))
}

/// Whether `bytes` is one JSON document this module would read: well formed,
/// nothing after it, and the reserved key nowhere in it. For text a
/// dependency parses into `Value` itself, which this module cannot reach
/// (webauthn-rs reads a passkey's client data that way).
pub fn is_plain(bytes: &[u8]) -> bool {
    let mut de = serde_json::Deserializer::from_slice(bytes);
    Tree.deserialize(&mut de).is_ok() && de.end().is_ok()
}

/// A JSON object's top level, each value kept as the text it was, for a
/// reader that writes the values back byte for byte (a Blueprints plan,
/// whose key order inside a node is its rows). No `Value` is built, so the
/// text inside the values is not looked at here: whoever reads a value next
/// reads it through this module, as `blueprint_doc::parse` does a plan. A
/// top-level key that is the reserved one is refused.
pub fn top_level(text: &str) -> serde_json::Result<IndexMap<String, Box<RawValue>>> {
    let top: IndexMap<String, Box<RawValue>> = serde_json::from_str(text)?;
    if top.contains_key(RESERVED) {
        return Err(serde_json::Error::custom(REFUSED));
    }
    Ok(top)
}

#[cfg(test)]
pub(crate) mod testkit {
    /// The object key serde_json reserves for its own use.
    pub const RESERVED: &str = super::RESERVED;

    /// `text` as the value of the reserved key, as JSON.
    pub fn wrapped(text: &str) -> String {
        serde_json::json!({ RESERVED: text }).to_string()
    }

    /// Lists nested `depth` deep and nothing else.
    pub fn deep(depth: usize) -> String {
        format!("{}{}", "[".repeat(depth), "]".repeat(depth))
    }

    /// The reserved key's object nested in itself `levels` times, each level
    /// inside 120 lists: under the parser's depth limit one level at a time,
    /// far over it taken together. serde_json's own `Value` read each level
    /// with a fresh depth count on the same stack, so before this module this
    /// text ended the process with a stack overflow.
    pub fn nested_reserved(levels: usize) -> String {
        // Each level is written as a JSON string. Escaping its quotes and
        // backslashes as `\u0022` and `\u005c`, rather than `\"` and `\\`,
        // keeps the text growing with the level count instead of doubling.
        let mut text = "1".to_string();
        for _ in 0..levels {
            let inner = text.replace('\\', "\\u005c").replace('"', "\\u0022");
            text = format!(
                r#"{}{{"{RESERVED}":"{inner}"}}{}"#,
                "[".repeat(120),
                "]".repeat(120)
            );
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::testkit::wrapped;
    use super::*;
    use serde::Deserialize;

    /// Ordinary documents come out as serde_json's own parse of them.
    #[test]
    fn test_ordinary_json_reads_as_serde_json_reads_it() {
        for text in [
            "null",
            "true",
            "0",
            "-0",
            "-7",
            "-9223372036854775808",
            "18446744073709551615",
            "18446744073709551616",
            "1.5",
            "1e300",
            "-0.0",
            "2.5E-3",
            r#""text with \"quotes\", \\ a backslash, é and ✓""#,
            r#""😀""#,
            "[]",
            "{}",
            " [1 , [2, {\"a\": null}], \"x\"] ",
            r#"{"b": {"z": 1, "a": [true, false]}, "a": 2.25}"#,
            r#"{"a": 1, "a": 2}"#,
            r#"{"a": "$serde_json::private::RawValue"}"#,
        ] {
            let ours = from_str(text).unwrap();
            let theirs: Value = serde_json::from_str(text).unwrap();
            assert_eq!(ours, theirs, "{text}");
            assert_eq!(ours.to_string(), theirs.to_string(), "{text}");
        }
        // A number stays a number. (serde_json's `arbitrary_precision`
        // feature would hand numbers over in a form of their own; if a
        // dependency ever turns it on, this fails and `Tree` needs a case.)
        assert!(from_str("1.5").unwrap().is_f64());
        assert!(from_str("12").unwrap().is_u64());
        assert!(from_str("-12").unwrap().is_i64());
    }

    #[test]
    fn test_what_is_not_one_json_document_is_an_error() {
        for bad in [
            "",
            "{",
            "[1,]",
            "{} {}",
            "1 2",
            r#"{"a":1} x"#,
            "nope",
            "NaN",
            r#""\ud800""#,
        ] {
            assert_eq!(
                from_str(bad).is_err(),
                serde_json::from_str::<Value>(bad).is_err(),
                "{bad:?}"
            );
            assert!(from_str(bad).is_err(), "{bad:?}");
        }
    }

    /// The reserved key is refused wherever it is: at the top, inside another value, as
    /// the earlier value of a repeated key, and spelled with a string escape.
    fn uses_of_the_reserved_key() -> Vec<String> {
        let escaped = RESERVED.replacen('$', "\\u0024", 1);
        vec![
            wrapped("1"),
            wrapped("[1, 2]"),
            format!(r#"{{"a":[{}]}}"#, wrapped("1")),
            format!(r#"{{"a":{},"a":1}}"#, wrapped("1")),
            format!(r#"{{"{escaped}":"1"}}"#),
            format!(r#"{{"a":1,"{RESERVED}":"1"}}"#),
        ]
    }

    #[test]
    fn test_a_document_using_the_reserved_key_is_refused() {
        for text in uses_of_the_reserved_key() {
            let e = from_str(&text).unwrap_err();
            assert!(e.to_string().contains(REFUSED), "{text}: {e}");
            assert!(!is_plain(text.as_bytes()), "{text}");
        }
    }

    #[derive(Deserialize)]
    struct Body {
        #[serde(deserialize_with = "value")]
        state: Value,
        #[serde(default, deserialize_with = "option")]
        settings: Option<Value>,
    }

    #[test]
    fn test_the_field_helpers_read_through_the_same_tree() {
        let b: Body = serde_json::from_str(r#"{"state":{"a":[1]},"settings":{"b":2}}"#).unwrap();
        assert_eq!(b.state, serde_json::json!({"a": [1]}));
        assert_eq!(b.settings, Some(serde_json::json!({"b": 2})));

        // Absent and null are both `None`.
        let b: Body = serde_json::from_str(r#"{"state":1}"#).unwrap();
        assert!(b.settings.is_none());
        let b: Body = serde_json::from_str(r#"{"state":1,"settings":null}"#).unwrap();
        assert!(b.settings.is_none());

        for text in uses_of_the_reserved_key() {
            let body = format!(r#"{{"state":{text}}}"#);
            assert!(serde_json::from_str::<Body>(&body).is_err(), "{body}");
            let body = format!(r#"{{"state":1,"settings":{text}}}"#);
            assert!(serde_json::from_str::<Body>(&body).is_err(), "{body}");
        }
    }

    /// The helpers also read from a `Value` that is already a tree, which is
    /// how `serde_json::from_value` reaches them, and refuse the key there.
    #[test]
    fn test_the_field_helpers_read_from_a_value_as_well() {
        let tree = from_str(r#"{"state":{"a":[1]}}"#).unwrap();
        let b: Body = serde_json::from_value(tree).unwrap();
        assert_eq!(b.state, serde_json::json!({"a": [1]}));

        let tree = serde_json::json!({ "state": { RESERVED: "1" } });
        assert!(serde_json::from_value::<Body>(tree).is_err());
    }

    #[test]
    fn test_is_plain() {
        assert!(is_plain(br#"{"type":"webauthn.get","x":[1,{"y":null}]}"#));
        for bad in ["{} trailing", "{", ""] {
            assert!(!is_plain(bad.as_bytes()), "{bad:?}");
        }
        // The key's text as a value is nothing.
        let as_text = serde_json::json!({ "a": RESERVED }).to_string();
        assert!(is_plain(as_text.as_bytes()));
    }

    #[test]
    fn test_top_level_keeps_each_value_as_its_text() {
        let top = top_level(r#"{"b": {"z":1,  "a":2}, "a": [3, 1], "b2": "x"}"#).unwrap();
        assert_eq!(top.keys().collect::<Vec<_>>(), ["b", "a", "b2"]);
        assert_eq!(top["b"].get(), r#"{"z":1,  "a":2}"#);
        assert_eq!(top["a"].get(), "[3, 1]");
        for bad in ["[1]", "1", "{", "{} x"] {
            assert!(top_level(bad).is_err(), "{bad:?}");
        }
        // The reserved key at the top is refused; inside a value it is the
        // next reader's to refuse.
        assert!(top_level(&wrapped("1")).is_err());
        let inside = format!(r#"{{"a":{}}}"#, wrapped("1"));
        assert!(top_level(&inside).is_ok());
        assert!(from_str(&inside).is_err());
    }

    // ── Deeply nested input ─────────────────────────────────────────────────

    /// What the module is for. serde_json counts nesting depth and stops at
    /// 128 levels, but its own `Value` reads an object whose only key is the
    /// reserved one as the JSON text in its value, with a new parser and a
    /// new count on the same stack. Nested in itself, that has no bound: a
    /// stack overflow, which ends the process rather than failing the
    /// request. The `raw_value` feature that enables it is on in this binary
    /// whatever `Cargo.toml` says (axum and sqlx both ask for it). The
    /// controls below show serde_json still behaves that way, so if they ever
    /// stop holding the module's reason is gone, though its refusal is not.
    #[test]
    fn test_nesting_is_an_error_not_a_crash() {
        use super::testkit::{deep, nested_reserved};
        assert!(from_str(&deep(100)).is_ok());
        for depth in [5000, 200_000] {
            let e = from_str(&deep(depth)).unwrap_err();
            assert!(e.to_string().contains("recursion limit"), "{e}");
        }
        let keyed = format!("{}1{}", r#"{"a":"#.repeat(5000), "}".repeat(5000));
        assert!(from_str(&keyed).is_err());

        let nested = nested_reserved(150);
        assert!(nested.len() < 300_000, "{}", nested.len());
        assert!(from_str(&nested).is_err());
        assert!(!is_plain(nested.as_bytes()));

        // The controls: serde_json's own `Value` reads the text inside the
        // reserved key, and reads three levels as 360 lists deep, past the
        // 128 it allows plain lists.
        let theirs: Value = serde_json::from_str(&wrapped("[1, 2]")).unwrap();
        assert_eq!(theirs, serde_json::json!([1, 2]));
        let theirs: Value = serde_json::from_str(&nested_reserved(3)).unwrap();
        let (mut inner, mut lists) = (&theirs, 0);
        while let Some(next) = inner.get(0) {
            inner = next;
            lists += 1;
        }
        assert_eq!(lists, 360);
    }
}

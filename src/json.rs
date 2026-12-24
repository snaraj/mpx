//! Strict JSON with exact number tokens and deterministic object ordering.

use crate::Result;
use std::collections::{btree_map, BTreeMap};
use std::fmt::Write;
use std::iter::Enumerate;
use std::str::Chars;

const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_DEPTH: usize = 64;
const MAX_VALUES: usize = 262_144;

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Num(String),
    Str(String),
    Array(Vec<Value>),
    Object(BTreeMap<String, Value>),
}

// Keep one iterator per open container. Wrapping a parsed document in a
// response can exceed the input depth budget without invalidating its data.
enum Frame<'a> {
    Array(Enumerate<std::slice::Iter<'a, Value>>),
    Object(Enumerate<btree_map::Iter<'a, String, Value>>),
}

pub fn object<const N: usize>(entries: [(&str, Value); N]) -> Value {
    Value::Object(
        entries
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect(),
    )
}

impl From<String> for Value {
    fn from(s: String) -> Self {
        Self::Str(s)
    }
}

impl From<&str> for Value {
    fn from(s: &str) -> Self {
        Self::Str(s.to_owned())
    }
}

impl From<bool> for Value {
    fn from(b: bool) -> Self {
        Self::Bool(b)
    }
}

impl From<usize> for Value {
    fn from(n: usize) -> Self {
        Self::Num(n.to_string())
    }
}

impl From<u64> for Value {
    fn from(n: u64) -> Self {
        Self::Num(n.to_string())
    }
}

impl From<u32> for Value {
    fn from(n: u32) -> Self {
        Self::Num(n.to_string())
    }
}

impl From<f64> for Value {
    fn from(n: f64) -> Self {
        if n.is_finite() {
            Self::Num(n.to_string())
        } else {
            Self::Null
        }
    }
}

impl Value {
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Self::Object(map) => map.get(key),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Self::Num(n) if n == "0" || matches!(n.as_bytes().first(), Some(b'1'..=b'9')) => {
                n.parse().ok()
            }
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Self::Array(values) => Some(values),
            _ => None,
        }
    }

    /// Compact, single-line JSON. Invalid manually constructed numbers become null.
    pub fn stringify(&self) -> String {
        let mut out = String::new();
        let mut stack = Vec::new();
        self.write_value(&mut out, &mut stack);
        while let Some(frame) = stack.last_mut() {
            let (item, close) = match frame {
                Frame::Array(items) => (items.next().map(|(i, v)| (i, None, v)), ']'),
                Frame::Object(items) => (items.next().map(|(i, (k, v))| (i, Some(k), v)), '}'),
            };
            let Some((i, key, child)) = item else {
                out.push(close);
                stack.pop();
                continue;
            };
            if i != 0 {
                out.push(',');
            }
            if let Some(k) = key {
                quote(&mut out, k);
                out.push(':');
            }
            child.write_value(&mut out, &mut stack);
        }
        out
    }

    fn write_value<'a>(&'a self, out: &mut String, stack: &mut Vec<Frame<'a>>) {
        match self {
            Self::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Self::Str(s) => quote(out, s),
            // Callers can construct Num directly. Never copy unchecked text into JSON.
            Self::Num(n) if number_len(n) == Some(n.len()) => out.push_str(n),
            Self::Null | Self::Num(_) => out.push_str("null"),
            Self::Array(items) => {
                out.push('[');
                stack.push(Frame::Array(items.iter().enumerate()));
            }
            Self::Object(map) => {
                out.push('{');
                stack.push(Frame::Object(map.iter().enumerate()));
            }
        }
    }
}

fn quote(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            _ => out.push(c),
        }
    }
    out.push('"');
}

// Scan the JSON grammar without rounding large integers or normalizing exponents.
fn number_len(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let digits = |start: usize| {
        let mut i = start;
        while matches!(b.get(i), Some(b'0'..=b'9')) {
            i += 1;
        }
        (i > start).then_some(i)
    };
    let mut i = usize::from(b.first() == Some(&b'-'));
    if b.get(i) == Some(&b'0') {
        i += 1;
    } else {
        i = digits(i)?;
    }
    if b.get(i) == Some(&b'.') {
        i = digits(i + 1)?;
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(b.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        i = digits(i)?;
    }
    Some(i)
}

fn hex_quad(chars: &mut Chars<'_>) -> Result<u32> {
    let mut code = 0;
    for _ in 0..4 {
        let digit = chars.next().and_then(|c| c.to_digit(16)).ok_or("invalid")?;
        code = (code << 4) | digit;
    }
    Ok(code)
}

fn escape(chars: &mut Chars<'_>) -> Result<char> {
    match chars.next().ok_or("invalid")? {
        c @ ('"' | '\\' | '/') => Ok(c),
        'b' => Ok('\x08'),
        'f' => Ok('\x0c'),
        'n' => Ok('\n'),
        'r' => Ok('\r'),
        't' => Ok('\t'),
        'u' => {
            let mut code = hex_quad(chars)?;
            if (0xd800..=0xdbff).contains(&code) {
                if chars.next() != Some('\\') || chars.next() != Some('u') {
                    return Err("invalid");
                }
                let low = hex_quad(chars)?;
                if !(0xdc00..=0xdfff).contains(&low) {
                    return Err("invalid");
                }
                code = 0x10000 + ((code - 0xd800) << 10) + (low - 0xdc00);
            }
            char::from_u32(code).ok_or("invalid")
        }
        _ => Err("invalid"),
    }
}

/// Parse one complete document. The value budget includes the root and every
/// nested value, and the depth budget counts simultaneously open containers.
pub fn parse(input: &str) -> Result<Value> {
    if input.len() > MAX_BYTES {
        return Err("range");
    }
    let mut parser = Parser {
        rest: input,
        remaining: MAX_VALUES,
    };
    let value = parser.value(0)?;
    parser.whitespace();
    if !parser.rest.is_empty() {
        return Err("invalid");
    }
    Ok(value)
}

struct Parser<'a> {
    rest: &'a str,
    remaining: usize,
}

impl Parser<'_> {
    fn whitespace(&mut self) {
        self.rest = self.rest.trim_start_matches([' ', '\t', '\r', '\n']);
    }

    fn take(&mut self, token: &str) -> bool {
        if let Some(rest) = self.rest.strip_prefix(token) {
            self.rest = rest;
            true
        } else {
            false
        }
    }

    fn value(&mut self, depth: usize) -> Result<Value> {
        self.remaining = self.remaining.checked_sub(1).ok_or("range")?;
        self.whitespace();
        match self.rest.as_bytes().first().copied() {
            Some(b'n') if self.take("null") => Ok(Value::Null),
            Some(b't') if self.take("true") => Ok(Value::Bool(true)),
            Some(b'f') if self.take("false") => Ok(Value::Bool(false)),
            Some(b'"') => self.string().map(Value::Str),
            Some(b'[' | b'{') if depth >= MAX_DEPTH => Err("range"),
            Some(b'[') => self.array(depth + 1),
            Some(b'{') => self.map(depth + 1),
            Some(b'-' | b'0'..=b'9') => {
                let len = number_len(self.rest).ok_or("invalid")?;
                let (num, rest) = self.rest.split_at(len);
                self.rest = rest;
                Ok(Value::Num(num.to_owned()))
            }
            _ => Err("invalid"),
        }
    }

    fn string(&mut self) -> Result<String> {
        let mut rest = self.rest.strip_prefix('"').ok_or("invalid")?;
        let mut s = String::new();
        loop {
            // All delimiters are ASCII, so each split is on a UTF-8 boundary.
            let end = rest
                .bytes()
                .position(|b| matches!(b, 0..=31 | b'"' | b'\\'))
                .ok_or("invalid")?;
            s.push_str(&rest[..end]);
            let mut chars = rest[end..].chars();
            match chars.next() {
                Some('"') => {
                    self.rest = chars.as_str();
                    return Ok(s);
                }
                Some('\\') => s.push(escape(&mut chars)?),
                _ => return Err("invalid"),
            }
            rest = chars.as_str();
        }
    }

    fn array(&mut self, depth: usize) -> Result<Value> {
        self.take("[");
        self.whitespace();
        let mut items = Vec::new();
        if !self.take("]") {
            loop {
                items.push(self.value(depth)?);
                self.whitespace();
                if self.take("]") {
                    break;
                }
                if !self.take(",") {
                    return Err("invalid");
                }
            }
        }
        Ok(Value::Array(items))
    }

    fn map(&mut self, depth: usize) -> Result<Value> {
        self.take("{");
        self.whitespace();
        let mut map = BTreeMap::new();
        if !self.take("}") {
            loop {
                let key = self.string()?;
                self.whitespace();
                if !self.take(":") {
                    return Err("invalid");
                }
                if map.insert(key, self.value(depth)?).is_some() {
                    return Err("invalid");
                }
                self.whitespace();
                if self.take("}") {
                    break;
                }
                if !self.take(",") {
                    return Err("invalid");
                }
                self.whitespace();
            }
        }
        Ok(Value::Object(map))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_values_and_sorted_objects() {
        let v = parse(" \r\n{ \"z\": [null, true, false, {}, []],\t\"a\" : \"α\" }\n").unwrap();
        assert_eq!(v.get("a").and_then(Value::as_str), Some("α"));
        let items = v.get("z").unwrap().as_array().unwrap();
        assert_eq!(items[0], Value::Null);
        assert_eq!(items[1].as_bool(), Some(true));
        assert_eq!(items[2], Value::from(false));
        assert_eq!(items[3], object([]));
        assert_eq!(items[4].as_array(), Some(&[][..]));
        assert_eq!(v.get("missing"), None);
        assert_eq!(items[1].get("a"), None);
        assert_eq!(v.as_bool(), None);
        assert_eq!(v.as_str(), None);
        assert_eq!(v.as_array(), None);
        assert_eq!(v.stringify(), r#"{"a":"α","z":[null,true,false,{},[]]}"#);
        assert_eq!(parse(&v.stringify()).unwrap(), v);
        let numbers = object([
            ("c", Value::from(7usize)),
            ("a", Value::from(42u32)),
            ("b", Value::from(1.25f64)),
        ]);
        assert_eq!(numbers.stringify(), r#"{"a":42,"b":1.25,"c":7}"#);
    }

    #[test]
    fn escaped_scalars_and_surrogate_pairs() {
        let s = parse(r#""\"\\\/\b\f\n\r\t\u0000\u03bc\uD83D\ude80☃\ud800\udc00\uDBFF\uDFFF""#)
            .unwrap();
        assert_eq!(
            s.as_str(),
            Some("\"\\/\x08\x0c\n\r\t\0μ🚀☃\u{10000}\u{10ffff}")
        );
        assert_eq!(parse(&s.stringify()).unwrap(), s);
        for bad in [
            r#""\u""#,
            r#""\u123""#,
            r#""\u00g0""#,
            r#""\uD800""#,
            r#""\udfff""#,
            r#""\ud800x""#,
            r#""\uD800\uD800""#,
            r#""\ud800\u0041""#,
            r#""\uDC00\uD800""#,
            r#""\x00""#,
            r#""\v""#,
            r#""\UFFFF""#,
            "\"a\\",
            "\"\n\"",
            "\"\0\"",
        ] {
            assert_eq!(parse(bad), Err("invalid"));
        }
    }

    #[test]
    fn keys_and_values_stay_on_one_line() {
        let text: String = ('\0'..='\x1f')
            .chain('\x7f'..='\u{9f}')
            .chain("\u{2028}\u{2029}\"\\終".chars())
            .collect();
        let v = object([(&text, Value::from(text.clone()))]);
        let json = v.stringify();
        assert!(!json
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')));
        assert_eq!(parse(&json).unwrap(), v);
        assert_eq!(Value::from("\n\r\t\"\\").stringify(), r#""\n\r\t\"\\""#);
    }

    #[test]
    fn number_grammar_and_integer_limits() {
        for s in [
            "0",
            "-0",
            "-12.3000",
            "0.1e-2",
            "1E+03",
            "1e9999",
            "18446744073709551616",
        ] {
            assert_eq!(parse(s).unwrap().stringify(), s);
        }
        assert_eq!(parse("0").unwrap().as_u64(), Some(0));
        assert_eq!(
            parse("18446744073709551615").unwrap(),
            Value::from(u64::MAX)
        );
        assert_eq!(Value::from(u64::MAX).as_u64(), Some(u64::MAX));
        for s in ["-1", "1.0", "1e1", "18446744073709551616", r#""1""#] {
            assert_eq!(parse(s).unwrap().as_u64(), None);
        }
        for s in [
            "", "-", "+1", "01", "-01", ".5", "1.", "1.e2", "1e", "1e-", "2e++3", "0x1", "NaN",
            "Infinity", "0,\ntrue",
        ] {
            assert_eq!(parse(s), Err("invalid"));
            assert_eq!(Value::Num(s.to_owned()).stringify(), "null");
        }
        for n in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(Value::from(n), Value::Null);
        }
    }

    #[test]
    fn rejects_ambiguous_and_incomplete_documents() {
        for s in [
            " \n",
            "null null",
            "false!",
            "tru",
            "True",
            "\u{feff}[]",
            "\u{a0}0",
            "0\x0b",
            "[",
            "[1",
            "[1,]",
            "[,2]",
            "[1 2]",
            "/*x*/[]",
            "{",
            "{a:1}",
            r#"{"k" 1}"#,
            r#"{"k":}"#,
            r#"{"k":1,}"#,
            r#"{"k":1 "j":2}"#,
            r#"{"x":1,"x":2}"#,
            r#"{"x":true,"\u0078":false}"#,
            "\"unterminated",
            "1λ",
        ] {
            assert_eq!(parse(s), Err("invalid"));
        }
    }

    #[test]
    fn wrapping_a_maximum_depth_document_preserves_its_contents() {
        let nested = format!("{}true{}", "[".repeat(MAX_DEPTH), "]".repeat(MAX_DEPTH));
        let wrapped = object([("data", parse(&nested).unwrap())]);
        assert_eq!(wrapped.stringify(), format!(r#"{{"data":{nested}}}"#));
    }

    #[test]
    fn depth_and_value_budgets_include_nested_containers() {
        let nested = format!("{}0{}", "[".repeat(MAX_DEPTH), "]".repeat(MAX_DEPTH));
        assert_eq!(parse(&nested).unwrap().stringify(), nested);
        assert_eq!(parse(&format!("[{nested}]")), Err("range"));
        assert_eq!(parse(&"{\"x\":".repeat(MAX_DEPTH + 1)), Err("range"));
        let many = format!("[{}null]", "null,".repeat(MAX_VALUES - 2));
        assert_eq!(
            parse(&many).unwrap().as_array().unwrap().len(),
            MAX_VALUES - 1
        );
        assert_eq!(parse(&format!("[{many}]")), Err("range"));
    }

    #[test]
    fn byte_budget_includes_whitespace() {
        let mut s = " ".repeat(MAX_BYTES - 1);
        s.push('0');
        assert_eq!(parse(&s), Ok(Value::from(0u32)));
        s.push(' ');
        assert_eq!(parse(&s), Err("range"));
    }
}

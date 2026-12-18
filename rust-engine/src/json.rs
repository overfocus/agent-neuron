// A closed JSON value with parser and writer, standard library only. The parser
// takes the grammar of RFC 8259 and nothing else, within the limits that
// rust-engine/README.md names.
//
// The engine reads network files, fixture files and protocol lines as JSON and
// writes events as JSON. Amounts in budgets are integers the JSON readers hold
// exactly (whole numbers up to 2^53 - 1), so numbers keep an integer form when
// the text has one.
use std::fmt::Write as _;

/// The most arrays and objects, in any combination, that one JSON value nests.
/// The bound keeps parsing and dropping an accepted value within the stack.
const MAX_DEPTH: usize = 128;

/// A JSON number's floating-point form. Its private field makes non-finite
/// values unrepresentable in `Value`, so every writer emits valid JSON.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FiniteFloat(f64);

impl FiniteFloat {
    pub fn new(v: f64) -> Option<Self> {
        v.is_finite().then_some(Self(v))
    }

    pub fn get(self) -> f64 {
        self.0
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(FiniteFloat),
    Str(String),
    Arr(Vec<Value>),
    Obj(Vec<(String, Value)>),
}

impl Value {
    pub fn float(v: f64) -> Option<Self> {
        FiniteFloat::new(v).map(Value::Float)
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Obj(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn has(&self, key: &str) -> bool {
        self.get(key).is_some()
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }
    pub fn as_i64(&self) -> Option<i64> {
        // A JSON integer: an exact integer, however written. 3.0 counts
        // (a schema "integer" admits it); 3.5 does not.
        match self {
            Value::Int(i) => Some(*i),
            Value::Float(f) if f.get().fract() == 0.0 => Some(f.get() as i64),
            _ => None,
        }
    }
    pub fn as_u64(&self) -> Option<u64> {
        self.as_i64().and_then(|i| u64::try_from(i).ok())
    }
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }
    pub fn as_arr(&self) -> Option<&[Value]> {
        match self {
            Value::Arr(items) => Some(items),
            _ => None,
        }
    }
    pub fn is_obj(&self) -> bool {
        matches!(self, Value::Obj(_))
    }
    pub fn keys(&self) -> Vec<&str> {
        match self {
            Value::Obj(entries) => entries.iter().map(|(k, _)| k.as_str()).collect(),
            _ => Vec::new(),
        }
    }

    pub fn deep_eq(&self, other: &Value) -> bool {
        match (self, other) {
            (Value::Null, Value::Null) => true,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Int(a), Value::Int(b)) => a == b,
            (Value::Int(a), Value::Float(b)) | (Value::Float(b), Value::Int(a)) => b.get() == *a as f64,
            (Value::Float(a), Value::Float(b)) => a == b,
            (Value::Str(a), Value::Str(b)) => a == b,
            (Value::Arr(a), Value::Arr(b)) => a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.deep_eq(y)),
            (Value::Obj(a), Value::Obj(b)) => {
                a.len() == b.len() && a.iter().all(|(k, v)| b.iter().any(|(k2, v2)| k == k2 && v.deep_eq(v2)))
            }
            _ => false,
        }
    }

    /// Does `self` (an event) carry every field of `subset` with an equal value?
    pub fn covers(&self, subset: &Value) -> bool {
        match (self, subset) {
            (Value::Obj(a), Value::Obj(b)) => b.iter().all(|(k, v)| a.iter().any(|(k2, v2)| k == k2 && v2.deep_eq(v))),
            _ => self.deep_eq(subset),
        }
    }
}

/// The whitespace JSON allows around a value: these four and no other.
pub fn is_space(byte: &u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r')
}

/// A line with nothing on it.
pub fn is_blank(text: &str) -> bool {
    text.as_bytes().iter().all(is_space)
}

/// Up to this many keys an object is checked for a repeated one as each key
/// is read; past it, once, sorted, when the object ends.
const SCAN_KEYS: usize = 16;

fn repeated(key: &str, at: usize) -> String {
    format!("the key {} is repeated at byte {}", write(&Value::Str(key.to_string())), at)
}

pub fn parse(text: &str) -> Result<Value, String> {
    let mut p = Parser {
        bytes: text.as_bytes(),
        pos: 0,
    };
    p.skip_ws();
    let v = p.value(0)?;
    p.skip_ws();
    if p.pos != p.bytes.len() {
        return Err(format!("trailing bytes at byte {}", p.pos));
    }
    Ok(v)
}

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn skip_ws(&mut self) {
        while self.bytes.get(self.pos).is_some_and(is_space) {
            self.pos += 1;
        }
    }
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }
    fn eat(&mut self, b: u8) -> Result<(), String> {
        if self.peek() == Some(b) {
            self.pos += 1;
            Ok(())
        } else {
            Err(format!("expected '{}' at byte {}", b as char, self.pos))
        }
    }
    fn literal(&mut self, word: &str, v: Value) -> Result<Value, String> {
        if self.bytes[self.pos..].starts_with(word.as_bytes()) {
            self.pos += word.len();
            Ok(v)
        } else {
            Err(format!("bad literal at byte {}", self.pos))
        }
    }
    fn value(&mut self, depth: usize) -> Result<Value, String> {
        if depth >= MAX_DEPTH && matches!(self.peek(), Some(b'{') | Some(b'[')) {
            return Err(format!("nesting limit of {MAX_DEPTH} exceeded at byte {}", self.pos));
        }
        match self.peek() {
            Some(b'{') => self.object(depth),
            Some(b'[') => self.array(depth),
            Some(b'"') => Ok(Value::Str(self.string()?)),
            Some(b't') => self.literal("true", Value::Bool(true)),
            Some(b'f') => self.literal("false", Value::Bool(false)),
            Some(b'n') => self.literal("null", Value::Null),
            Some(c) if c == b'-' || c.is_ascii_digit() => self.number(),
            _ => Err(format!("unexpected byte at {}", self.pos)),
        }
    }
    fn object(&mut self, depth: usize) -> Result<Value, String> {
        self.eat(b'{')?;
        let mut entries: Vec<(String, Value)> = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(Value::Obj(entries));
        }
        // Where each key starts, for the error that names a repeated one.
        let mut starts: Vec<usize> = Vec::new();
        loop {
            self.skip_ws();
            let at = self.pos;
            let key = self.string()?;
            // A repeated name is an error (SPEC 2): RFC 8259 leaves it to the
            // reader, and readers differ (first wins, last wins), so a file or
            // a payload must mean one thing to all of them. A small object is
            // scanned as it is read; a large one is sorted once at its end.
            if entries.len() < SCAN_KEYS && entries.iter().any(|(k, _)| *k == key) {
                return Err(repeated(&key, at));
            }
            self.skip_ws();
            self.eat(b':')?;
            self.skip_ws();
            let v = self.value(depth + 1)?;
            entries.push((key, v));
            starts.push(at);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    if entries.len() > SCAN_KEYS {
                        let mut order: Vec<usize> = (0..entries.len()).collect();
                        order.sort_unstable_by(|&a, &b| entries[a].0.cmp(&entries[b].0).then(a.cmp(&b)));
                        if let Some(w) = order.windows(2).find(|w| entries[w[0]].0 == entries[w[1]].0) {
                            return Err(repeated(&entries[w[1]].0, starts[w[1]]));
                        }
                    }
                    return Ok(Value::Obj(entries));
                }
                _ => return Err(format!("expected ',' or '}}' at byte {}", self.pos)),
            }
        }
    }
    fn array(&mut self, depth: usize) -> Result<Value, String> {
        self.eat(b'[')?;
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(Value::Arr(items));
        }
        loop {
            self.skip_ws();
            items.push(self.value(depth + 1)?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(Value::Arr(items));
                }
                _ => return Err(format!("expected ',' or ']' at byte {}", self.pos)),
            }
        }
    }
    fn string(&mut self) -> Result<String, String> {
        self.eat(b'"')?;
        let mut out = String::new();
        loop {
            let c = self.peek().ok_or_else(|| "unterminated string".to_string())?;
            self.pos += 1;
            match c {
                b'"' => return Ok(out),
                b'\\' => {
                    let e = self.peek().ok_or_else(|| "unterminated escape".to_string())?;
                    self.pos += 1;
                    match e {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let hi = self.hex4()?;
                            let ch = if (0xd800..0xdc00).contains(&hi) {
                                // A surrogate pair: expect \uDC00-\uDFFF next.
                                if self.peek() != Some(b'\\') {
                                    return Err("lone high surrogate".into());
                                }
                                self.pos += 1;
                                self.eat(b'u')?;
                                let lo = self.hex4()?;
                                if !(0xdc00..0xe000).contains(&lo) {
                                    return Err("bad low surrogate".into());
                                }
                                let c = 0x10000 + ((hi - 0xd800) << 10) + (lo - 0xdc00);
                                char::from_u32(c).ok_or("bad surrogate pair")?
                            } else if (0xdc00..0xe000).contains(&hi) {
                                return Err("lone low surrogate".into());
                            } else {
                                char::from_u32(hi).ok_or("bad \\u escape")?
                            };
                            out.push(ch);
                        }
                        _ => return Err(format!("bad escape \\{}", e as char)),
                    }
                }
                0x00..=0x1f => {
                    return Err(format!(
                        "a control character in a string at byte {} (write it as \\u{:04x})",
                        self.pos - 1,
                        c
                    ))
                }
                _ => {
                    // Collect the raw UTF-8 sequence starting at c.
                    let start = self.pos - 1;
                    let len = utf8_len(c);
                    self.pos = start + len;
                    if self.pos > self.bytes.len() {
                        return Err("truncated UTF-8".into());
                    }
                    let piece = std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|_| "bad UTF-8".to_string())?;
                    out.push_str(piece);
                }
            }
        }
    }
    fn hex4(&mut self) -> Result<u32, String> {
        if self.pos + 4 > self.bytes.len() {
            return Err("short \\u escape".into());
        }
        let s = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4]).map_err(|_| "bad \\u".to_string())?;
        // `from_str_radix` would take a sign as well.
        if !s.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("bad \\u".into());
        }
        let v = u32::from_str_radix(s, 16).map_err(|_| "bad \\u".to_string())?;
        self.pos += 4;
        Ok(v)
    }
    /// One digit or more.
    fn digits(&mut self) -> Result<(), String> {
        let start = self.pos;
        while matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
            self.pos += 1;
        }
        if self.pos == start {
            return Err(format!("expected a digit at byte {}", start));
        }
        Ok(())
    }
    fn number(&mut self) -> Result<Value, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        let whole = self.pos;
        self.digits()?;
        if self.bytes[whole] == b'0' && self.pos > whole + 1 {
            return Err(format!("a number with a leading zero at byte {}", start));
        }
        let mut is_float = false;
        if self.peek() == Some(b'.') {
            is_float = true;
            self.pos += 1;
            self.digits()?;
        }
        if matches!(self.peek(), Some(b'e') | Some(b'E')) {
            is_float = true;
            self.pos += 1;
            if matches!(self.peek(), Some(b'+') | Some(b'-')) {
                self.pos += 1;
            }
            self.digits()?;
        }
        let text = std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|_| "bad number".to_string())?;
        if !is_float {
            if let Ok(i) = text.parse::<i64>() {
                return Ok(Value::Int(i));
            }
        }
        let value = text.parse::<f64>().map_err(|_| format!("bad number {}", text))?;
        Value::float(value).ok_or_else(|| format!("number {} is outside the finite range at byte {}", text, start))
    }
}

fn utf8_len(first: u8) -> usize {
    match first {
        0x00..=0x7f => 1,
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        _ => 4,
    }
}

/// Compact JSON, in the form the fixtures and traces use: no spaces, keys in
/// insertion order (they were parsed in document order, so this reproduces a
/// file's order). Only for printing differences; comparison never stringifies.
pub fn write(v: &Value) -> String {
    let mut out = String::new();
    write_into(v, &mut out);
    out
}

/// Is `write(v)` surely at most `limit` bytes? Worked out without writing
/// it: exact for everything but a float, which counts as 40 bytes when it is
/// 0 or of a size from 1e-5 to 1e16 (its whole decimal is shorter) and is
/// not vouched for otherwise. False means "maybe not", never "no".
pub fn fits_in(v: &Value, limit: usize) -> bool {
    fn add(v: &Value, room: &mut usize) -> bool {
        let take = |room: &mut usize, n: usize| -> bool {
            if n > *room {
                false
            } else {
                *room -= n;
                true
            }
        };
        match v {
            Value::Null => take(room, 4),
            Value::Bool(_) => take(room, 5),
            Value::Int(_) => take(room, 20),
            Value::Float(f) => {
                let a = f.get().abs();
                (a == 0.0 || (1e-5..1e16).contains(&a)) && take(room, 40)
            }
            Value::Str(s) => take(room, str_len(s)),
            Value::Arr(items) => take(room, 1 + items.len().max(1)) && items.iter().all(|i| add(i, room)),
            Value::Obj(entries) => {
                take(room, 1 + entries.len().max(1)) && entries.iter().all(|(k, v)| take(room, str_len(k) + 1) && add(v, room))
            }
        }
    }
    let mut room = limit;
    add(v, &mut room)
}

/// The bytes `write_str` writes for `s`, quotes included.
fn str_len(s: &str) -> usize {
    2 + s
        .bytes()
        .map(|b| match b {
            b'"' | b'\\' | b'\n' | b'\r' | b'\t' | 0x08 | 0x0c => 2,
            b if b < 0x20 => 6,
            _ => 1,
        })
        .sum::<usize>()
}

/// The start of `v`'s text: all of it, or, once it passes `limit` bytes,
/// what was written by then (stopping between items, so it is always the
/// start of `write(v)`). True when it is all of it. The trace's preview of a
/// long payload needs only its start (engine `PVal::shaped`).
pub fn write_upto(v: &Value, limit: usize) -> (String, bool) {
    let mut out = String::new();
    let whole = write_into_upto(v, &mut out, limit);
    (out, whole)
}

fn write_into_upto(v: &Value, out: &mut String, limit: usize) -> bool {
    match v {
        Value::Arr(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if out.len() > limit {
                    return false;
                }
                if i > 0 {
                    out.push(',');
                }
                if !write_into_upto(item, out, limit) {
                    return false;
                }
            }
            out.push(']');
            true
        }
        Value::Obj(entries) => {
            out.push('{');
            for (i, (k, v)) in entries.iter().enumerate() {
                if out.len() > limit {
                    return false;
                }
                if i > 0 {
                    out.push(',');
                }
                write_str(k, out);
                out.push(':');
                if !write_into_upto(v, out, limit) {
                    return false;
                }
            }
            out.push('}');
            true
        }
        other => {
            write_into(other, out);
            true
        }
    }
}

fn write_into(v: &Value, out: &mut String) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Int(i) => {
            let _ = write!(out, "{}", i);
        }
        Value::Float(f) => {
            let _ = write!(out, "{}", f.get());
        }
        Value::Str(s) => write_str(s, out),
        Value::Arr(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_into(item, out);
            }
            out.push(']');
        }
        Value::Obj(entries) => {
            out.push('{');
            for (i, (k, v)) in entries.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_str(k, out);
                out.push(':');
                write_into(v, out);
            }
            out.push('}');
        }
    }
}

fn write_str(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// A helper for building objects: the engine writes events in a fixed field
/// order, which is also the order the fixtures write them.
pub struct Obj(pub Vec<(String, Value)>);

impl Obj {
    pub fn new() -> Self {
        Obj(Vec::new())
    }
    pub fn set(mut self, key: &str, v: Value) -> Self {
        self.0.push((key.to_string(), v));
        self
    }
    pub fn set_if(self, key: &str, v: Option<Value>) -> Self {
        match v {
            Some(v) => self.set(key, v),
            None => self,
        }
    }
    pub fn int(self, key: &str, v: i64) -> Self {
        self.set(key, Value::Int(v))
    }
    pub fn str(self, key: &str, v: impl Into<String>) -> Self {
        self.set(key, Value::Str(v.into()))
    }
    pub fn build(self) -> Value {
        Value::Obj(self.0)
    }
}

impl Default for Obj {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_repeated_key_is_not_json_in_a_small_object_or_a_large_one() {
        assert_eq!(
            parse(r#"{"a":1,"b":2,"a":3}"#).unwrap_err(),
            r#"the key "a" is repeated at byte 13"#
        );
        assert!(parse(r#"{"x":{"v":1,"v":1}}"#).unwrap_err().contains(r#"the key "v" is repeated"#));
        // The same name written two ways is one name.
        assert!(parse(r#"{"a":1,"\u0061":2}"#).unwrap_err().contains("repeated"));
        for n in [15usize, 16, 17, 40] {
            let keys: Vec<String> = (0..n).map(|i| format!("\"k{i}\":{i}")).collect();
            let fine = format!("{{{}}}", keys.join(","));
            assert!(parse(&fine).is_ok(), "{n} distinct keys");
            for at in [0, n / 2, n - 1] {
                let twice = format!("{{{},\"k{at}\":0}}", keys.join(","));
                let err = parse(&twice).unwrap_err();
                assert!(
                    err.starts_with(&format!("the key \"k{at}\" is repeated at byte ")),
                    "{n} keys, k{at}: {err}"
                );
                let byte: usize = err.rsplit(' ').next().unwrap().parse().unwrap();
                assert_eq!(
                    &twice[byte..byte + 3 + at.to_string().len()],
                    format!("\"k{at}\"").as_str(),
                    "{n} keys, k{at}"
                );
            }
        }
    }

    #[test]
    fn write_upto_is_the_start_of_the_text_and_whole_when_it_fits() {
        let v = parse(r#"{"a":[1,2.5,"x\ny",{"b":null,"c":[true,false]}],"d":"\u00e9\u00e9\u00e9","e":[[],[[]],{}]}"#).unwrap();
        let full = write(&v);
        for limit in 0..full.len() + 4 {
            let (text, whole) = write_upto(&v, limit);
            assert!(full.starts_with(&text), "limit {limit}: {text} is not the start of {full}");
            assert_eq!(whole, text == full, "limit {limit}");
            if !whole {
                assert!(text.len() > limit, "limit {limit}: stopped at {} bytes", text.len());
            }
        }
        assert_eq!(write_upto(&v, full.len()), (full.clone(), true));
        assert_eq!(write_upto(&Value::Int(7), 0), ("7".into(), true));
    }

    #[test]
    fn fits_in_never_vouches_for_a_text_that_is_longer() {
        let texts = [
            r#"{"a":[1,2.5,"x\ny\u0001\"q\\",{"b":null,"c":[true,false]}],"d":"\u00e9\u00e9","e":[[],[[]],{}]}"#,
            r#"[0.0,-0.0,1e-5,9.999e15,-123.456,0.1,1e300,1e-300,-1.7976931348623157e308]"#,
            r#""\u0000\u001f\t""#,
            r#"[[],{},"",0]"#,
        ];
        for t in texts {
            let v = parse(t).unwrap();
            let len = write(&v).len();
            for limit in 0..len + 400 {
                if fits_in(&v, limit) {
                    assert!(len <= limit, "{t}: vouched for {limit} bytes, is {len}");
                }
            }
        }
        // It vouches for ordinary values with room to spare.
        assert!(fits_in(&parse(r#"{"t":12,"me":[1.5,2.25,10]}"#).unwrap(), 2000));
    }
    use super::{fits_in, parse, write, write_upto, Value};

    fn nested(depth: usize, containers: &[(&str, &str)]) -> String {
        let mut text = String::new();
        for i in 0..depth {
            text.push_str(containers[i % containers.len()].0);
        }
        text.push_str("null");
        for i in (0..depth).rev() {
            text.push_str(containers[i % containers.len()].1);
        }
        text
    }

    #[test]
    fn nesting_limit_accepts_the_boundary_and_rejects_one_deeper() {
        for containers in [&[("[", "]")][..], &[("{\"key\":", "}")][..], &[("[", "]"), ("{\"key\":", "}")][..]] {
            assert!(parse(&nested(128, containers)).is_ok());
            let deep = nested(129, containers);
            let first = parse(&deep).unwrap_err();
            assert!(first.contains("nesting limit of 128 exceeded"), "{first}");
            assert_eq!(parse(&deep).unwrap_err(), first, "the same input has the same error");
        }
    }

    #[test]
    fn numbers_outside_the_finite_range_are_useful_errors() {
        for text in ["1e400", "-1e400", "1.7976931348623159e308"] {
            let error = parse(text).unwrap_err();
            assert!(
                error.contains(text) && error.contains("finite") && error.contains("byte 0"),
                "{error}"
            );
        }
    }

    /// Only the grammar of RFC 8259 is JSON (#41).
    #[test]
    fn what_is_not_json_is_refused() {
        let numbers = [
            "01",
            "-01",
            "00",
            "1.",
            "-1.",
            "1.e5",
            ".1",
            "-.1",
            "-",
            "+1",
            "1e",
            "1e+",
            "1.5e-",
            "0x10",
            "1_000",
            "NaN",
            "Infinity",
            "-Infinity",
        ];
        let strings = [
            "\"a\nb\"",
            "\"a\tb\"",
            "\"\u{0}\"",
            "\"\u{1f}\"",
            "{\"a\tb\":1}",
            r#""\u+041""#,
            r#""\u 041""#,
            r#""\x41""#,
        ];
        let accepted: Vec<&str> = numbers.into_iter().chain(strings).filter(|text| parse(text).is_ok()).collect();
        assert!(accepted.is_empty(), "accepted: {accepted:?}");
    }

    #[test]
    fn what_is_json_is_still_read() {
        for (text, as_written) in [
            ("0", "0"),
            ("-0", "0"),
            ("10", "10"),
            ("0.5", "0.5"),
            ("-0.10", "-0.1"),
            ("0e0", "0"),
            ("1E+2", "100"),
            ("1.50e-1", "0.15"),
            ("\"\u{7f}é😀\"", "\"\u{7f}é😀\""),
            (r#""Aé\n\t\u0000""#, r#""Aé\n\t\u0000""#),
            (" [ 1 ,\t2\r\n] ", "[1,2]"),
            (r#""\u00E9\uD83D\ude00""#, "\"é😀\""),
        ] {
            assert_eq!(parse(text).map(|value| super::write(&value)).as_deref(), Ok(as_written), "{text}");
        }
    }

    #[test]
    fn a_value_cannot_hold_a_non_finite_float() {
        for value in [f64::INFINITY, f64::NEG_INFINITY, f64::NAN] {
            assert!(super::Value::float(value).is_none());
        }
        assert!(super::Value::float(f64::MAX).is_some());
    }

    #[test]
    fn finite_number_boundaries_still_parse() {
        for text in ["1.7976931348623157e308", "-1.7976931348623157e308", "5e-324", "1e-400", "0"] {
            let value = parse(text).unwrap_or_else(|error| panic!("{text}: {error}"));
            assert!(super::parse(&super::write(&value)).is_ok(), "{text} writes valid JSON");
        }
    }
}

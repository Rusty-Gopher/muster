//! A small JSON reader and writer, enough to edit Claude Code's settings file.

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    /// Kept as written so numbers are not changed by a round trip.
    Number(String),
    Str(String),
    Array(Vec<Value>),
    Object(Vec<(String, Value)>),
}

const MAX_DEPTH: usize = 64;

struct Parser<'a> {
    s: &'a [u8],
    at: usize,
}

impl Parser<'_> {
    fn fail<T>(&self, what: &str) -> Result<T, String> {
        let line = self.s[..self.at.min(self.s.len())]
            .iter()
            .filter(|b| **b == b'\n')
            .count()
            + 1;
        Err(format!("line {line}: {what}"))
    }

    fn space(&mut self) {
        while self.s.get(self.at).is_some_and(|b| b" \t\r\n".contains(b)) {
            self.at += 1;
        }
    }

    fn eat(&mut self, word: &[u8]) -> bool {
        let hit = self.s[self.at..].starts_with(word);
        if hit {
            self.at += word.len();
        }
        hit
    }

    fn hex4(&mut self) -> Result<u32, String> {
        let digits = self
            .s
            .get(self.at..self.at + 4)
            .and_then(|d| std::str::from_utf8(d).ok())
            .and_then(|d| u32::from_str_radix(d, 16).ok());
        match digits {
            Some(v) => {
                self.at += 4;
                Ok(v)
            }
            None => self.fail("bad \\u escape"),
        }
    }

    fn string(&mut self) -> Result<String, String> {
        self.at += 1;
        let mut out = Vec::new();
        loop {
            match self.s.get(self.at).copied() {
                None => return self.fail("unfinished string"),
                Some(b'"') => {
                    self.at += 1;
                    return String::from_utf8(out).or_else(|_| self.fail("string is not UTF-8"));
                }
                Some(b'\\') => {
                    self.at += 2;
                    let ch = match self.s.get(self.at - 1).copied() {
                        Some(b'n') => '\n',
                        Some(b't') => '\t',
                        Some(b'r') => '\r',
                        Some(b'b') => '\u{8}',
                        Some(b'f') => '\u{c}',
                        Some(c @ (b'"' | b'\\' | b'/')) => c as char,
                        Some(b'u') => {
                            let mut code = self.hex4()?;
                            if (0xd800..0xdc00).contains(&code) {
                                let low = if self.eat(b"\\u") { self.hex4()? } else { 0 };
                                if !(0xdc00..0xe000).contains(&low) {
                                    return self.fail("bad surrogate pair");
                                }
                                code = 0x10000 + ((code - 0xd800) << 10) + (low - 0xdc00);
                            }
                            match char::from_u32(code) {
                                Some(c) => c,
                                None => return self.fail("bad \\u escape"),
                            }
                        }
                        _ => return self.fail("bad escape"),
                    };
                    out.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes());
                }
                Some(c) if c < 0x20 => return self.fail("control character in string"),
                Some(c) => {
                    out.push(c);
                    self.at += 1;
                }
            }
        }
    }

    fn value(&mut self, depth: usize) -> Result<Value, String> {
        if depth > MAX_DEPTH {
            return self.fail("nested too deeply");
        }
        self.space();
        match self.s.get(self.at).copied() {
            Some(b'"') => Ok(Value::Str(self.string()?)),
            Some(b'{') => {
                self.at += 1;
                let mut members = Vec::new();
                loop {
                    self.space();
                    if self.eat(b"}") {
                        return Ok(Value::Object(members));
                    }
                    if !members.is_empty() && !self.eat(b",") {
                        return self.fail("expected , or }");
                    }
                    self.space();
                    if self.s.get(self.at) != Some(&b'"') {
                        return self.fail("expected a key");
                    }
                    let key = self.string()?;
                    self.space();
                    if !self.eat(b":") {
                        return self.fail("expected :");
                    }
                    members.push((key, self.value(depth + 1)?));
                }
            }
            Some(b'[') => {
                self.at += 1;
                let mut items = Vec::new();
                loop {
                    self.space();
                    if self.eat(b"]") {
                        return Ok(Value::Array(items));
                    }
                    if !items.is_empty() && !self.eat(b",") {
                        return self.fail("expected , or ]");
                    }
                    items.push(self.value(depth + 1)?);
                }
            }
            Some(b't') if self.eat(b"true") => Ok(Value::Bool(true)),
            Some(b'f') if self.eat(b"false") => Ok(Value::Bool(false)),
            Some(b'n') if self.eat(b"null") => Ok(Value::Null),
            Some(c) if c == b'-' || c.is_ascii_digit() => {
                let start = self.at;
                while self
                    .s
                    .get(self.at)
                    .is_some_and(|b| b.is_ascii_digit() || b"+-.eE".contains(b))
                {
                    self.at += 1;
                }
                Ok(Value::Number(
                    String::from_utf8_lossy(&self.s[start..self.at]).into_owned(),
                ))
            }
            _ => self.fail("unexpected character"),
        }
    }
}

pub fn parse(text: &str) -> Result<Value, String> {
    let mut p = Parser {
        s: text.as_bytes(),
        at: 0,
    };
    let v = p.value(0)?;
    p.space();
    if p.at != p.s.len() {
        return p.fail("text after the end");
    }
    Ok(v)
}

fn quote(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

fn write(v: &Value, indent: usize, out: &mut String) {
    let pad = |n: usize, out: &mut String| out.push_str(&"  ".repeat(n));
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(n),
        Value::Str(s) => quote(s, out),
        Value::Array(a) if a.is_empty() => out.push_str("[]"),
        Value::Object(o) if o.is_empty() => out.push_str("{}"),
        Value::Array(a) => {
            out.push_str("[\n");
            for (i, item) in a.iter().enumerate() {
                pad(indent + 1, out);
                write(item, indent + 1, out);
                out.push_str(if i + 1 < a.len() { ",\n" } else { "\n" });
            }
            pad(indent, out);
            out.push(']');
        }
        Value::Object(o) => {
            out.push_str("{\n");
            for (i, (k, item)) in o.iter().enumerate() {
                pad(indent + 1, out);
                quote(k, out);
                out.push_str(": ");
                write(item, indent + 1, out);
                out.push_str(if i + 1 < o.len() { ",\n" } else { "\n" });
            }
            pad(indent, out);
            out.push('}');
        }
    }
}

pub fn pretty(v: &Value) -> String {
    let mut out = String::new();
    write(v, 0, &mut out);
    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr_16_json_round_trips() {
        let text = "{\n  \"a\": [\n    1,\n    -2.5e3,\n    true,\n    null\n  ],\n  \"b\": {\n    \"c\": \"q\\\"\\\\\\n\\u0001é😀\"\n  },\n  \"d\": [],\n  \"e\": {}\n}\n";
        let v = parse(text).unwrap();
        assert_eq!(pretty(&v), text);
        assert_eq!(
            parse("\"\\ud83d\\ude00\\u00e9\\/\"").unwrap(),
            Value::Str("😀é/".into())
        );
        assert_eq!(
            parse(" {\"k\" :1 , \"k2\":[ ]} ").unwrap(),
            Value::Object(vec![
                ("k".into(), Value::Number("1".into())),
                ("k2".into(), Value::Array(vec![]))
            ])
        );
    }

    #[test]
    fn fr_16_bad_json_is_rejected_with_a_line() {
        for bad in [
            "",
            "{",
            "{\"a\"}",
            "{\"a\":1,}x",
            "[1 2]",
            "{'a':1}",
            "\"\\x\"",
            "\"\\ud800\"",
            "\"\\ud800\\ue000\"",
            "\"\\ud800\\u0000\"",
            "\"\\udc00\"",
            "nul",
            "{\"a\":1} extra",
            "\"line\nbreak\"",
            &"[".repeat(200),
        ] {
            let e = parse(bad).unwrap_err();
            assert!(e.starts_with("line "), "{bad:?}: {e}");
        }
        assert!(
            parse("{\n\"a\": 1,\n\"b\": ?\n}")
                .unwrap_err()
                .starts_with("line 3")
        );
    }
}

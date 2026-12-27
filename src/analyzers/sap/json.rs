//! A small JSON reader that keeps the line of every key and value, for manifests, bindings and
//! `.synapse-sap.json`. Errors name the line where they are found.

#[derive(Debug)]
pub struct Value {
    /// Line where the value starts.
    pub line: u32,
    /// Line where the value ends.
    pub end: u32,
    kind: Kind,
}

#[derive(Debug)]
enum Kind {
    Plain,
    Text(String),
    Items(Vec<Value>),
    Members(Vec<Member>),
}

#[derive(Debug)]
pub struct Member {
    pub key: String,
    /// Line of the key.
    pub line: u32,
    pub value: Value,
}

impl Value {
    pub fn as_str(&self) -> Option<&str> {
        match &self.kind {
            Kind::Text(text) => Some(text),
            _ => None,
        }
    }

    pub fn items(&self) -> &[Value] {
        match &self.kind {
            Kind::Items(items) => items,
            _ => &[],
        }
    }

    pub fn members(&self) -> &[Member] {
        match &self.kind {
            Kind::Members(members) => members,
            _ => &[],
        }
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.members()
            .iter()
            .find(|member| member.key == key)
            .map(|member| &member.value)
    }
}

/// Deepest nesting that is read. The parser recurses, also outside the analyzer thread.
const MAX_DEPTH: u32 = 128;

pub fn parse(text: &str) -> Result<Value, String> {
    let mut parser = Parser {
        bytes: text.as_bytes(),
        at: 0,
        line: 1,
        depth: 0,
    };
    parser.skip_space();
    let value = parser.value()?;
    parser.skip_space();
    if parser.at < parser.bytes.len() {
        return Err(parser.error("text after the document"));
    }
    Ok(value)
}

struct Parser<'a> {
    bytes: &'a [u8],
    at: usize,
    line: u32,
    depth: u32,
}

impl Parser<'_> {
    fn error(&self, message: &str) -> String {
        format!("line {}: {message}", self.line)
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.at).copied()
    }

    fn skip_space(&mut self) {
        while let Some(byte) = self.peek() {
            match byte {
                b'\n' => self.line += 1,
                b' ' | b'\t' | b'\r' => {}
                _ => break,
            }
            self.at += 1;
        }
    }

    fn value(&mut self) -> Result<Value, String> {
        let line = self.line;
        if self.depth == MAX_DEPTH {
            return Err(self.error("nested too deeply"));
        }
        self.depth += 1;
        let kind = match self.peek() {
            Some(b'{') => {
                self.at += 1;
                Kind::Members(self.members()?)
            }
            Some(b'[') => {
                self.at += 1;
                Kind::Items(self.items()?)
            }
            Some(b'"') => Kind::Text(self.text()?),
            Some(byte) if byte == b'-' || byte.is_ascii_alphanumeric() => {
                self.literal()?;
                Kind::Plain
            }
            _ => return Err(self.error("expected a value")),
        };
        self.depth -= 1;
        Ok(Value {
            line,
            end: self.line,
            kind,
        })
    }

    fn members(&mut self) -> Result<Vec<Member>, String> {
        let mut members = Vec::new();
        self.skip_space();
        if self.peek() == Some(b'}') {
            self.at += 1;
            return Ok(members);
        }
        loop {
            self.skip_space();
            let line = self.line;
            if self.peek() != Some(b'"') {
                return Err(self.error("expected a key"));
            }
            let key = self.text()?;
            self.skip_space();
            if self.peek() != Some(b':') {
                return Err(self.error("expected ':'"));
            }
            self.at += 1;
            self.skip_space();
            let value = self.value()?;
            members.push(Member { key, line, value });
            self.skip_space();
            match self.peek() {
                Some(b',') => self.at += 1,
                Some(b'}') => {
                    self.at += 1;
                    return Ok(members);
                }
                _ => return Err(self.error("expected ',' or '}'")),
            }
        }
    }

    fn items(&mut self) -> Result<Vec<Value>, String> {
        let mut items = Vec::new();
        self.skip_space();
        if self.peek() == Some(b']') {
            self.at += 1;
            return Ok(items);
        }
        loop {
            self.skip_space();
            items.push(self.value()?);
            self.skip_space();
            match self.peek() {
                Some(b',') => self.at += 1,
                Some(b']') => {
                    self.at += 1;
                    return Ok(items);
                }
                _ => return Err(self.error("expected ',' or ']'")),
            }
        }
    }

    fn literal(&mut self) -> Result<(), String> {
        let start = self.at;
        while matches!(self.peek(), Some(b) if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'+' | b'.'))
        {
            self.at += 1;
        }
        let token = std::str::from_utf8(&self.bytes[start..self.at]).unwrap_or_default();
        if matches!(token, "true" | "false" | "null") || token.parse::<f64>().is_ok() {
            Ok(())
        } else {
            Err(self.error("invalid literal"))
        }
    }

    fn text(&mut self) -> Result<String, String> {
        self.at += 1;
        let mut bytes = Vec::new();
        loop {
            match self.peek() {
                None | Some(b'\n') => return Err(self.error("unterminated string")),
                Some(b'"') => {
                    self.at += 1;
                    break;
                }
                Some(b'\\') => {
                    self.at += 1;
                    let escaped = match self.peek() {
                        Some(b'"') => b'"',
                        Some(b'\\') => b'\\',
                        Some(b'/') => b'/',
                        Some(b'n') => b'\n',
                        Some(b't') => b'\t',
                        Some(b'r') => b'\r',
                        Some(b'b') => 8,
                        Some(b'f') => 12,
                        Some(b'u') => {
                            let hex = self
                                .bytes
                                .get(self.at + 1..self.at + 5)
                                .and_then(|hex| std::str::from_utf8(hex).ok())
                                .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                                .and_then(char::from_u32)
                                .ok_or_else(|| self.error("invalid \\u escape"))?;
                            let mut buffer = [0u8; 4];
                            bytes.extend_from_slice(hex.encode_utf8(&mut buffer).as_bytes());
                            self.at += 5;
                            continue;
                        }
                        _ => return Err(self.error("invalid escape")),
                    };
                    bytes.push(escaped);
                    self.at += 1;
                }
                Some(byte) => {
                    bytes.push(byte);
                    self.at += 1;
                }
            }
        }
        String::from_utf8(bytes).map_err(|_| self.error("invalid UTF-8"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_line_of_keys_and_values() {
        let text = "{\n  \"a\": {\n    \"b\": \"x\\u00e4\"\n  },\n  \"c\": [1, true]\n}";
        let root = parse(text).unwrap();
        let a = &root.members()[0];
        assert_eq!(
            (a.key.as_str(), a.line, a.value.line, a.value.end),
            ("a", 2, 2, 4)
        );
        let b = a.value.get("b").unwrap();
        assert_eq!((b.line, b.as_str()), (3, Some("xä")));
        assert_eq!(root.get("c").unwrap().items().len(), 2);
    }

    #[test]
    fn errors_name_the_line() {
        let error = parse("{\n  \"a\": 1,\n  \"b\" 2\n}").unwrap_err();
        assert_eq!(error, "line 3: expected ':'");
        assert_eq!(
            parse("[\n\"open\n]").unwrap_err(),
            "line 2: unterminated string"
        );
        assert_eq!(parse("{\"a\": 1,}").unwrap_err(), "line 1: expected a key");
    }

    #[test]
    fn endless_nesting_is_an_error() {
        let error = parse(&"[".repeat(1_000_000)).unwrap_err();
        assert_eq!(error, "line 1: nested too deeply");
    }
}

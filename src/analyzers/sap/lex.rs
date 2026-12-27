//! Tokens shared by the readers: words, strings and punctuation with their lines. The CDS and
//! behavior lexer lives here; the ABAP lexer has its own rules in `abap.rs`.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Word,
    Str,
    Punct,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub kind: Kind,
    pub text: String,
    pub line: u32,
}

impl Token {
    pub fn word(&self, word: &str) -> bool {
        self.kind == Kind::Word && self.text.eq_ignore_ascii_case(word)
    }

    pub fn is_word(&self) -> bool {
        self.kind == Kind::Word
    }

    pub fn punct(&self, mark: &str) -> bool {
        self.kind == Kind::Punct && self.text == mark
    }

    pub fn upper(&self) -> String {
        self.text.to_uppercase()
    }
}

/// `line N: message`, the form every reader uses for errors.
pub fn fail(line: u32, message: &str) -> String {
    format!("line {line}: {message}")
}

/// Index just after the bracket that closes the one at `open`, or None when it never closes.
pub fn group_end(tokens: &[Token], open: usize) -> Option<usize> {
    let mut depth = 0i32;
    for (at, token) in tokens.iter().enumerate().skip(open) {
        if token.kind != Kind::Punct {
            continue;
        }
        match token.text.as_str() {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => {
                depth -= 1;
                if depth == 0 {
                    return Some(at + 1);
                }
            }
            _ => {}
        }
    }
    None
}

/// Tokens of CDS and behavior sources. `//`, `--` and `/* */` are comments; `'` and `"` are strings.
pub fn cds(source: &str) -> Result<Vec<Token>, String> {
    let chars: Vec<char> = source.chars().collect();
    let mut out = Vec::new();
    let (mut at, mut line) = (0usize, 1u32);
    while at < chars.len() {
        let c = chars[at];
        let next = chars.get(at + 1).copied();
        if c == '\n' {
            line += 1;
            at += 1;
        } else if c.is_whitespace() {
            at += 1;
        } else if (c == '/' || c == '-') && next == Some(c) {
            while at < chars.len() && chars[at] != '\n' {
                at += 1;
            }
        } else if c == '/' && next == Some('*') {
            let start = line;
            at += 2;
            loop {
                match chars.get(at) {
                    None => return Err(format!("line {start}: comment is not closed")),
                    Some('*') if chars.get(at + 1) == Some(&'/') => {
                        at += 2;
                        break;
                    }
                    Some('\n') => {
                        line += 1;
                        at += 1;
                    }
                    Some(_) => at += 1,
                }
            }
        } else if c == '\'' || c == '"' {
            let start = line;
            at += 1;
            let mut text = String::new();
            loop {
                match chars.get(at) {
                    None => return Err(format!("line {start}: string is not closed")),
                    Some('\\') if chars.get(at + 1).is_some_and(|c| *c != '\n') => {
                        text.push(chars[at + 1]);
                        at += 2;
                    }
                    Some(&quote) if quote == c => {
                        if chars.get(at + 1) == Some(&c) {
                            text.push(c);
                            at += 2;
                        } else {
                            at += 1;
                            break;
                        }
                    }
                    Some(&other) => {
                        if other == '\n' {
                            line += 1;
                        }
                        text.push(other);
                        at += 1;
                    }
                }
            }
            out.push(Token {
                kind: Kind::Str,
                text,
                line: start,
            });
        } else if is_word_start(c) {
            let start = at;
            while at < chars.len() && is_word_char(chars[at]) {
                at += 1;
            }
            out.push(Token {
                kind: Kind::Word,
                text: chars[start..at].iter().collect(),
                line,
            });
        } else {
            out.push(Token {
                kind: Kind::Punct,
                text: c.to_string(),
                line,
            });
            at += 1;
        }
    }
    Ok(out)
}

fn is_word_start(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '$' | '/')
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '$' | '/' | '.')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(tokens: &[Token]) -> Vec<&str> {
        tokens.iter().map(|t| t.text.as_str()).collect()
    }

    #[test]
    fn comments_are_dropped_and_lines_counted() {
        let tokens = cds("a // gone\n/* one\ntwo */ b 'c d'").unwrap();
        assert_eq!(texts(&tokens), ["a", "b", "c d"]);
        assert_eq!(tokens[1].line, 3);
        assert_eq!(tokens[2].line, 3);
    }

    #[test]
    fn names_with_namespace_and_dots_stay_whole() {
        let tokens = cds("/ACME/R_X as _C.name $projection.Id").unwrap();
        assert_eq!(
            texts(&tokens),
            ["/ACME/R_X", "as", "_C.name", "$projection.Id"]
        );
    }

    #[test]
    fn unclosed_string_is_an_error_with_its_line() {
        let error = cds("a\n'open").unwrap_err();
        assert_eq!(error, "line 2: string is not closed");
    }

    #[test]
    fn group_end_finds_the_matching_bracket() {
        let tokens = cds("( a [ b ] ) c").unwrap();
        assert_eq!(group_end(&tokens, 0), Some(6));
        assert_eq!(group_end(&tokens[..3], 0), None);
    }
}

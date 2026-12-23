use std::ops::Range;

use dbmng_database::DatabaseEngine;
use serde::{Deserialize, Serialize};

use crate::dialect::is_keyword;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TokenKind {
    Keyword,
    Identifier,
    QuotedIdentifier,
    StringLiteral,
    Number,
    Comment,
    Operator,
    Punctuation,
    Semicolon,
    Whitespace,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub range: Range<usize>,
}

impl Token {
    pub fn text<'a>(&self, sql: &'a str) -> &'a str {
        &sql[self.range.clone()]
    }

    pub fn unquoted_ident(&self, sql: &str) -> String {
        let raw = self.text(sql);
        match self.kind {
            TokenKind::QuotedIdentifier => {
                if raw.starts_with('"') && raw.ends_with('"') && raw.len() >= 2 {
                    raw[1..raw.len() - 1].replace("\"\"", "\"")
                } else if raw.starts_with('`') && raw.ends_with('`') && raw.len() >= 2 {
                    raw[1..raw.len() - 1].replace("``", "`")
                } else {
                    raw.to_string()
                }
            }
            _ => raw.to_string(),
        }
    }
}

/// Highlighting category derived from SQL tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HighlightKind {
    Keyword,
    Identifier,
    String,
    Number,
    Comment,
    Operator,
    Punctuation,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HighlightSpan {
    pub range: Range<usize>,
    pub kind: HighlightKind,
}

/// Infallible, dialect-aware SQL tokenizer.
///
/// Works reliably even on incomplete or syntactically invalid SQL while the user is typing.
pub fn tokenize(sql: &str, engine: DatabaseEngine) -> Vec<Token> {
    let bytes = sql.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut tokens = Vec::new();

    while i < len {
        let start = i;
        let b = bytes[i];

        // Whitespace
        if b.is_ascii_whitespace() {
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            tokens.push(Token {
                kind: TokenKind::Whitespace,
                range: start..i,
            });
            continue;
        }

        // Line comment: `-- ...`
        if b == b'-' && i + 1 < len && bytes[i + 1] == b'-' {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            tokens.push(Token {
                kind: TokenKind::Comment,
                range: start..i,
            });
            continue;
        }

        // MySQL / MariaDB `#` line comment
        if matches!(
            engine,
            DatabaseEngine::MySql | DatabaseEngine::MariaDb | DatabaseEngine::TiDb
        ) && b == b'#'
        {
            i += 1;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            tokens.push(Token {
                kind: TokenKind::Comment,
                range: start..i,
            });
            continue;
        }

        // Block comment: `/* ... */`
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            let mut depth = 1usize;
            while i < len && depth > 0 {
                if matches!(
                    engine,
                    DatabaseEngine::Postgres | DatabaseEngine::CockroachDb
                ) && bytes[i] == b'/'
                    && i + 1 < len
                    && bytes[i + 1] == b'*'
                {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            tokens.push(Token {
                kind: TokenKind::Comment,
                range: start..i,
            });
            continue;
        }

        // Single-quoted string literal
        if b == b'\'' {
            i += 1;
            while i < len {
                if matches!(
                    engine,
                    DatabaseEngine::MySql
                        | DatabaseEngine::MariaDb
                        | DatabaseEngine::TiDb
                        | DatabaseEngine::ClickHouse
                ) && bytes[i] == b'\\'
                    && i + 1 < len
                {
                    i += 2;
                    continue;
                }
                if bytes[i] == b'\'' {
                    i += 1;
                    if i < len && bytes[i] == b'\'' {
                        i += 1;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            tokens.push(Token {
                kind: TokenKind::StringLiteral,
                range: start..i,
            });
            continue;
        }

        // PostgreSQL dollar-quoted string: `$$...$$` or `$tag$...$tag$`
        if matches!(
            engine,
            DatabaseEngine::Postgres | DatabaseEngine::CockroachDb
        ) && b == b'$'
            && let Some(tag_end) = parse_dollar_tag(bytes, i)
        {
            let tag = &bytes[i..=tag_end];
            i = tag_end + 1;
            while i + tag.len() <= len {
                if &bytes[i..i + tag.len()] == tag {
                    i += tag.len();
                    break;
                }
                i += 1;
            }
            if i + tag.len() > len && !bytes[start..i].ends_with(tag) {
                i = len;
            }
            tokens.push(Token {
                kind: TokenKind::StringLiteral,
                range: start..i,
            });
            continue;
        }

        // Double-quoted identifier (PG) or string/identifier
        if b == b'"' {
            i += 1;
            while i < len {
                if bytes[i] == b'"' {
                    i += 1;
                    if i < len && bytes[i] == b'"' {
                        i += 1;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            tokens.push(Token {
                kind: TokenKind::QuotedIdentifier,
                range: start..i,
            });
            continue;
        }

        // Backtick-quoted identifier (MySQL)
        if b == b'`' {
            i += 1;
            while i < len {
                if bytes[i] == b'`' {
                    i += 1;
                    if i < len && bytes[i] == b'`' {
                        i += 1;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            tokens.push(Token {
                kind: TokenKind::QuotedIdentifier,
                range: start..i,
            });
            continue;
        }

        // Number literal
        if b.is_ascii_digit() {
            while i < len && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            tokens.push(Token {
                kind: TokenKind::Number,
                range: start..i,
            });
            continue;
        }

        // Identifier or keyword
        if b.is_ascii_alphabetic() || b == b'_' {
            while i < len
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'$')
            {
                i += 1;
            }
            let word = &sql[start..i];
            let kind = if is_keyword(word, engine) {
                TokenKind::Keyword
            } else {
                TokenKind::Identifier
            };
            tokens.push(Token {
                kind,
                range: start..i,
            });
            continue;
        }

        // Semicolon
        if b == b';' {
            i += 1;
            tokens.push(Token {
                kind: TokenKind::Semicolon,
                range: start..i,
            });
            continue;
        }

        // Punctuation
        if matches!(b, b'(' | b')' | b',' | b'.' | b'[' | b']') {
            i += 1;
            tokens.push(Token {
                kind: TokenKind::Punctuation,
                range: start..i,
            });
            continue;
        }

        // Operators (multi-char like ::, !=, <>, <=, >=, ->>, ->, ||)
        if matches!(
            b,
            b'=' | b'<'
                | b'>'
                | b'!'
                | b'+'
                | b'-'
                | b'*'
                | b'/'
                | b'%'
                | b'|'
                | b'&'
                | b':'
                | b'~'
                | b'^'
        ) {
            i += 1;
            if i < len
                && matches!(
                    (b, bytes[i]),
                    (b':', b':')
                        | (b'!', b'=')
                        | (b'<', b'>')
                        | (b'<', b'=')
                        | (b'>', b'=')
                        | (b'|', b'|')
                        | (b'-', b'>')
                )
            {
                i += 1;
                if b == b'-' && i < len && bytes[i] == b'>' {
                    i += 1; // ->>
                }
            }
            tokens.push(Token {
                kind: TokenKind::Operator,
                range: start..i,
            });
            continue;
        }

        // Advance past any other UTF-8 character safely
        let ch_len = sql[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
        i += ch_len;
        tokens.push(Token {
            kind: TokenKind::Punctuation,
            range: start..i,
        });
    }

    tokens
}

fn parse_dollar_tag(bytes: &[u8], start: usize) -> Option<usize> {
    if bytes[start] != b'$' {
        return None;
    }
    let mut j = start + 1;
    while j < bytes.len() {
        let c = bytes[j];
        if c == b'$' {
            return Some(j);
        }
        if !(c.is_ascii_alphanumeric() || c == b'_') {
            return None;
        }
        j += 1;
    }
    None
}

/// Produce syntax highlighting spans for a SQL buffer.
pub fn highlight(sql: &str, engine: DatabaseEngine) -> Vec<HighlightSpan> {
    tokenize(sql, engine)
        .into_iter()
        .filter_map(|t| {
            let kind = match t.kind {
                TokenKind::Keyword => HighlightKind::Keyword,
                TokenKind::Identifier | TokenKind::QuotedIdentifier => HighlightKind::Identifier,
                TokenKind::StringLiteral => HighlightKind::String,
                TokenKind::Number => HighlightKind::Number,
                TokenKind::Comment => HighlightKind::Comment,
                TokenKind::Operator => HighlightKind::Operator,
                TokenKind::Punctuation | TokenKind::Semicolon => HighlightKind::Punctuation,
                TokenKind::Whitespace => return None,
            };
            Some(HighlightSpan {
                range: t.range,
                kind,
            })
        })
        .collect()
}

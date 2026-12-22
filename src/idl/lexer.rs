use std::path::Path;

use crate::error::{CompilerError, Result, Span};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenKind {
    /// Identifier (may contain letters, digits, `_`)
    Ident(String),
    /// String literal (quoted or text block, unescaped)
    String(String),
    /// Numeric literal (kept as raw decimal/scientific string)
    Number(String),
    /// Consecutive `///` doc comment text (without leading `///` and single optional space)
    DocComment(String),
    /// `:=`
    ColonEq,
    /// `:`
    Colon,
    /// `=`
    Eq,
    /// `@`
    At,
    /// `#`
    Hash,
    /// `$`
    Dollar,
    /// `.`
    Dot,
    /// `{`
    LBrace,
    /// `}`
    RBrace,
    /// `[`
    LBracket,
    /// `]`
    RBracket,
    /// `(`
    LParen,
    /// `)`
    RParen,
    /// End of file
    Eof,
}

#[derive(Debug, Clone)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

pub fn tokenize(input: &str, path: &Path) -> Result<Vec<Token>> {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut line = 1usize;
    let mut col = 1usize;
    let mut tokens = Vec::new();

    let make_span = |l: usize, c: usize| Span {
        file: path.to_path_buf(),
        line: l,
        column: c,
    };

    while i < len {
        let b = bytes[i];

        // Skip whitespace and commas (commas are whitespace in Smithy 2.0 IDL)
        if b == b' ' || b == b'\t' || b == b'\r' || b == b',' {
            i += 1;
            col += 1;
            continue;
        }
        if b == b'\n' {
            i += 1;
            line += 1;
            col = 1;
            continue;
        }

        let start_line = line;
        let start_col = col;

        // Comments: `///` doc comments vs `//` line comments
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            if i + 2 < len && bytes[i + 2] == b'/' {
                // Doc comment line
                i += 3;
                col += 3;
                // Optional single leading space per Smithy spec
                if i < len && bytes[i] == b' ' {
                    i += 1;
                    col += 1;
                }
                let start = i;
                while i < len && bytes[i] != b'\n' && bytes[i] != b'\r' {
                    i += 1;
                    col += 1;
                }
                let text = input[start..i].to_string();
                tokens.push(Token {
                    kind: TokenKind::DocComment(text),
                    span: make_span(start_line, start_col),
                });
            } else {
                // Regular line comment
                i += 2;
                col += 2;
                while i < len && bytes[i] != b'\n' {
                    i += 1;
                    col += 1;
                }
            }
            continue;
        }

        // String literal or text block `"""..."""`
        if b == b'"' {
            if i + 2 < len && bytes[i + 1] == b'"' && bytes[i + 2] == b'"' {
                let (s, new_i, new_line, new_col) =
                    lex_text_block(input, i + 3, line, col + 3, path, start_line, start_col)?;
                i = new_i;
                line = new_line;
                col = new_col;
                tokens.push(Token {
                    kind: TokenKind::String(s),
                    span: make_span(start_line, start_col),
                });
            } else {
                let (s, new_i, new_line, new_col) =
                    lex_string(input, i + 1, line, col + 1, path, start_line, start_col)?;
                i = new_i;
                line = new_line;
                col = new_col;
                tokens.push(Token {
                    kind: TokenKind::String(s),
                    span: make_span(start_line, start_col),
                });
            }
            continue;
        }

        // Punctuation
        match b {
            b':' => {
                if i + 1 < len && bytes[i + 1] == b'=' {
                    tokens.push(Token {
                        kind: TokenKind::ColonEq,
                        span: make_span(start_line, start_col),
                    });
                    i += 2;
                    col += 2;
                } else {
                    tokens.push(Token {
                        kind: TokenKind::Colon,
                        span: make_span(start_line, start_col),
                    });
                    i += 1;
                    col += 1;
                }
                continue;
            }
            b'=' => {
                tokens.push(Token {
                    kind: TokenKind::Eq,
                    span: make_span(start_line, start_col),
                });
                i += 1;
                col += 1;
                continue;
            }
            b'@' => {
                tokens.push(Token {
                    kind: TokenKind::At,
                    span: make_span(start_line, start_col),
                });
                i += 1;
                col += 1;
                continue;
            }
            b'#' => {
                tokens.push(Token {
                    kind: TokenKind::Hash,
                    span: make_span(start_line, start_col),
                });
                i += 1;
                col += 1;
                continue;
            }
            b'$' => {
                tokens.push(Token {
                    kind: TokenKind::Dollar,
                    span: make_span(start_line, start_col),
                });
                i += 1;
                col += 1;
                continue;
            }
            b'.' => {
                tokens.push(Token {
                    kind: TokenKind::Dot,
                    span: make_span(start_line, start_col),
                });
                i += 1;
                col += 1;
                continue;
            }
            b'{' => {
                tokens.push(Token {
                    kind: TokenKind::LBrace,
                    span: make_span(start_line, start_col),
                });
                i += 1;
                col += 1;
                continue;
            }
            b'}' => {
                tokens.push(Token {
                    kind: TokenKind::RBrace,
                    span: make_span(start_line, start_col),
                });
                i += 1;
                col += 1;
                continue;
            }
            b'[' => {
                tokens.push(Token {
                    kind: TokenKind::LBracket,
                    span: make_span(start_line, start_col),
                });
                i += 1;
                col += 1;
                continue;
            }
            b']' => {
                tokens.push(Token {
                    kind: TokenKind::RBracket,
                    span: make_span(start_line, start_col),
                });
                i += 1;
                col += 1;
                continue;
            }
            b'(' => {
                tokens.push(Token {
                    kind: TokenKind::LParen,
                    span: make_span(start_line, start_col),
                });
                i += 1;
                col += 1;
                continue;
            }
            b')' => {
                tokens.push(Token {
                    kind: TokenKind::RParen,
                    span: make_span(start_line, start_col),
                });
                i += 1;
                col += 1;
                continue;
            }
            _ => {}
        }

        // Numbers: `-?[0-9]+(\.[0-9]+)?([eE][+-]?[0-9]+)?`
        if b.is_ascii_digit() || (b == b'-' && i + 1 < len && bytes[i + 1].is_ascii_digit()) {
            let start = i;
            if bytes[i] == b'-' {
                i += 1;
                col += 1;
            }
            while i < len && bytes[i].is_ascii_digit() {
                i += 1;
                col += 1;
            }
            if i < len && bytes[i] == b'.' && i + 1 < len && bytes[i + 1].is_ascii_digit() {
                i += 1;
                col += 1;
                while i < len && bytes[i].is_ascii_digit() {
                    i += 1;
                    col += 1;
                }
            }
            if i < len && (bytes[i] == b'e' || bytes[i] == b'E') {
                i += 1;
                col += 1;
                if i < len && (bytes[i] == b'+' || bytes[i] == b'-') {
                    i += 1;
                    col += 1;
                }
                let exp_start = i;
                while i < len && bytes[i].is_ascii_digit() {
                    i += 1;
                    col += 1;
                }
                if i == exp_start {
                    return Err(CompilerError::IdlSyntax {
                        span: make_span(start_line, start_col),
                        message: "expected digits in numeric exponent".to_string(),
                    });
                }
            }
            tokens.push(Token {
                kind: TokenKind::Number(input[start..i].to_string()),
                span: make_span(start_line, start_col),
            });
            continue;
        }

        // Identifiers: `[A-Za-z_][A-Za-z0-9_]*`
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
                col += 1;
            }
            tokens.push(Token {
                kind: TokenKind::Ident(input[start..i].to_string()),
                span: make_span(start_line, start_col),
            });
            continue;
        }

        let ch = input[i..].chars().next().unwrap_or('?');
        return Err(CompilerError::IdlSyntax {
            span: make_span(start_line, start_col),
            message: format!("unexpected character `{ch}`"),
        });
    }

    tokens.push(Token {
        kind: TokenKind::Eof,
        span: make_span(line, col),
    });
    Ok(tokens)
}

fn lex_string(
    input: &str,
    mut i: usize,
    mut line: usize,
    mut col: usize,
    path: &Path,
    start_line: usize,
    start_col: usize,
) -> Result<(String, usize, usize, usize)> {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut out = String::new();

    while i < len {
        let ch = input[i..].chars().next().unwrap();
        let ch_len = ch.len_utf8();
        match ch {
            '"' => {
                return Ok((out, i + 1, line, col + 1));
            }
            '\\' => {
                i += 1;
                col += 1;
                if i >= len {
                    break;
                }
                let esc = input[i..].chars().next().unwrap();
                let esc_len = esc.len_utf8();
                match esc {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    '/' => out.push('/'),
                    'b' => out.push('\u{0008}'),
                    'f' => out.push('\u{000C}'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    '\n' => {
                        line += 1;
                        col = 1;
                        i += 1;
                        continue;
                    }
                    '\r' => {
                        if i + 1 < len && bytes[i + 1] == b'\n' {
                            i += 2;
                        } else {
                            i += 1;
                        }
                        line += 1;
                        col = 1;
                        continue;
                    }
                    'u' => {
                        if i + 5 > len {
                            return Err(CompilerError::IdlSyntax {
                                span: Span {
                                    file: path.to_path_buf(),
                                    line,
                                    column: col,
                                },
                                message: "incomplete unicode escape in string".to_string(),
                            });
                        }
                        let hex = &input[i + 1..i + 5];
                        let code =
                            u32::from_str_radix(hex, 16).map_err(|_| CompilerError::IdlSyntax {
                                span: Span {
                                    file: path.to_path_buf(),
                                    line,
                                    column: col,
                                },
                                message: format!("invalid unicode escape `\\u{hex}`"),
                            })?;
                        // Handle UTF-16 surrogate pairs `\uD800..\uDBFF\uDC00..\uDFFF`
                        if (0xD800..=0xDBFF).contains(&code)
                            && i + 11 <= len
                            && bytes[i + 5] == b'\\'
                            && bytes[i + 6] == b'u'
                        {
                            let lo_hex = &input[i + 7..i + 11];
                            if let Ok(lo) = u32::from_str_radix(lo_hex, 16)
                                && (0xDC00..=0xDFFF).contains(&lo)
                            {
                                let combined = 0x10000 + ((code - 0xD800) << 10) + (lo - 0xDC00);
                                let decoded = char::from_u32(combined).unwrap_or('\u{FFFD}');
                                out.push(decoded);
                                i += 11;
                                col += 11;
                                continue;
                            }
                        }
                        let decoded = char::from_u32(code).unwrap_or('\u{FFFD}');
                        out.push(decoded);
                        i += 5;
                        col += 5;
                        continue;
                    }
                    other => {
                        return Err(CompilerError::IdlSyntax {
                            span: Span {
                                file: path.to_path_buf(),
                                line,
                                column: col,
                            },
                            message: format!("invalid escape sequence `\\{other}`"),
                        });
                    }
                }
                i += esc_len;
                col += 1;
            }
            '\n' => {
                out.push('\n');
                i += 1;
                line += 1;
                col = 1;
            }
            '\r' => {
                if i + 1 < len && bytes[i + 1] == b'\n' {
                    i += 2;
                } else {
                    i += 1;
                }
                out.push('\n');
                line += 1;
                col = 1;
            }
            _ => {
                out.push(ch);
                i += ch_len;
                col += 1;
            }
        }
    }

    Err(CompilerError::IdlSyntax {
        span: Span {
            file: path.to_path_buf(),
            line: start_line,
            column: start_col,
        },
        message: "unterminated string literal".to_string(),
    })
}

fn lex_text_block(
    input: &str,
    mut i: usize,
    mut line: usize,
    mut col: usize,
    path: &Path,
    start_line: usize,
    start_col: usize,
) -> Result<(String, usize, usize, usize)> {
    let bytes = input.as_bytes();
    let len = bytes.len();

    // Text block must start with a newline after opening `"""`
    if i < len && bytes[i] == b'\r' {
        i += 1;
    }
    if i < len && bytes[i] == b'\n' {
        i += 1;
        line += 1;
        col = 1;
    }

    let mut raw = String::new();
    while i < len {
        if bytes[i] == b'"' && i + 2 < len && bytes[i + 1] == b'"' && bytes[i + 2] == b'"' {
            i += 3;
            col += 3;
            return Ok((dedent_text_block(&raw), i, line, col));
        }
        let ch = input[i..].chars().next().unwrap();
        let ch_len = ch.len_utf8();
        if ch == '\\' && i + 1 < len {
            let next = input[i + 1..].chars().next().unwrap();
            match next {
                '\n' => {
                    i += 2;
                    line += 1;
                    col = 1;
                    continue;
                }
                '\r' => {
                    if i + 2 < len && bytes[i + 2] == b'\n' {
                        i += 3;
                    } else {
                        i += 2;
                    }
                    line += 1;
                    col = 1;
                    continue;
                }
                '"' => {
                    raw.push('"');
                    i += 2;
                    col += 2;
                    continue;
                }
                '\\' => {
                    raw.push('\\');
                    i += 2;
                    col += 2;
                    continue;
                }
                'n' => {
                    raw.push('\n');
                    i += 2;
                    col += 2;
                    continue;
                }
                't' => {
                    raw.push('\t');
                    i += 2;
                    col += 2;
                    continue;
                }
                _ => {}
            }
        }
        if ch == '\n' {
            raw.push('\n');
            i += 1;
            line += 1;
            col = 1;
        } else if ch == '\r' {
            if i + 1 < len && bytes[i + 1] == b'\n' {
                i += 2;
            } else {
                i += 1;
            }
            raw.push('\n');
            line += 1;
            col = 1;
        } else {
            raw.push(ch);
            i += ch_len;
            col += 1;
        }
    }

    Err(CompilerError::IdlSyntax {
        span: Span {
            file: path.to_path_buf(),
            line: start_line,
            column: start_col,
        },
        message: "unterminated text block `\"\"\"`".to_string(),
    })
}

fn dedent_text_block(raw: &str) -> String {
    let lines: Vec<&str> = raw.split('\n').collect();
    // Compute common leading whitespace across non-blank lines (plus closing line if present)
    let mut min_indent = usize::MAX;
    for (idx, l) in lines.iter().enumerate() {
        let trimmed = l.trim_end_matches([' ', '\t']);
        if trimmed.is_empty() && idx + 1 < lines.len() {
            continue;
        }
        let indent = l.chars().take_while(|c| *c == ' ' || *c == '\t').count();
        min_indent = min_indent.min(indent);
    }
    if min_indent == usize::MAX {
        min_indent = 0;
    }

    let mut out = Vec::with_capacity(lines.len());
    for (idx, l) in lines.iter().enumerate() {
        let stripped = if l.len() >= min_indent {
            &l[min_indent..]
        } else {
            l.trim_start_matches([' ', '\t'])
        };
        let cleaned = stripped.trim_end_matches([' ', '\t']);
        // Drop empty trailing line directly before closing `"""`
        if idx + 1 == lines.len() && cleaned.is_empty() {
            continue;
        }
        out.push(cleaned);
    }
    out.join("\n")
}

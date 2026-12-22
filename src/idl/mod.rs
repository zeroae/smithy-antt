pub mod lexer;
pub mod parser;

use std::path::Path;

use crate::ast::ParsedDocument;
use crate::error::Result;

/// Parses a Smithy IDL (v2.0 / v1.0) document from source text.
pub fn parse_idl(input: &str, path: &Path) -> Result<ParsedDocument> {
    let tokens = lexer::tokenize(input, path)?;
    parser::parse_tokens(&tokens, path)
}

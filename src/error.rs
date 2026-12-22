use std::path::PathBuf;
use thiserror::Error;

/// Source location within a Smithy file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub file: PathBuf,
    pub line: usize,
    pub column: usize,
}

impl std::fmt::Display for Span {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}:{}", self.file.display(), self.line, self.column)
    }
}

#[derive(Debug, Error)]
pub enum CompilerError {
    #[error("I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("JSON AST parse error in {path}: {message}")]
    JsonAst { path: PathBuf, message: String },

    #[error("Smithy IDL syntax error at {span}: {message}")]
    IdlSyntax { span: Span, message: String },

    #[error("invalid shape ID `{id}`: {reason}")]
    InvalidShapeId { id: String, reason: String },

    #[error("duplicate shape definition `{id}`")]
    DuplicateShape { id: String },

    #[error("unresolved shape reference `{target}` referenced from `{from}`")]
    UnresolvedTarget { from: String, target: String },

    #[error("invalid mixin `{mixin}` on shape `{shape}`: {reason}")]
    InvalidMixin {
        shape: String,
        mixin: String,
        reason: String,
    },

    #[error("apply target `{target}` not found in merged model")]
    UnresolvedApplyTarget { target: String },

    #[error("service `{service}` not found in model")]
    ServiceNotFound { service: String },

    #[error("unsupported Smithy version `{version}` in {path}")]
    UnsupportedVersion { path: PathBuf, version: String },

    #[error("invalid numeric literal `{value}`: {reason}")]
    InvalidNumber { value: String, reason: String },

    #[error("AnTT check failed (exit {code:?}):\n{output}")]
    AnttCheckFailed { code: Option<i32>, output: String },
}

pub type Result<T> = std::result::Result<T, CompilerError>;

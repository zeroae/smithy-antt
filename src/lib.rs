pub mod analyze;
pub mod ast;
pub mod codegen;
pub mod diff;
pub mod error;
pub mod idl;
pub mod json_ast;
pub mod merge;
pub mod naming;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use analyze::{AnalyzedModel, analyze};
use ast::{Model, ParsedDocument};
use codegen::{CodegenConfig, CompileReport, emit_project};
use error::{CompilerError, Result};
use naming::antt_package_name;

/// Top-level compiler configuration.
#[derive(Debug, Clone)]
pub struct CompilerConfig {
    /// Optional explicit AnTT library name; derived from the service name or namespace if omitted.
    pub package_name: Option<String>,
    /// Optional service shape ID or short name to scope compilation to its reachable closure.
    pub service: Option<String>,
    /// Maximum number of aggregate SCCs per chunked module file.
    pub chunk_size: usize,
    /// Whether to emit doc comments from `@documentation` traits.
    pub emit_docs: bool,
    /// Remove stale files under `<out>/src` before writing new modules.
    pub clean: bool,
}

impl Default for CompilerConfig {
    fn default() -> Self {
        Self {
            package_name: None,
            service: None,
            chunk_size: 80,
            emit_docs: true,
            clean: false,
        }
    }
}

/// Loads and parses all Smithy inputs (`.json` AST or `.smithy` IDL files, or directories).
pub fn load_documents(paths: &[PathBuf]) -> Result<Vec<ParsedDocument>> {
    let mut expanded = Vec::new();
    for p in paths {
        collect_smithy_files(p, &mut expanded)?;
    }
    expanded.sort();
    expanded.dedup();

    let mut docs = Vec::with_capacity(expanded.len());
    for file in expanded {
        let text = fs::read_to_string(&file).map_err(|source| CompilerError::Io {
            path: file.clone(),
            source,
        })?;
        let doc = parse_source(&text, &file)?;
        docs.push(doc);
    }
    Ok(docs)
}

/// Parses a single Smithy source string, detecting JSON AST vs IDL from extension or leading `{`.
pub fn parse_source(text: &str, path: &Path) -> Result<ParsedDocument> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("json") => json_ast::parse_json_ast(text, path),
        Some("smithy") => idl::parse_idl(text, path),
        _ => {
            if text.trim_start().starts_with('{') {
                json_ast::parse_json_ast(text, path)
            } else {
                idl::parse_idl(text, path)
            }
        }
    }
}

/// Loads, merges, and analyzes Smithy input files + overlay files.
pub fn load_and_analyze(
    inputs: &[PathBuf],
    overlays: &[PathBuf],
    service_filter: Option<&str>,
) -> Result<AnalyzedModel> {
    let mut all_paths = inputs.to_vec();
    all_paths.extend(overlays.iter().cloned());
    let docs = load_documents(&all_paths)?;
    let model = merge::merge_documents(docs)?;
    analyze(model, service_filter)
}

/// Compiles Smithy input files + optional overlay files into an AnTT library at `output_dir`.
pub fn compile_files(
    inputs: &[PathBuf],
    overlays: &[PathBuf],
    output_dir: &Path,
    config: &CompilerConfig,
) -> Result<CompileReport> {
    let analyzed = load_and_analyze(inputs, overlays, config.service.as_deref())?;
    compile_analyzed(&analyzed, output_dir, config)
}

/// Compiles an already-analyzed model into an AnTT library at `output_dir`.
pub fn compile_analyzed(
    analyzed: &AnalyzedModel,
    output_dir: &Path,
    config: &CompilerConfig,
) -> Result<CompileReport> {
    let package_name = config
        .package_name
        .clone()
        .unwrap_or_else(|| infer_package_name(&analyzed.model));

    let codegen_cfg = CodegenConfig {
        package_name,
        chunk_size: config.chunk_size,
        emit_docs: config.emit_docs,
        clean: config.clean,
    };
    emit_project(analyzed, &codegen_cfg, output_dir)
}

/// Runs `antt check <dir>/src` (falling back to `npx -y @zeroae/antt`) to verify a generated AnTT project.
pub fn run_antt_check(project_dir: &Path) -> Result<String> {
    run_antt_check_opts(project_dir, false)
}

/// Runs `antt check [--no-cache] <dir>/src` (falling back to `npx -y @zeroae/antt`).
pub fn run_antt_check_opts(project_dir: &Path, no_cache: bool) -> Result<String> {
    let src_dir = project_dir.join("src");
    let mut args: Vec<&str> = vec!["check"];
    if no_cache {
        args.push("--no-cache");
    }

    let output = match Command::new("antt").args(&args).arg(&src_dir).output() {
        Ok(out) => out,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let mut npx_args = vec!["-y", "@zeroae/antt"];
            npx_args.extend(args);
            Command::new("npx")
                .args(&npx_args)
                .arg(&src_dir)
                .output()
                .map_err(|source| CompilerError::Io {
                    path: src_dir.clone(),
                    source,
                })?
        }
        Err(source) => {
            return Err(CompilerError::Io {
                path: src_dir,
                source,
            });
        }
    };

    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if output.status.success() {
        Ok(combined)
    } else {
        Err(CompilerError::AnttCheckFailed {
            code: output.status.code(),
            output: combined,
        })
    }
}

fn infer_package_name(model: &Model) -> String {
    if let Some(svc) = model.services().first() {
        return antt_package_name(&svc.id.name);
    }
    if let Some(first) = model.shapes.keys().next() {
        let last_seg = first
            .namespace
            .rsplit('.')
            .next()
            .unwrap_or(&first.namespace);
        return antt_package_name(last_seg);
    }
    "smithy_model".to_string()
}

fn collect_smithy_files(path: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    let meta = fs::metadata(path).map_err(|source| CompilerError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if meta.is_file() {
        out.push(path.to_path_buf());
        return Ok(());
    }
    if meta.is_dir() {
        for entry in fs::read_dir(path).map_err(|source| CompilerError::Io {
            path: path.to_path_buf(),
            source,
        })? {
            let entry = entry.map_err(|source| CompilerError::Io {
                path: path.to_path_buf(),
                source,
            })?;
            let child = entry.path();
            if child.is_dir() {
                collect_smithy_files(&child, out)?;
            } else if matches!(
                child.extension().and_then(|e| e.to_str()),
                Some("json" | "smithy")
            ) {
                out.push(child);
            }
        }
    }
    Ok(())
}

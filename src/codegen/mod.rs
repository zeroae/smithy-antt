pub mod constraints;
pub mod enums;
pub mod errors;
pub mod operations;
pub mod primitives;
pub mod runtime;
pub mod semantics;
pub mod service;
pub mod shapes;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::analyze::AnalyzedModel;
use crate::ast::{ShapeId, ShapeKind, SimpleKind};
use crate::error::{CompilerError, Result};
use crate::naming::{antt_package_name, sanitize_antt_ident, to_snake_case};

/// Configuration for AnTT code generation.
#[derive(Debug, Clone)]
pub struct CodegenConfig {
    /// AnTT package/library name in `antt-project.json`.
    pub package_name: String,
    /// Maximum number of aggregate SCCs per chunked `Shapes`/`Constraints` child module.
    pub chunk_size: usize,
    /// Whether to include documentation comments derived from `@documentation` traits.
    pub emit_docs: bool,
    /// Remove stale `.antt` files inside `<out>/src` before emitting.
    pub clean: bool,
}

impl Default for CodegenConfig {
    fn default() -> Self {
        Self {
            package_name: "smithy_model".to_string(),
            chunk_size: 80,
            emit_docs: true,
            clean: false,
        }
    }
}

/// Summary statistics returned after compilation.
#[derive(Debug, Clone, Serialize)]
pub struct CompileReport {
    pub package_name: String,
    pub output_dir: PathBuf,
    pub files_written: Vec<PathBuf>,
    pub enums: usize,
    pub primitives: usize,
    pub aggregates: usize,
    pub cyclic_sccs: usize,
    pub constrained_shapes: usize,
    pub errors: usize,
    pub operations: usize,
    pub services: usize,
    pub semantic_overlays: usize,
}

/// Shared layout metadata across codegen phases (e.g. which chunk owns each shape).
pub struct CodegenContext<'a> {
    pub analyzed: &'a AnalyzedModel,
    pub pkg: String,
    pub chunk_size: usize,
    pub emit_docs: bool,
    /// Map from ShapeId -> module path where its type is declared (e.g. `Enums`, `Prims`, `Shapes`).
    pub shape_module: BTreeMap<ShapeId, ShapeHome>,
    /// Partition of `analyzed.aggregate_sccs` indices into chunks.
    pub shape_chunks: Vec<Vec<usize>>,
    /// Map from SCC index -> chunk index.
    pub scc_to_chunk: BTreeMap<usize, usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShapeHome {
    Enum,
    Primitive,
    Aggregate(usize), // chunk index
}

impl<'a> CodegenContext<'a> {
    pub fn new(analyzed: &'a AnalyzedModel, config: &CodegenConfig) -> Self {
        let pkg = antt_package_name(&config.package_name);
        let chunk_size = config.chunk_size.max(1);

        // Partition aggregate SCCs into chunks while keeping each SCC intact.
        let mut shape_chunks: Vec<Vec<usize>> = Vec::new();
        let mut scc_to_chunk = BTreeMap::new();
        if analyzed.aggregate_sccs.len() <= chunk_size {
            if !analyzed.aggregate_sccs.is_empty() {
                let all: Vec<usize> = (0..analyzed.aggregate_sccs.len()).collect();
                for &idx in &all {
                    scc_to_chunk.insert(idx, 0);
                }
                shape_chunks.push(all);
            }
        } else {
            let mut cur = Vec::new();
            let mut cur_shapes = 0usize;
            for (scc_idx, scc) in analyzed.aggregate_sccs.iter().enumerate() {
                if !cur.is_empty() && cur_shapes + scc.members.len() > chunk_size {
                    let chunk_id = shape_chunks.len();
                    for &i in &cur {
                        scc_to_chunk.insert(i, chunk_id);
                    }
                    shape_chunks.push(cur);
                    cur = Vec::new();
                    cur_shapes = 0;
                }
                cur.push(scc_idx);
                cur_shapes += scc.members.len();
            }
            if !cur.is_empty() {
                let chunk_id = shape_chunks.len();
                for &i in &cur {
                    scc_to_chunk.insert(i, chunk_id);
                }
                shape_chunks.push(cur);
            }
        }

        let mut shape_module = BTreeMap::new();
        for sid in &analyzed.enums {
            shape_module.insert(sid.clone(), ShapeHome::Enum);
        }
        for sid in &analyzed.primitives {
            shape_module.insert(sid.clone(), ShapeHome::Primitive);
        }
        for (scc_idx, scc) in analyzed.aggregate_sccs.iter().enumerate() {
            let chunk_id = scc_to_chunk[&scc_idx];
            for sid in &scc.members {
                shape_module.insert(sid.clone(), ShapeHome::Aggregate(chunk_id));
            }
        }

        Self {
            analyzed,
            pkg,
            chunk_size,
            emit_docs: config.emit_docs,
            shape_module,
            shape_chunks,
            scc_to_chunk,
        }
    }

    pub fn is_chunked(&self) -> bool {
        self.shape_chunks.len() > 1
    }

    /// Formats a type expression for a Smithy `ShapeId` as referenced from a consumer module.
    /// `current_chunk` is `Some(k)` when emitting inside `Shapes/Part{k+1}` (or `Shapes` when unchunked).
    pub fn type_ref(&self, id: &ShapeId, current_chunk: Option<usize>) -> String {
        if id.namespace == "smithy.api" {
            return match id.name.as_str() {
                "Unit" => "Unit {0}".to_string(),
                "Boolean" | "PrimitiveBoolean" => "Rt.Bool".to_string(),
                "String" => "Rt.Str".to_string(),
                "Blob" => "Rt.Bytes".to_string(),
                "Byte" | "PrimitiveByte" | "Short" | "PrimitiveShort" | "Integer"
                | "PrimitiveInteger" | "Long" | "PrimitiveLong" | "BigInteger" => {
                    "Rt.Int".to_string()
                }
                "Float" | "PrimitiveFloat" | "Double" | "PrimitiveDouble" | "BigDecimal" => {
                    "Rt.Rat".to_string()
                }
                "Timestamp" => "Rt.Timestamp".to_string(),
                "Document" => "Rt.Document".to_string(),
                other => sanitize_antt_ident(other),
            };
        }

        let tname = self.analyzed.names.type_name(id);
        match self.shape_module.get(id) {
            Some(ShapeHome::Enum) => format!("Enums.{tname}"),
            Some(ShapeHome::Primitive) => format!("Prims.{tname}"),
            Some(ShapeHome::Aggregate(chunk_idx)) => match current_chunk {
                Some(cur) if cur == *chunk_idx => tname,
                Some(_) => format!("P{:02}.{tname}", chunk_idx + 1),
                None => format!("Shapes.{tname}"),
            },
            None => tname,
        }
    }

    /// Resolves the underlying `SimpleKind` of a target shape ID (works for both user simple shapes and `smithy.api` prelude).
    pub fn simple_kind_of(&self, id: &ShapeId) -> Option<SimpleKind> {
        if id.namespace == "smithy.api" {
            return match id.name.as_str() {
                "Blob" => Some(SimpleKind::Blob),
                "Boolean" | "PrimitiveBoolean" => Some(SimpleKind::Boolean),
                "String" => Some(SimpleKind::String),
                "Byte" | "PrimitiveByte" => Some(SimpleKind::Byte),
                "Short" | "PrimitiveShort" => Some(SimpleKind::Short),
                "Integer" | "PrimitiveInteger" => Some(SimpleKind::Integer),
                "Long" | "PrimitiveLong" => Some(SimpleKind::Long),
                "Float" | "PrimitiveFloat" => Some(SimpleKind::Float),
                "Double" | "PrimitiveDouble" => Some(SimpleKind::Double),
                "BigInteger" => Some(SimpleKind::BigInteger),
                "BigDecimal" => Some(SimpleKind::BigDecimal),
                "Timestamp" => Some(SimpleKind::Timestamp),
                "Document" => Some(SimpleKind::Document),
                _ => None,
            };
        }
        match &self.analyzed.model.shapes.get(id)?.kind {
            ShapeKind::Simple(sk) => Some(*sk),
            _ => None,
        }
    }

    pub fn is_cyclic_shape(&self, id: &ShapeId) -> bool {
        self.analyzed
            .shape_to_scc
            .get(id)
            .map(|&idx| self.analyzed.aggregate_sccs[idx].is_cyclic)
            .unwrap_or(false)
    }

    /// Name of a cyclic SCC synthetic optional wrapper type for `target`.
    pub fn opt_wrapper_name(&self, target: &ShapeId) -> String {
        format!("Opt_{}", self.analyzed.names.type_name(target))
    }

    /// Unique constructor names inside a cyclic SCC (AnTT requires distinct constructor names within one `mutual` block).
    pub fn cyclic_ctor_name(&self, shape_id: &ShapeId, suffix: &str) -> String {
        let prefix = to_snake_case(&self.analyzed.names.type_name(shape_id));
        let clean_suffix = suffix.trim_matches(['«', '»']);
        sanitize_antt_ident(&format!("{prefix}_{clean_suffix}"))
    }

    pub fn valid_name(&self, id: &ShapeId) -> String {
        format!("Valid_{}", self.analyzed.names.type_name(id))
    }
}

/// Emits a complete, type-checkable AnTT project to `output_dir`.
pub fn emit_project(
    analyzed: &AnalyzedModel,
    config: &CodegenConfig,
    output_dir: &Path,
) -> Result<CompileReport> {
    let ctx = CodegenContext::new(analyzed, config);
    let src_dir = output_dir.join("src");
    if config.clean && src_dir.exists() {
        fs::remove_dir_all(&src_dir).map_err(|source| CompilerError::Io {
            path: src_dir.clone(),
            source,
        })?;
    }
    fs::create_dir_all(&src_dir).map_err(|source| CompilerError::Io {
        path: src_dir.clone(),
        source,
    })?;

    let mut files_written = Vec::new();

    // 1. antt-project.json
    let project_json = serde_json::json!({
        "name": ctx.pkg,
        "mounts": {
            "std": ".antt/lib",
            "native": ".antt/lib/native",
            "text": ".antt/lib/native-text"
        },
        "native-extensions": ["nat", "char", "string"]
    });
    let proj_path = output_dir.join("antt-project.json");
    write_text(
        &proj_path,
        &(serde_json::to_string_pretty(&project_json).unwrap() + "\n"),
    )?;
    files_written.push(proj_path);

    // 2. Runtime.antt
    let rt_path = src_dir.join("Runtime.antt");
    write_text(&rt_path, &runtime::emit_runtime())?;
    files_written.push(rt_path);

    // 3. Enums.antt
    let enums_path = src_dir.join("Enums.antt");
    write_text(&enums_path, &enums::emit_enums(&ctx))?;
    files_written.push(enums_path);

    // 4. Primitives.antt
    let prims_path = src_dir.join("Primitives.antt");
    write_text(&prims_path, &primitives::emit_primitives(&ctx))?;
    files_written.push(prims_path);

    // 5. Shapes.antt (+ Shapes/PartNN.antt if chunked)
    let shape_files = shapes::emit_shapes(&ctx);
    for (rel_path, content) in shape_files {
        let full = src_dir.join(&rel_path);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).map_err(|source| CompilerError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        write_text(&full, &content)?;
        files_written.push(full);
    }

    // 6. Constraints.antt (+ Constraints/PartNN.antt if chunked)
    let constraint_files = constraints::emit_constraints(&ctx)?;
    for (rel_path, content) in constraint_files {
        let full = src_dir.join(&rel_path);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).map_err(|source| CompilerError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        write_text(&full, &content)?;
        files_written.push(full);
    }

    // 7. Errors.antt
    let errors_path = src_dir.join("Errors.antt");
    write_text(&errors_path, &errors::emit_errors(&ctx))?;
    files_written.push(errors_path);

    // 8. Operations.antt
    let ops_path = src_dir.join("Operations.antt");
    write_text(&ops_path, &operations::emit_operations(&ctx))?;
    files_written.push(ops_path);

    // 9. Semantics.antt
    let sem_path = src_dir.join("Semantics.antt");
    write_text(&sem_path, &semantics::emit_semantics(&ctx)?)?;
    files_written.push(sem_path);

    // 10. Service.antt & Lib.antt
    let svc_path = src_dir.join("Service.antt");
    write_text(&svc_path, &service::emit_service(&ctx))?;
    files_written.push(svc_path);

    let lib_path = src_dir.join("Lib.antt");
    write_text(&lib_path, &service::emit_lib(&ctx))?;
    files_written.push(lib_path);

    let cyclic_sccs = analyzed
        .aggregate_sccs
        .iter()
        .filter(|s| s.is_cyclic)
        .count();
    let aggregates = analyzed
        .aggregate_sccs
        .iter()
        .map(|s| s.members.len())
        .sum();

    Ok(CompileReport {
        package_name: ctx.pkg,
        output_dir: output_dir.to_path_buf(),
        files_written,
        enums: analyzed.enums.len(),
        primitives: analyzed.primitives.len(),
        aggregates,
        cyclic_sccs,
        constrained_shapes: analyzed.constrained_shapes.len(),
        errors: analyzed.errors.len(),
        operations: analyzed.operations.len(),
        services: analyzed.services.len(),
        semantic_overlays: analyzed.semantics.len(),
    })
}

fn write_text(path: &Path, content: &str) -> Result<()> {
    fs::write(path, content).map_err(|source| CompilerError::Io {
        path: path.to_path_buf(),
        source,
    })
}

/// Builds an AnTT file header containing ONLY imports that are actually referenced in `body`.
pub fn assemble_module(header_comment: &str, imports: &[(&str, &str)], body: &str) -> String {
    let mut out = String::new();
    if !header_comment.is_empty() {
        out.push_str(header_comment);
        if !header_comment.ends_with('\n') {
            out.push('\n');
        }
    }

    let mut used_imports = Vec::new();
    for &(line, needle) in imports {
        if contains_module_qualifier(body, needle) {
            used_imports.push(line);
        }
    }
    used_imports.sort();
    used_imports.dedup();

    for line in &used_imports {
        out.push_str(line);
        out.push('\n');
    }
    if !used_imports.is_empty() && !body.is_empty() {
        out.push('\n');
    }
    out.push_str(body);
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Checks whether `body` contains `qualifier` (e.g. `"Prims."`) on a non-identifier boundary,
/// avoiding false matches like `"CPrims."` matching `"Prims."`.
fn contains_module_qualifier(body: &str, qualifier: &str) -> bool {
    let bytes = body.as_bytes();
    let mut start = 0;
    while let Some(rel) = body[start..].find(qualifier) {
        let idx = start + rel;
        let boundary_ok = idx == 0 || {
            let prev = bytes[idx - 1];
            !(prev.is_ascii_alphanumeric() || prev == b'_')
        };
        if boundary_ok {
            return true;
        }
        start = idx + 1;
    }
    false
}

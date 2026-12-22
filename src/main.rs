use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

use smithy_antt::diff::{Severity, diff_models};
use smithy_antt::{CompilerConfig, compile_files, load_and_analyze, run_antt_check_opts};

#[derive(Parser, Debug)]
#[command(
    name = "smithy-antt",
    version,
    about = "Compile AWS Smithy models (JSON AST v2 and .smithy IDL + mathematical overlays) into checked AnTT libraries"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Compile one or more Smithy models and optional overlays into an AnTT project.
    Compile {
        /// Input Smithy model files (.json, .smithy) or directories.
        #[arg(required = true)]
        inputs: Vec<PathBuf>,

        /// Output directory for the generated AnTT project.
        #[arg(short, long)]
        out: PathBuf,

        /// Additional .smithy or .json overlay files (e.g., mathematical trait overlays).
        #[arg(long = "overlay")]
        overlays: Vec<PathBuf>,

        /// Explicit AnTT package name in `antt-project.json`.
        #[arg(short, long)]
        name: Option<String>,

        /// Optional service shape ID or short name to restrict output to its reachable closure.
        #[arg(long)]
        service: Option<String>,

        /// Maximum number of aggregate SCCs per chunked AnTT module file.
        #[arg(long, default_value_t = 80)]
        chunk_size: usize,

        /// Omit documentation comments in generated `.antt` files.
        #[arg(long)]
        no_docs: bool,

        /// Remove stale `.antt` files under `<out>/src` before writing.
        #[arg(long)]
        clean: bool,

        /// Run `antt check` on the generated project after compilation.
        #[arg(long)]
        check: bool,

        /// Pass `--no-cache` to `antt check` when `--check` is set.
        #[arg(long)]
        no_cache: bool,

        /// Emit compilation report as JSON.
        #[arg(long)]
        json: bool,
    },

    /// Inspect a merged Smithy model (shapes, cycles, constraints, operations, overlays) without writing files.
    Inspect {
        /// Input Smithy model files (.json, .smithy) or directories.
        #[arg(required = true)]
        inputs: Vec<PathBuf>,

        /// Additional overlay files.
        #[arg(long = "overlay")]
        overlays: Vec<PathBuf>,

        /// Optional service filter.
        #[arg(long)]
        service: Option<String>,

        /// Emit inspection report as JSON.
        #[arg(long)]
        json: bool,
    },

    /// Detect formal-specification drift between an old and new Smithy model (for upstream CI tracking).
    Diff {
        /// Old (pinned baseline) Smithy model files or directories.
        #[arg(long = "old", required = true)]
        old_inputs: Vec<PathBuf>,

        /// New (candidate upstream) Smithy model files or directories.
        #[arg(long = "new", required = true)]
        new_inputs: Vec<PathBuf>,

        /// Optional overlays applied to the old model.
        #[arg(long = "old-overlay")]
        old_overlays: Vec<PathBuf>,

        /// Optional overlays applied to the new model.
        #[arg(long = "new-overlay")]
        new_overlays: Vec<PathBuf>,

        /// Optional shared overlays applied to both models.
        #[arg(long = "overlay")]
        shared_overlays: Vec<PathBuf>,

        /// Optional service filter applied to both models.
        #[arg(long)]
        service: Option<String>,

        /// Exit with non-zero status if any breaking formal-spec drift is detected.
        #[arg(long)]
        fail_on_breaking: bool,

        /// Exit with non-zero status if any drift (breaking or additive) is detected.
        #[arg(long)]
        fail_on_any: bool,

        /// Emit diff report as JSON.
        #[arg(long)]
        json: bool,
    },

    /// Run `antt check` on an AnTT project directory (automatically using `npx -y @zeroae/antt` if needed).
    Check {
        /// AnTT project directory containing `antt-project.json` and `src/`.
        project_dir: PathBuf,

        /// Pass `--no-cache` to `antt check`.
        #[arg(long)]
        no_cache: bool,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> smithy_antt::error::Result<ExitCode> {
    match cli.command {
        Commands::Compile {
            inputs,
            overlays,
            out,
            name,
            service,
            chunk_size,
            no_docs,
            clean,
            check,
            no_cache,
            json,
        } => {
            let cfg = CompilerConfig {
                package_name: name,
                service,
                chunk_size,
                emit_docs: !no_docs,
                clean,
            };
            let report = compile_files(&inputs, &overlays, &out, &cfg)?;

            if check {
                let check_out = run_antt_check_opts(&out, no_cache)?;
                if !json {
                    eprint!("{check_out}");
                }
            }

            if json {
                println!("{}", serde_json::to_string_pretty(&report).unwrap());
            } else {
                println!(
                    "Compiled Smithy model into AnTT library `{}` at {}",
                    report.package_name,
                    report.output_dir.display()
                );
                println!(
                    "  files: {}, enums: {}, primitives: {}, aggregates: {} ({} cyclic SCCs), constrained: {}, errors: {}, operations: {}, overlays: {}",
                    report.files_written.len(),
                    report.enums,
                    report.primitives,
                    report.aggregates,
                    report.cyclic_sccs,
                    report.constrained_shapes,
                    report.errors,
                    report.operations,
                    report.semantic_overlays,
                );
            }
            Ok(ExitCode::SUCCESS)
        }

        Commands::Inspect {
            inputs,
            overlays,
            service,
            json,
        } => {
            let analyzed = load_and_analyze(&inputs, &overlays, service.as_deref())?;
            let cyclic: Vec<Vec<String>> = analyzed
                .aggregate_sccs
                .iter()
                .filter(|s| s.is_cyclic)
                .map(|s| s.members.iter().map(|m| m.as_canonical()).collect())
                .collect();
            let agg_count: usize = analyzed
                .aggregate_sccs
                .iter()
                .map(|s| s.members.len())
                .sum();

            if json {
                let payload = serde_json::json!({
                    "services": analyzed.services.iter().map(|s| s.as_canonical()).collect::<Vec<_>>(),
                    "operations": analyzed.operations.len(),
                    "enums": analyzed.enums.len(),
                    "primitives": analyzed.primitives.len(),
                    "aggregates": agg_count,
                    "cyclic_sccs": cyclic,
                    "constrained_shapes": analyzed.constrained_shapes.len(),
                    "errors": analyzed.errors.len(),
                    "semantic_overlays": analyzed.semantics.iter().map(|o| serde_json::json!({
                        "target": o.target.as_canonical(),
                        "atomic": o.atomic,
                        "isolation": o.isolation_level,
                        "distinct_targets": o.distinct_targets,
                        "ambiguous_commit": o.ambiguous_commit,
                        "consistency": o.consistency_mode,
                        "idempotency_duration_seconds": o.idempotency_duration_seconds,
                        "custom_traits": o.custom_traits.len(),
                    })).collect::<Vec<_>>(),
                });
                println!("{}", serde_json::to_string_pretty(&payload).unwrap());
                return Ok(ExitCode::SUCCESS);
            }

            println!("Merged Smithy model summary:");
            println!("  services:           {}", analyzed.services.len());
            println!("  operations:         {}", analyzed.operations.len());
            println!("  enums:              {}", analyzed.enums.len());
            println!("  primitives:         {}", analyzed.primitives.len());
            println!("  aggregates:         {agg_count}");
            println!("  cyclic SCCs:        {}", cyclic.len());
            for scc in &cyclic {
                println!("    - [{}]", scc.join(", "));
            }
            println!(
                "  constrained shapes: {}",
                analyzed.constrained_shapes.len()
            );
            println!("  errors:             {}", analyzed.errors.len());
            println!("  semantic overlays:  {}", analyzed.semantics.len());
            for ov in &analyzed.semantics {
                println!(
                    "    - {} (atomic={}, isolation={:?}, distinct_targets={}, ambiguous_commit={}, custom={})",
                    ov.target,
                    ov.atomic,
                    ov.isolation_level,
                    ov.distinct_targets,
                    ov.ambiguous_commit,
                    ov.custom_traits.len()
                );
            }
            Ok(ExitCode::SUCCESS)
        }

        Commands::Diff {
            old_inputs,
            new_inputs,
            mut old_overlays,
            mut new_overlays,
            shared_overlays,
            service,
            fail_on_breaking,
            fail_on_any,
            json,
        } => {
            old_overlays.extend(shared_overlays.iter().cloned());
            new_overlays.extend(shared_overlays);
            let old_model = load_and_analyze(&old_inputs, &old_overlays, service.as_deref())?;
            let new_model = load_and_analyze(&new_inputs, &new_overlays, service.as_deref())?;
            let report = diff_models(&old_model, &new_model);

            if json {
                println!("{}", serde_json::to_string_pretty(&report).unwrap());
            } else if report.is_empty() {
                println!("No formal-specification drift detected.");
            } else {
                println!(
                    "Drift summary: {} breaking, {} additive, {} info",
                    report.breaking_count, report.additive_count, report.info_count
                );
                for entry in &report.entries {
                    let tag = match entry.severity {
                        Severity::Breaking => "BREAKING",
                        Severity::Additive => "ADDITIVE",
                        Severity::Info => "INFO",
                    };
                    println!(
                        "  [{tag:8}] {:32} {} — {}",
                        entry.category, entry.target, entry.message
                    );
                }
            }

            if (fail_on_breaking && report.has_breaking()) || (fail_on_any && !report.is_empty()) {
                Ok(ExitCode::from(2))
            } else {
                Ok(ExitCode::SUCCESS)
            }
        }

        Commands::Check {
            project_dir,
            no_cache,
        } => {
            let out = run_antt_check_opts(&project_dir, no_cache)?;
            print!("{out}");
            Ok(ExitCode::SUCCESS)
        }
    }
}

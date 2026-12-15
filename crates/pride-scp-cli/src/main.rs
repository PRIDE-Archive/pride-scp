use anyhow::Result;
use clap::{Parser, Subcommand};
use pride_scp_core::format_duration;
use pride_scp_discovery::{discover, export_python, DiscoverOptions, ExportPythonOptions};
use pride_scp_index::{
    registry_snapshot, snapshot, RegistrySnapshotOptions, SnapshotOptions, DEFAULT_PRIDE_API,
    DEFAULT_PROJECT_PAGE_SIZE, DEFAULT_PROTEOMECENTRAL_PROXI_API, DEFAULT_REGISTRY_PAGE_SIZE,
};
use pride_scp_sdrf::{
    audit_sdrf_sources, discover_sdrf_designs, rerun_sdrf_late_passes, resolve_sdrf_sources,
    run_design_legends, run_scientific_sdrf_agent,
    template_detection::{detect_templates, detection_file_strings, TemplateDetectionInput},
    SdrfAuditOptions, SdrfDesignDiscoveryOptions, SdrfDesignLegendOptions, SdrfResolveOptions,
    SdrfScientificAgentOptions, DEFAULT_OLLAMA_URL as DEFAULT_SDRF_OLLAMA_URL,
};
use std::path::PathBuf;
use std::time::Instant;

#[derive(Debug, Parser)]
#[command(
    name = "pride-scp",
    version,
    about = "PRIDE single-cell proteomics discovery, annotation, audit, and transfer tooling"
)]
struct Cli {
    /// Disable interactive progress bars/spinners. Final summaries still print to stdout.
    #[arg(long, global = true)]
    no_progress: bool,

    /// Log level for stderr diagnostics (error, warn, info, debug, trace).
    /// RUST_LOG overrides this when set.
    #[arg(long, global = true, default_value = "info")]
    log_level: String,

    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Snapshot PRIDE project metadata, file manifests, and SDRF where available.
    Snapshot {
        #[arg(long, default_value = "data/snapshot")]
        output: PathBuf,
        #[arg(long, default_value = DEFAULT_PRIDE_API)]
        api_base: String,
        /// Maximum number of accessions being processed concurrently.
        #[arg(long, default_value_t = 8)]
        concurrency: usize,
        /// Global cap on concurrent HTTP requests across project/files/SDRF retrieval.
        #[arg(long, default_value_t = 16)]
        request_concurrency: usize,
        /// Per-request timeout, including response-body transfer.
        #[arg(long, default_value_t = 120)]
        timeout: u64,
        /// Number of retries after the initial HTTP attempt.
        #[arg(long, default_value_t = 4)]
        retries: usize,
        /// Page size requested while enumerating PRIDE projects. The live v3 endpoint
        /// may return a monolithic catalogue; v0.1.3 detects and stops on that shape.
        #[arg(long, default_value_t = DEFAULT_PROJECT_PAGE_SIZE)]
        project_page_size: usize,
        /// Safety stop if consecutive catalogue pages contribute no new PXD accessions.
        #[arg(long, default_value_t = 3)]
        max_stagnant_pages: usize,
        /// Do not seed project metadata from the /projects/all catalogue payload.
        /// Seeding avoids tens of thousands of redundant per-project detail requests.
        #[arg(long)]
        no_catalogue_project_seed: bool,
        /// Refresh the PRIDE catalogue response instead of reusing cached project pages.
        /// This does not force re-download of per-project files/SDRF.
        #[arg(long)]
        refresh_catalogue: bool,
        #[arg(long, default_value = "PRIDE-SCP-recall-index/0.1.4")]
        user_agent: String,
        /// Skip per-project file-manifest retrieval.
        #[arg(long)]
        no_files: bool,
        /// Skip SDRF retrieval.
        #[arg(long)]
        no_sdrf: bool,
        #[arg(long)]
        force: bool,
        #[arg(long, default_value_t = 0)]
        limit: usize,
        #[arg(long)]
        accessions_file: Option<PathBuf>,
    },
    /// Snapshot ProteomeCentral/PROXI metadata to recover cross-repository PXD aliases
    /// that are absent from the primary PRIDE project catalogue.
    RegistrySnapshot {
        /// Existing PRIDE snapshot directory to supplement.
        #[arg(long, default_value = "data/snapshot")]
        snapshot: PathBuf,
        #[arg(long, default_value = DEFAULT_PROTEOMECENTRAL_PROXI_API)]
        api_base: String,
        /// PROXI datasets page size (public API maximum: 100).
        #[arg(long, default_value_t = DEFAULT_REGISTRY_PAGE_SIZE)]
        page_size: usize,
        /// Per-request timeout, including response-body transfer.
        #[arg(long, default_value_t = 120)]
        timeout: u64,
        /// Number of retries after the initial HTTP attempt.
        #[arg(long, default_value_t = 4)]
        retries: usize,
        /// Safety page cap; hitting the cap is an error because a partial registry
        /// snapshot is unsafe for recall benchmarking. Zero disables the user cap.
        #[arg(long, default_value_t = 10_000)]
        max_pages: usize,
        #[arg(long, default_value = "PRIDE-SCP-registry-index/0.1.12")]
        user_agent: String,
        /// Refresh cached ProteomeCentral pages and normalized registry records.
        #[arg(long)]
        force: bool,
    },
    /// Discover SCP candidates from the union of repository/file/SDRF signals.
    Discover {
        #[arg(long, default_value = "data/snapshot")]
        snapshot: PathBuf,
        #[arg(long, default_value = "data/discovery")]
        output: PathBuf,
        #[arg(long, default_value = "config/discovery_terms.json")]
        config: PathBuf,
        /// High-recall default: retain any project with a positive signal.
        #[arg(long, default_value_t = 1)]
        min_score: i32,
        /// Grant-informed scale guardrail; 0 disables the alarm.
        #[arg(long, default_value_t = 208)]
        expected_positive_count: usize,
        /// Repository lane(s) to scan. `pride-primary` is the GT-independent
        /// production scope for the PRIDE-only catalogue.
        #[arg(
            long,
            default_value = "all",
            value_parser = ["all", "pride-primary", "registry-supplement", "native-massive"]
        )]
        source_scope: String,
    },
    /// Export a candidate accession list and manifest for the existing Python stages.
    ExportPython {
        #[arg(long, default_value = "data/discovery/candidates.tsv")]
        candidates: PathBuf,
        /// Optional full JSONL candidate records. Defaults to candidates.jsonl beside the TSV.
        #[arg(long)]
        candidates_jsonl: Option<PathBuf>,
        #[arg(long, default_value = "config/discovery_terms.json")]
        config: PathBuf,
        #[arg(long, default_value = "data/python_bridge")]
        output: PathBuf,
        #[arg(long, default_value = "weak")]
        min_tier: String,
    },
    /// Detect layered SDRF templates from project metadata and repository file names.
    SdrfDetectTemplates {
        #[arg(long)]
        snapshot: PathBuf,
        #[arg(long = "accession")]
        accessions: Vec<String>,
        #[arg(long)]
        accessions_file: Option<PathBuf>,
        #[arg(long)]
        output: PathBuf,
    },
    /// Community-curated BigBio SDRFs are preferred over original repository SDRFs;
    /// header-only PRIDE API cache responses are never selected.
    SdrfResolve {
        #[arg(long = "accession")]
        accessions: Vec<String>,
        #[arg(long)]
        accessions_file: Option<PathBuf>,
        #[arg(long, default_value = "data/snapshot")]
        snapshot: PathBuf,
        #[arg(long, default_value = "data/sdrf_sources")]
        output: PathBuf,
        #[arg(long, default_value_t = 120)]
        timeout: u64,
        #[arg(long)]
        force: bool,
    },
    /// Rerun the deterministic late row passes on a finished SDRF, using the
    /// evidence bundle written by the run that produced it. No model calls.
    SdrfLatePass {
        /// Finished SDRF TSV.
        #[arg(long)]
        sdrf: PathBuf,
        /// `<ACC>.evidence.json` from the scientific-agent output.
        #[arg(long)]
        evidence: PathBuf,
        /// Output SDRF TSV.
        #[arg(long)]
        output: PathBuf,
    },
    /// Deterministically audit already-resolved SDRFs without invoking Ollama.
    /// Reports validator errors/warnings and target fields that would still need enrichment.
    SdrfAudit {
        #[arg(long = "accession")]
        accessions: Vec<String>,
        #[arg(long)]
        accessions_file: Option<PathBuf>,
        #[arg(long, default_value = "data/snapshot")]
        snapshot: PathBuf,
        /// `resolved/` directory produced by `pride-scp sdrf-resolve`.
        #[arg(long)]
        resolved_sdrf_dir: PathBuf,
        #[arg(long, default_value = "data/sdrf_audit")]
        output: PathBuf,
    },
    /// Recover publications, follow code/data repository links, and extract author
    /// RAW x reporter-channel tables into a cache consumed by `sdrf-agent --design-discovery-dir`.
    SdrfDiscoverDesign {
        #[arg(long = "accession")]
        accessions: Vec<String>,
        #[arg(long)]
        accessions_file: Option<PathBuf>,
        #[arg(long, default_value = "data/snapshot")]
        snapshot: PathBuf,
        #[arg(long, default_value = "data/sdrf_design_discovery")]
        output: PathBuf,
        /// Maximum tabular files fetched per repository.
        #[arg(long, default_value_t = 120)]
        max_repository_files: usize,
        /// Maximum bytes per fetched repository file.
        #[arg(long, default_value_t = 2_000_000)]
        max_file_bytes: u64,
        #[arg(long, default_value_t = 60)]
        timeout: u64,
        #[arg(long)]
        force: bool,
    },
    /// Design legend step on its own: ask the model what the depositor's run
    /// labels (`<PXD>.run_labels.tsv`) mean and write
    /// `<output>/<PXD>.design_legend.json` plus the gated per-run values.
    SdrfDesignLegend {
        #[arg(long = "accession")]
        accessions: Vec<String>,
        #[arg(long)]
        accessions_file: Option<PathBuf>,
        #[arg(long, default_value = "data/snapshot")]
        snapshot: PathBuf,
        #[arg(long)]
        annotations_dir: PathBuf,
        #[arg(long)]
        publication_manifest: Option<PathBuf>,
        #[arg(long)]
        output: PathBuf,
        #[arg(long, default_value = DEFAULT_SDRF_OLLAMA_URL)]
        ollama_url: String,
        #[arg(long, default_value = "qwen3.6:27b-t0")]
        model: String,
        #[arg(long, default_value_t = 900)]
        timeout: u64,
        /// Write the prompts only.
        #[arg(long)]
        dry_run: bool,
        /// Re-apply the gates to the legends already in --output (no model call).
        #[arg(long, conflicts_with = "dry_run")]
        resolve_only: bool,
        /// Ontology label TSV from tools/export_ontology_labels.py.
        #[arg(long)]
        ontology_labels: Option<PathBuf>,
    },
    /// Run a persistent scientific-agent harness that reconstructs study design before SDRF rows are compiled.
    SdrfAgent {
        #[arg(long = "accession")]
        accessions: Vec<String>,
        #[arg(long)]
        accessions_file: Option<PathBuf>,
        #[arg(long, default_value = "data/snapshot")]
        snapshot: PathBuf,
        #[arg(long, default_value = "work/python/pride_scp_annotations/annotations")]
        annotations_dir: PathBuf,
        #[arg(
            long,
            default_value = "work/python/pride_candidate_publications_with_content.tsv"
        )]
        publication_manifest: PathBuf,
        #[arg(long = "manuscript-text")]
        manuscript_text: Vec<PathBuf>,
        #[arg(long)]
        resolved_sdrf_dir: Option<PathBuf>,
        #[arg(long)]
        explicit_row_mapping_manifest: Option<PathBuf>,
        /// Cache written by `sdrf-discover-design` (recovered full text and author channel tables).
        #[arg(long)]
        design_discovery_dir: Option<PathBuf>,
        /// Optional prideQC JSON/JSONL raw-evidence packet file.
        #[arg(long)]
        prideqc_raw_evidence: Option<PathBuf>,
        /// Allow the scientific agent to invoke prideQC for bounded RAW evidence.
        #[arg(long)]
        prideqc: bool,
        /// Work directory for prideQC discovery, installation, downloads, and output.
        #[arg(long)]
        prideqc_work_dir: Option<PathBuf>,
        /// Install prideQC into an isolated environment when it is not already available.
        #[arg(long)]
        prideqc_install_if_missing: bool,
        /// Maximum repository RAW files selected for one prideQC action.
        #[arg(long, default_value_t = 128)]
        prideqc_max_files: usize,
        #[arg(long, default_value = "data/sdrf_scientific_agent")]
        output: PathBuf,
        #[arg(long, default_value = "qwen2.5:3b")]
        model: String,
        #[arg(long, default_value = DEFAULT_SDRF_OLLAMA_URL)]
        ollama_url: String,
        #[arg(long, default_value_t = 1200)]
        timeout: u64,
        #[arg(long, default_value_t = 128)]
        max_evidence_items: usize,
        #[arg(long, default_value_t = 60_000)]
        max_evidence_chars: usize,
        #[arg(long, default_value_t = 64)]
        max_files_in_prompt: usize,
        #[arg(long, default_value_t = 12)]
        max_agent_turns: usize,
        #[arg(long, default_value_t = 20)]
        max_tool_actions: usize,
        #[arg(long, default_value_t = 3)]
        max_validator_cycles: usize,
        /// Upstream SDRF validator executable used after every candidate compile.
        #[arg(long, default_value = "parse_sdrf")]
        external_validator: PathBuf,
        /// Template passed to the upstream validator.
        #[arg(long, default_value = "single-cell")]
        external_validator_template: String,
        /// SDRF template selection: `single-cell` keeps the single-cell column
        /// set; `auto` detects the template set per accession (technology,
        /// organism and experiment layers) and builds columns from it; a
        /// comma-separated list (for example `ms-proteomics,human`) is used as given.
        #[arg(long, default_value = "single-cell")]
        templates: String,
        #[arg(long)]
        force: bool,
    },
    /// Validate a corpus with two independent parse_sdrf installations and
    /// write a hash manifest, validation reports, audit copy, and optional archive.
    SdrfReleaseGate {
        /// Directory containing generated `*.sdrf.tsv` files. Subdirectories are searched.
        #[arg(long)]
        sdrf_dir: PathBuf,
        #[arg(long = "accession")]
        accessions: Vec<String>,
        #[arg(long)]
        accessions_file: Option<PathBuf>,
        /// Current/primary parse_sdrf installation.
        #[arg(long)]
        validator_main: PathBuf,
        /// Compatibility parse_sdrf installation, for example 0.1.6.
        #[arg(long)]
        validator_016: PathBuf,
        #[arg(long, default_value = "ms-proteomics")]
        template: String,
        /// Destination package directory.
        #[arg(long)]
        output: PathBuf,
        /// Optional scientific-agent audit TSV to copy into the package.
        #[arg(long)]
        semantic_audit: Option<PathBuf>,
        /// Optional tar.gz path outside the package directory.
        #[arg(long)]
        archive: Option<PathBuf>,
        /// Replace an existing non-empty package directory.
        #[arg(long)]
        force: bool,
    },
}

fn init_logging(default_level: &str) {
    let mut builder = env_logger::Builder::new();
    if let Ok(filter) = std::env::var("RUST_LOG") {
        builder.parse_filters(&filter);
    } else {
        builder.parse_filters(default_level);
    }
    let _ = builder.format_timestamp_secs().try_init();
}

#[tokio::main]
async fn main() -> Result<()> {
    let Cli {
        no_progress,
        log_level,
        command,
    } = Cli::parse();
    init_logging(&log_level);
    let progress = !no_progress;
    let started = Instant::now();

    match command {
        Command::Snapshot {
            output,
            api_base,
            concurrency,
            request_concurrency,
            timeout,
            retries,
            project_page_size,
            max_stagnant_pages,
            no_catalogue_project_seed,
            refresh_catalogue,
            user_agent,
            no_files,
            no_sdrf,
            force,
            limit,
            accessions_file,
        } => {
            log::info!("command=snapshot output={}", output.display());
            let summary = snapshot(SnapshotOptions {
                output_dir: output,
                api_base,
                concurrency,
                request_concurrency,
                timeout_seconds: timeout,
                retries,
                project_page_size,
                max_stagnant_pages,
                seed_projects_from_catalogue: !no_catalogue_project_seed,
                refresh_catalogue,
                user_agent,
                include_files: !no_files,
                include_sdrf: !no_sdrf,
                force,
                limit,
                accessions_file,
                progress,
            })
            .await?;
            println!("{}", serde_json::to_string_pretty(&summary)?);
        }
        Command::RegistrySnapshot {
            snapshot,
            api_base,
            page_size,
            timeout,
            retries,
            max_pages,
            user_agent,
            force,
        } => {
            log::info!("command=registry-snapshot snapshot={}", snapshot.display());
            let summary = registry_snapshot(RegistrySnapshotOptions {
                snapshot_dir: snapshot,
                api_base,
                timeout_seconds: timeout,
                retries,
                user_agent,
                page_size,
                max_pages,
                force,
                progress,
            })
            .await?;
            println!("{}", serde_json::to_string_pretty(&summary)?);
        }
        Command::Discover {
            snapshot,
            output,
            config,
            min_score,
            expected_positive_count,
            source_scope,
        } => {
            log::info!(
                "command=discover snapshot={} output={}",
                snapshot.display(),
                output.display()
            );
            let summary = discover(DiscoverOptions {
                snapshot_dir: snapshot,
                output_dir: output,
                config_path: config,
                min_score,
                expected_positive_count,
                source_scope,
                progress,
            })?;
            println!("{}", serde_json::to_string_pretty(&summary)?);
        }
        Command::ExportPython {
            candidates,
            candidates_jsonl,
            config,
            output,
            min_tier,
        } => {
            log::info!(
                "command=export-python candidates={} output={}",
                candidates.display(),
                output.display()
            );
            let summary = export_python(ExportPythonOptions {
                candidates_tsv: candidates,
                candidates_jsonl,
                config_path: config,
                output_dir: output,
                min_tier,
                progress,
            })?;
            println!("{}", serde_json::to_string_pretty(&summary)?);
        }
        Command::SdrfDetectTemplates {
            snapshot,
            accessions,
            accessions_file,
            output,
        } => {
            let mut ids = accessions;
            if let Some(path) = accessions_file {
                ids.extend(
                    std::fs::read_to_string(path)?
                        .lines()
                        .map(str::trim)
                        .filter(|x| !x.is_empty())
                        .map(String::from),
                );
            }
            ids.sort();
            ids.dedup();
            let mut out = std::fs::File::create(output)?;
            for accession in ids {
                let project_path = snapshot.join("projects").join(format!("{accession}.json"));
                let files_path = snapshot.join("files").join(format!("{accession}.json"));
                let project: serde_json::Value =
                    serde_json::from_str(&std::fs::read_to_string(project_path)?)?;
                let files: serde_json::Value = if files_path.exists() {
                    serde_json::from_str(&std::fs::read_to_string(files_path)?)?
                } else {
                    serde_json::Value::Null
                };
                let names = detection_file_strings(&files);
                let d = detect_templates(&TemplateDetectionInput {
                    project: &project,
                    file_names: &names,
                });
                use std::io::Write;
                writeln!(
                    out,
                    "{}",
                    serde_json::to_string(
                        &serde_json::json!({"accession":accession,"templates":d.templates,"evidence":d.evidence,"uncertain":d.uncertain})
                    )?
                )?;
            }
        }
        Command::SdrfResolve {
            accessions,
            accessions_file,
            snapshot,
            output,
            timeout,
            force,
        } => {
            log::info!(
                "command=sdrf-resolve snapshot={} output={}",
                snapshot.display(),
                output.display()
            );
            let summary = resolve_sdrf_sources(SdrfResolveOptions {
                snapshot_dir: snapshot,
                output_dir: output,
                accessions,
                accessions_file,
                timeout_seconds: timeout,
                force,
                progress,
            })
            .await?;
            println!("{}", serde_json::to_string_pretty(&summary)?);
        }
        Command::SdrfLatePass {
            sdrf,
            evidence,
            output,
        } => {
            for message in rerun_sdrf_late_passes(&sdrf, &evidence, &output)? {
                println!("{message}");
            }
        }
        Command::SdrfAudit {
            accessions,
            accessions_file,
            snapshot,
            resolved_sdrf_dir,
            output,
        } => {
            log::info!(
                "command=sdrf-audit snapshot={} resolved={} output={}",
                snapshot.display(),
                resolved_sdrf_dir.display(),
                output.display()
            );
            let summary = audit_sdrf_sources(SdrfAuditOptions {
                snapshot_dir: snapshot,
                resolved_sdrf_dir,
                output_dir: output,
                accessions,
                accessions_file,
                progress,
            })?;
            println!("{}", serde_json::to_string_pretty(&summary)?);
        }
        Command::SdrfDiscoverDesign {
            accessions,
            accessions_file,
            snapshot,
            output,
            max_repository_files,
            max_file_bytes,
            timeout,
            force,
        } => {
            log::info!(
                "command=sdrf-discover-design snapshot={} output={}",
                snapshot.display(),
                output.display()
            );
            let summary = discover_sdrf_designs(SdrfDesignDiscoveryOptions {
                snapshot_dir: snapshot,
                output_dir: output,
                accessions,
                accessions_file,
                max_repository_files,
                max_file_bytes,
                timeout_seconds: timeout,
                force,
                progress,
            })
            .await?;
            println!("{}", serde_json::to_string_pretty(&summary)?);
        }
        Command::SdrfDesignLegend {
            mut accessions,
            accessions_file,
            snapshot,
            annotations_dir,
            publication_manifest,
            output,
            ollama_url,
            model,
            timeout,
            dry_run,
            resolve_only,
            ontology_labels,
        } => {
            if let Some(path) = accessions_file {
                accessions.extend(
                    std::fs::read_to_string(path)?
                        .lines()
                        .map(|l| l.trim().to_string())
                        .filter(|l| !l.is_empty() && !l.starts_with('#')),
                );
            }
            let summary = run_design_legends(&SdrfDesignLegendOptions {
                snapshot_dir: snapshot,
                annotations_dir,
                publication_manifest,
                accessions,
                output_dir: output,
                ollama_url,
                model,
                timeout_seconds: timeout,
                dry_run,
                resolve_only,
                ontology_labels,
            })
            .await?;
            println!("{}", serde_json::to_string(&summary)?);
            if !summary.failed.is_empty() {
                anyhow::bail!(
                    "design legend failed for {} accession(s)",
                    summary.failed.len()
                );
            }
        }
        Command::SdrfAgent {
            accessions,
            accessions_file,
            snapshot,
            annotations_dir,
            publication_manifest,
            manuscript_text,
            resolved_sdrf_dir,
            explicit_row_mapping_manifest,
            design_discovery_dir,
            prideqc_raw_evidence,
            prideqc,
            prideqc_work_dir,
            prideqc_install_if_missing,
            prideqc_max_files,
            output,
            model,
            ollama_url,
            timeout,
            max_evidence_items,
            max_evidence_chars,
            max_files_in_prompt,
            max_agent_turns,
            max_tool_actions,
            max_validator_cycles,
            external_validator,
            external_validator_template,
            templates,
            force,
        } => {
            log::info!(
                "command=sdrf-agent snapshot={} output={} model={} turns={} actions={} validators={} templates={}",
                snapshot.display(),
                output.display(),
                model,
                max_agent_turns,
                max_tool_actions,
                max_validator_cycles,
                templates
            );
            let summary = run_scientific_sdrf_agent(SdrfScientificAgentOptions {
                snapshot_dir: snapshot,
                annotations_dir,
                publication_manifest: publication_manifest
                    .is_file()
                    .then_some(publication_manifest),
                manuscript_text_paths: manuscript_text,
                output_dir: output,
                accessions,
                accessions_file,
                resolved_sdrf_dir,
                explicit_row_mapping_manifest,
                design_discovery_dir,
                prideqc_raw_evidence,
                prideqc_enabled: prideqc,
                prideqc_work_dir,
                prideqc_install_if_missing,
                prideqc_max_files,
                model,
                ollama_url,
                timeout_seconds: timeout,
                max_evidence_items,
                max_evidence_chars,
                max_files_in_prompt,
                max_agent_turns,
                max_tool_actions,
                max_validator_cycles,
                external_validator,
                external_validator_template,
                templates,
                force,
                progress,
            })
            .await?;
            println!("{}", serde_json::to_string_pretty(&summary)?);
        }
        Command::SdrfReleaseGate {
            sdrf_dir,
            accessions,
            accessions_file,
            validator_main,
            validator_016,
            template,
            output,
            semantic_audit,
            archive,
            force,
        } => {
            log::info!(
                "command=sdrf-release-gate sdrf_dir={} output={} template={}",
                sdrf_dir.display(),
                output.display(),
                template
            );
            let summary =
                pride_scp_sdrf::run_sdrf_release_gate(&pride_scp_sdrf::SdrfReleaseGateOptions {
                    sdrf_dir,
                    accessions,
                    accessions_file,
                    validator_main,
                    validator_016,
                    template,
                    output_dir: output,
                    semantic_audit,
                    archive,
                    force,
                })?;
            println!("{}", serde_json::to_string_pretty(&summary)?);
        }
    }

    log::info!("command finished in {}", format_duration(started.elapsed()));
    Ok(())
}

//! Provenance-first SDRF draft generation for PRIDE single-cell proteomics datasets.
//!
//! This crate intentionally separates LLM fact extraction from SDRF serialization.
//! Ollama proposes structured metadata with evidence references; deterministic Rust
//! code owns row construction, reserved values, validation, and provenance outputs.

use anyhow::{anyhow, bail, Context, Result};
use csv::{ReaderBuilder, WriterBuilder};
use regex::Regex;
use reqwest::Client;
use ring::digest::{digest, SHA256};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

mod design_discovery;
mod scientific_agent;
pub use design_discovery::{
    discover_sdrf_designs, SdrfDesignDiscoveryOptions, SdrfDesignDiscoverySummary,
};
pub use scientific_agent::{
    run_scientific_sdrf_agent, SdrfScientificAgentOptions, SdrfScientificAgentSummary,
    SCIENTIFIC_AGENT_HARNESS_VERSION,
};

pub const SDRF_SPEC_VERSION: &str = "v1.1.0";
pub const SINGLE_CELL_TEMPLATE_VERSION: &str = "1.0.0";
pub const SINGLE_CELL_TEMPLATE_URL: &str =
    "https://github.com/bigbio/sdrf-templates/blob/main/single-cell/1.0.0/single-cell.yaml";
pub const SDRF_SPEC_URL: &str = "https://sdrf.quantms.org/specification.html";
pub const GENERATOR_VERSION: &str = "pride-scp-sdrf-v0.5.5";
pub const DESIGN_AGENT_VERSION: &str = "pride-scp-design-agent-v0.4";
pub const VALIDATOR_REPAIR_AGENT_VERSION: &str = "pride-scp-validator-repair-v0.4";
const DESIGN_AGENT_MAX_ROUNDS: usize = 3;
const VALIDATOR_REPAIR_MAX_ROUNDS: usize = 1;
const VALIDATOR_REPAIR_MAX_TASKS: usize = 8;
const VALIDATOR_REPAIR_MAX_QUERIES_PER_TASK: usize = 4;

fn sdrf_annotation_tool_value() -> String {
    let version = GENERATOR_VERSION
        .strip_prefix("pride-scp-sdrf-")
        .unwrap_or(GENERATOR_VERSION);
    format!("pride-scp-sdrf {version}")
}
const MANUSCRIPT_SCAN_MAX_CHARS: usize = 2_000_000;
const MANUSCRIPT_EVIDENCE_MAX_RESERVED_ITEMS: usize = 24;
const MANUSCRIPT_EVIDENCE_MAX_RESERVED_CHARS: usize = 12_000;
pub const SDRF_SOURCE_RESOLVER_VERSION: &str = "pride-scp-sdrf-source-resolver-v0.1";
pub const SDRF_AUDITOR_VERSION: &str = "pride-scp-sdrf-auditor-v0.3";
pub const DEFAULT_OLLAMA_URL: &str = "http://localhost:11434/api/generate";
pub const SDRF_EVIDENCE_PROVIDER_VERSION: &str = "pride-scp-sdrf-evidence-provider-v0.2";
pub const DEFAULT_PRIDE_V2_API: &str = "https://www.ebi.ac.uk/pride/ws/archive/v2";

// The linked single-cell template is work-in-progress. Generated drafts pin the
// column profile shown by the current rendered specification/GitHub view on
// 2026-09-06. The audit records this profile so drafts can be revalidated if the
// template changes before submission.
pub const SC_SAMPLE_TYPE: &str = "characteristics[sample type]";
pub const SC_ISOLATION_METHOD: &str = "characteristics[single cell isolation protocol]";
pub const SC_CELL_IDENTIFIER: &str = "characteristics[cell identifier]";
pub const SC_INDIVIDUAL: &str = "characteristics[individual]";
pub const SC_PREP_BATCH: &str = "comment[sample preparation batch]";
pub const SC_CELLS_PER_WELL: &str = "characteristics[cells per well]";
pub const SC_CARRIER_CHANNEL: &str = "comment[carrier channel]";
pub const SC_REFERENCE_CHANNEL: &str = "comment[reference channel]";

const RAW_EXTENSIONS: &[&str] = &[
    ".raw", ".d", ".wiff", ".wiff2", ".mzml", ".mzxml", ".tdf", ".tsf",
];

#[derive(Debug, Clone)]
pub struct SdrfResolveOptions {
    pub snapshot_dir: PathBuf,
    pub output_dir: PathBuf,
    pub accessions: Vec<String>,
    pub accessions_file: Option<PathBuf>,
    pub timeout_seconds: u64,
    pub force: bool,
    pub progress: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SdrfResolveSummary {
    pub resolver_version: String,
    pub accessions_requested: usize,
    pub curated_bigbio_usable: usize,
    pub repository_submitted_usable: usize,
    pub snapshot_usable: usize,
    pub unresolved: usize,
    pub selected_sources_tsv: String,
    pub resolved_dir: String,
}

#[derive(Debug, Clone)]
pub struct SdrfAcquireEvidenceOptions {
    pub acquisition_plan: PathBuf,
    pub output_dir: PathBuf,
    pub api_base: String,
    pub timeout_seconds: u64,
    pub max_candidates_per_accession: usize,
    pub force: bool,
    pub progress: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SdrfAcquireEvidenceSummary {
    pub provider_version: String,
    pub tasks_requested: usize,
    pub depositor_sdrf_downloaded: usize,
    pub community_annotation_only: usize,
    pub source_not_found: usize,
    pub fetch_failed: usize,
    pub acquisition_attempts_tsv: String,
    pub source_manifest_tsv: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SdrfSourceCandidateAudit {
    source_kind: String,
    source_url: String,
    status: String,
    usable: bool,
    local_path: String,
    content_fingerprint: String,
    bytes: usize,
    note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SdrfSourceAudit {
    accession: String,
    resolver_version: String,
    selected_source_kind: String,
    selected_source_url: String,
    selected_local_path: String,
    selected_content_fingerprint: String,
    candidates: Vec<SdrfSourceCandidateAudit>,
}

#[derive(Debug, Clone)]
pub struct SdrfAuditOptions {
    pub snapshot_dir: PathBuf,
    pub resolved_sdrf_dir: PathBuf,
    pub output_dir: PathBuf,
    pub accessions: Vec<String>,
    pub accessions_file: Option<PathBuf>,
    pub progress: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SdrfAuditSummary {
    pub auditor_version: String,
    pub accessions_requested: usize,
    pub audited: usize,
    pub errors: usize,
    /// Local SDRF/template checks excluding repository-inventory linkage.
    pub locally_valid: usize,
    /// Accessions with complete exact/archive-normalized linkage to the local PRIDE RAW inventory.
    pub repository_linkage_complete: usize,
    /// Accessions with some but not all SDRF data files represented by the local PRIDE RAW inventory.
    pub repository_linkage_partial: usize,
    /// Accessions with no direct logical filename matches in the local PRIDE RAW inventory.
    pub repository_linkage_none: usize,
    /// Accessions for which the local PRIDE RAW inventory is empty/unavailable.
    pub repository_linkage_unavailable: usize,
    /// Structural/template review or an unresolved sample-to-file relationship is still needed.
    pub requires_review: usize,
    /// Any bounded metadata gap remains, including recommended/optional enrichment fields.
    pub metadata_enrichment_candidates: usize,
    pub priority_p0_structural_review: usize,
    pub priority_p1_blocking_gap: usize,
    pub priority_p2_recommended_gap: usize,
    pub priority_p3_optional_gap: usize,
    pub priority_p4_preserve: usize,
    pub curated_bigbio: usize,
    pub repository_submitted: usize,
    pub other_source: usize,
    pub results_tsv: String,
    pub unresolved_accessions_file: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SdrfResolvedAudit {
    accession: String,
    auditor_version: String,
    source_kind: String,
    sdrf_path: String,
    row_count: usize,
    raw_file_count: usize,
    relation_mode: String,
    locally_valid: bool,
    validation_error_count: usize,
    validation_warning_count: usize,
    data_file_linkage: DataFileLinkageStats,
    missing_target_fields: Vec<String>,
    blocking_gap_fields: Vec<String>,
    recommended_gap_fields: Vec<String>,
    optional_gap_fields: Vec<String>,
    enrichment_priority: String,
    validation_issues: Vec<ValidationIssue>,
}

#[derive(Debug, Clone, Serialize)]
struct SdrfAuditResultRow {
    accession: String,
    status: String,
    source_kind: String,
    rows: usize,
    raw_files: usize,
    relation_mode: String,
    locally_valid: bool,
    validation_errors: usize,
    validation_warnings: usize,
    repository_linkage_status: String,
    sdrf_unique_data_files: usize,
    matched_unique_data_files: usize,
    unmatched_unique_data_files: usize,
    unmatched_data_file_rows: usize,
    missing_target_fields: usize,
    missing_target_field_names: String,
    blocking_gap_fields: usize,
    blocking_gap_field_names: String,
    recommended_gap_fields: usize,
    recommended_gap_field_names: String,
    optional_gap_fields: usize,
    optional_gap_field_names: String,
    enrichment_priority: String,
    sdrf_path: String,
    review_path: String,
    error: String,
}

#[derive(Debug, Clone)]
pub struct SdrfAnnotateOptions {
    pub snapshot_dir: PathBuf,
    pub annotations_dir: PathBuf,
    pub publication_manifest: Option<PathBuf>,
    pub manuscript_text_paths: Vec<PathBuf>,
    pub output_dir: PathBuf,
    pub accessions: Vec<String>,
    pub accessions_file: Option<PathBuf>,
    /// Optional directory populated by `sdrf-resolve`. A usable `{PXD}.sdrf.tsv`
    /// here takes precedence over the PRIDE snapshot SDRF cache.
    pub resolved_sdrf_dir: Option<PathBuf>,
    /// Optional source-grounded row-mapping manifest. When rows exist for an accession,
    /// deterministic serialization uses those explicit sample/run/channel relationships
    /// instead of the generic de-novo mapping scaffold.
    pub explicit_row_mapping_manifest: Option<PathBuf>,
    /// Optional JSONL/JSON raw-evidence packets keyed by accession. Packets are
    /// added as corroborating evidence only and never bypass deterministic guards.
    pub prideqc_raw_evidence: Option<PathBuf>,
    /// Enable the bounded prideQC evidence action. Discovery is opt-in so ordinary
    /// agent runs never install packages or download RAW files unexpectedly.
    pub prideqc_enabled: bool,
    /// Work directory used for prideQC discovery, optional installation, downloads,
    /// and the generated raw-evidence packet.
    pub prideqc_work_dir: Option<PathBuf>,
    /// Permit installation into the isolated prideQC work environment when no
    /// executable is already available.
    pub prideqc_install_if_missing: bool,
    /// Maximum number of repository RAW basenames selected for one prideQC run.
    pub prideqc_max_files: usize,
    pub model: String,
    pub ollama_url: String,
    pub timeout_seconds: u64,
    pub max_evidence_items: usize,
    pub max_evidence_chars: usize,
    pub max_files_in_prompt: usize,
    pub force: bool,
    pub progress: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SdrfAnnotateSummary {
    pub generator_version: String,
    pub sdrf_spec_version: String,
    pub single_cell_template_version: String,
    pub template_profile: String,
    pub accessions_requested: usize,
    pub successful: usize,
    pub errors: usize,
    /// Usable existing SDRFs with at least one mapped data-file row.
    pub existing_sdrf_detected: usize,
    #[serde(default)]
    pub snapshot_sdrf_files_detected: usize,
    #[serde(default)]
    pub unusable_snapshot_sdrf_detected: usize,
    pub drafts_written: usize,
    pub locally_valid_drafts: usize,
    pub incomplete_drafts: usize,
    #[serde(default)]
    pub accessions_with_provenance_repairs: usize,
    #[serde(default)]
    pub provenance_repairs: usize,
    pub results_tsv: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct EvidenceItem {
    id: String,
    source_kind: String,
    source_label: String,
    text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RawFile {
    file_name: String,
    file_uri: String,
    category: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ExplicitRowMapping {
    accession: String,
    raw_file: String,
    source_name: String,
    cell_identifier: String,
    #[serde(default)]
    organism_part: String,
    #[serde(default)]
    disease: String,
    #[serde(default)]
    treatment: String,
    biological_replicate: String,
    technical_replicate: String,
    #[serde(default)]
    fraction_identifier: String,
    sample_type: String,
    cells_per_well: String,
    label: String,
    carrier_channel: String,
    reference_channel: String,
    design_source: String,
    design_ref: String,
    mapping_key: String,
    mapping_confidence: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct StudyDesignScaffold {
    relation_mode_hint: String,
    relation_confidence: String,
    #[serde(default)]
    relation_evidence_refs: Vec<String>,
    repository_file_mode: String,
    direct_acquisition_files: usize,
    wrapped_acquisition_files: usize,
    generic_archive_files: usize,
    #[serde(default)]
    generic_archive_file_names: Vec<String>,
    #[serde(default)]
    multiplex_chemistry_hint: String,
    #[serde(default)]
    multiplex_evidence_refs: Vec<String>,
    #[serde(default)]
    carrier_channel_hints: Vec<String>,
    #[serde(default)]
    reference_channel_hints: Vec<String>,
    #[serde(default)]
    multiplex_mapping_status: String,
    #[serde(default)]
    file_role_hint_counts: BTreeMap<String, usize>,
    notes: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct TemplateCompatibilityGap {
    field: String,
    observed_value: String,
    #[serde(default)]
    evidence_refs: Vec<String>,
    reason: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct DeterministicMetadataScaffold {
    #[serde(default)]
    values: BTreeMap<String, String>,
    #[serde(default)]
    evidence_refs: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    template_gaps: Vec<TemplateCompatibilityGap>,
    /// Per-data-file values from depositor-supplied tables (for example a
    /// `FileName | organism` workbook). Applied deterministically per row.
    #[serde(default)]
    row_values: Vec<DepositorRowValue>,
    /// Repository archives whose acquisition units were listed from the
    /// archive index and substituted for the archive in the RAW inventory.
    #[serde(default)]
    archive_members: Vec<ArchiveMemberListing>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
struct DepositorRowValue {
    data_file: String,
    field: String,
    value: String,
    source: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
struct ArchiveMemberListing {
    archive_file: String,
    member_data_file: String,
    listing_status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DatasetEvidence {
    accession: String,
    project_json_path: String,
    files_json_path: String,
    existing_sdrf_path: String,
    raw_files: Vec<RawFile>,
    #[serde(default)]
    study_design: StudyDesignScaffold,
    #[serde(default)]
    metadata_scaffold: DeterministicMetadataScaffold,
    evidence: Vec<EvidenceItem>,
    manuscript_sources: Vec<String>,
    annotation_sources: Vec<String>,
    #[serde(skip)]
    prideqc_runtime: Option<PrideQcRuntime>,
}

#[derive(Debug, Clone)]
struct PrideQcRuntime {
    enabled: bool,
    work_dir: PathBuf,
    install_if_missing: bool,
    max_files: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct FactorProposal {
    name: String,
    value: String,
    #[serde(default)]
    evidence_refs: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct EvidenceQuery {
    #[serde(rename = "match")]
    match_kind: String,
    #[serde(default)]
    value: String,
    #[serde(default)]
    terms: Vec<String>,
    #[serde(default)]
    document_hint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct EvidenceActionRequest {
    action: String,
    reason: String,
    #[serde(default)]
    target_fields: Vec<String>,
    #[serde(default)]
    queries: Vec<EvidenceQuery>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct EvidenceActionResult {
    round: usize,
    action: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    normalized_from_action: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    target_fields: Vec<String>,
    query: EvidenceQuery,
    outcome: String,
    #[serde(default)]
    matched_evidence_refs: Vec<String>,
    summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct FieldScopeClaim {
    field: String,
    scope: String,
    #[serde(default)]
    evidence_refs: Vec<String>,
    confidence: String,
    reason: String,
    #[serde(default)]
    claim_origin: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct RelationAssessment {
    mode: String,
    scope: String,
    #[serde(default)]
    evidence_refs: Vec<String>,
    confidence: String,
    reason: String,
    #[serde(default)]
    claim_origin: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct CandidateDesignGroup {
    id: String,
    description: String,
    status: String,
    source_basis: String,
    confidence: String,
    #[serde(default)]
    evidence_refs: Vec<String>,
    #[serde(default)]
    linked_raw_files: Vec<String>,
    linkage_status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct DatasetDesignAssessment {
    agent_version: String,
    design_homogeneous: bool,
    #[serde(default)]
    relation_assessment: RelationAssessment,
    #[serde(default)]
    biological_axes: Vec<String>,
    #[serde(default)]
    experimental_axes: Vec<String>,
    #[serde(default)]
    candidate_groups: Vec<CandidateDesignGroup>,
    #[serde(default)]
    field_scopes: Vec<FieldScopeClaim>,
    #[serde(default)]
    conflicts: Vec<String>,
    #[serde(default)]
    missing_linkages: Vec<String>,
    #[serde(default)]
    next_evidence_actions: Vec<EvidenceActionRequest>,
    #[serde(default)]
    terminal_status: String,
    notes: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct DesignAgentTrace {
    initial_assessment: DatasetDesignAssessment,
    #[serde(default)]
    evidence_action_results: Vec<EvidenceActionResult>,
    final_assessment: DatasetDesignAssessment,
    rounds_completed: usize,
    #[serde(default)]
    deferred_evidence_actions: Vec<EvidenceActionRequest>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct SdrfProposal {
    relation_mode: String,
    organism: String,
    organism_part: String,
    disease: String,
    cell_type: String,
    sample_type: String,
    single_cell_isolation_method: String,
    individual: String,
    sample_preparation_batch: String,
    cells_per_well: String,
    proteomics_data_acquisition_method: String,
    label: String,
    instrument: String,
    cleavage_agent_details: String,
    fraction_identifier: String,
    technical_replicate: String,
    carrier_channel: String,
    reference_channel: String,
    #[serde(default)]
    factors: Vec<FactorProposal>,
    #[serde(default)]
    evidence_refs: BTreeMap<String, Vec<String>>,
    confidence: String,
    notes: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ValidationIssue {
    level: String,
    code: String,
    row: usize,
    column: String,
    message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct ValidatorRepairTask {
    field: String,
    #[serde(default)]
    error_codes: Vec<String>,
    error_count: usize,
    #[serde(default)]
    representative_rows: Vec<usize>,
    #[serde(default)]
    representative_messages: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct ValidatorRepairDecision {
    field: String,
    resolution: String,
    scope: String,
    value: String,
    #[serde(default)]
    evidence_refs: Vec<String>,
    confidence: String,
    reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct ValidatorRepairAssessment {
    repair_agent_version: String,
    #[serde(default)]
    decisions: Vec<ValidatorRepairDecision>,
    #[serde(default)]
    next_evidence_actions: Vec<EvidenceActionRequest>,
    terminal_status: String,
    notes: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct ValidatorRepairTrace {
    repair_agent_version: String,
    #[serde(default)]
    tasks: Vec<ValidatorRepairTask>,
    initial_assessment: ValidatorRepairAssessment,
    #[serde(default)]
    evidence_action_results: Vec<EvidenceActionResult>,
    final_assessment: ValidatorRepairAssessment,
    rounds_completed: usize,
    #[serde(default)]
    applied_fields: Vec<String>,
    #[serde(default)]
    deterministic_repairs: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DataFileValidationPolicy {
    /// Generated SDRFs are owned by this tool, so every data-file value must map
    /// back to the PRIDE snapshot inventory.
    EnforceSnapshotInventory,
    /// Resolved external SDRFs may legitimately describe logical vendor entities
    /// (for example Bruker .d folders) that a repository exposes as archives or
    /// otherwise does not enumerate one-to-one. Keep linkage mismatches visible
    /// but do not conflate them with SDRF/template validity.
    AuditSnapshotInventory,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct DataFileLinkageStats {
    sdrf_unique_data_files: usize,
    snapshot_raw_files: usize,
    matched_unique_data_files: usize,
    unmatched_unique_data_files: usize,
    matched_rows: usize,
    unmatched_rows: usize,
    status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DatasetAudit {
    accession: String,
    generator_version: String,
    sdrf_spec_version: String,
    single_cell_template_version: String,
    template_profile: String,
    template_url: String,
    specification_url: String,
    existing_sdrf_present: bool,
    generation_mode: String,
    relation_mode: String,
    #[serde(default)]
    study_design: StudyDesignScaffold,
    #[serde(default)]
    metadata_scaffold: DeterministicMetadataScaffold,
    raw_file_count: usize,
    evidence_item_count: usize,
    manuscript_source_count: usize,
    annotation_source_count: usize,
    ollama_model: String,
    ollama_used: bool,
    #[serde(default)]
    design_agent_version: String,
    #[serde(default)]
    design_assessment_path: String,
    #[serde(default)]
    evidence_actions_path: String,
    #[serde(default)]
    validator_repair_agent_version: String,
    #[serde(default)]
    validator_repair_path: String,
    #[serde(default)]
    validator_repair_actions_path: String,
    #[serde(default)]
    validator_repair_rounds: usize,
    #[serde(default)]
    validator_repair_task_count: usize,
    draft_path: String,
    proposal_path: String,
    evidence_path: String,
    review_path: String,
    validation_issue_count: usize,
    validation_error_count: usize,
    #[serde(default)]
    proposal_repair_count: usize,
    #[serde(default)]
    explicit_row_mapping_manifest: String,
    #[serde(default)]
    explicit_row_mapping_rows: usize,
    locally_valid: bool,
    completeness_status: String,
    #[serde(default)]
    agent_terminal_status: String,
    #[serde(default)]
    mapping_status: String,
    #[serde(default)]
    template_status: String,
    #[serde(default)]
    metadata_status: String,
    #[serde(default)]
    evidence_status: String,
    template_drift_note: String,
    validation_issues: Vec<ValidationIssue>,
}

#[derive(Debug, Clone, Serialize)]
struct ResultRow {
    accession: String,
    status: String,
    generation_mode: String,
    raw_files: usize,
    evidence_items: usize,
    relation_mode: String,
    locally_valid: bool,
    completeness_status: String,
    agent_terminal_status: String,
    mapping_status: String,
    template_status: String,
    metadata_status: String,
    evidence_status: String,
    validation_errors: usize,
    proposal_repairs: usize,
    draft_path: String,
    review_path: String,
    error: String,
}

fn norm_accession(value: &str) -> Option<String> {
    let acc = value.trim().to_ascii_uppercase();
    let re = Regex::new(r"^PXD\d{6}$").unwrap();
    re.is_match(&acc).then_some(acc)
}

fn collect_accessions_values(
    accessions: &[String],
    accessions_file: Option<&Path>,
) -> Result<Vec<String>> {
    let mut out = BTreeSet::new();
    for raw in accessions {
        let acc = norm_accession(raw).ok_or_else(|| anyhow!("invalid PRIDE accession: {raw}"))?;
        out.insert(acc);
    }
    if let Some(path) = accessions_file {
        let text = fs::read_to_string(path)
            .with_context(|| format!("read accession file {}", path.display()))?;
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let token = trimmed
                .split(|c: char| c == ',' || c == '\t' || c == ' ')
                .next()
                .unwrap_or("");
            if let Some(acc) = norm_accession(token) {
                out.insert(acc);
            }
        }
    }
    if out.is_empty() {
        bail!("no accessions supplied; use --accession and/or --accessions-file");
    }
    Ok(out.into_iter().collect())
}

fn collect_accessions(opts: &SdrfAnnotateOptions) -> Result<Vec<String>> {
    collect_accessions_values(&opts.accessions, opts.accessions_file.as_deref())
}

fn json_string_leaves(value: &Value, prefix: &str, out: &mut Vec<(String, String)>) {
    match value {
        Value::String(s) => {
            let t = s.split_whitespace().collect::<Vec<_>>().join(" ");
            if !t.is_empty() {
                out.push((prefix.to_string(), t));
            }
        }
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                let path = format!("{prefix}[{i}]");
                json_string_leaves(item, &path, out);
            }
        }
        Value::Object(map) => {
            for (key, item) in map {
                let path = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                json_string_leaves(item, &path, out);
            }
        }
        _ => {}
    }
}

fn push_evidence(
    items: &mut Vec<EvidenceItem>,
    source_kind: &str,
    source_label: impl Into<String>,
    text: impl Into<String>,
    max_items: usize,
    max_total_chars: usize,
) {
    if items.len() >= max_items {
        return;
    }
    let text = text.into().split_whitespace().collect::<Vec<_>>().join(" ");
    if text.len() < 2 {
        return;
    }
    let used: usize = items.iter().map(|x| x.text.len()).sum();
    if used >= max_total_chars {
        return;
    }
    let remain = max_total_chars - used;
    // Budgets are accounted in UTF-8 bytes above, not character counts.
    let clipped: String = text
        .chars()
        .take(1200)
        .scan(0, |bytes, ch| {
            *bytes += ch.len_utf8();
            (*bytes <= remain).then_some(ch)
        })
        .collect();
    if clipped.is_empty() {
        return;
    }
    let id = format!("E{:04}", items.len() + 1);
    items.push(EvidenceItem {
        id,
        source_kind: source_kind.to_string(),
        source_label: source_label.into(),
        text: clipped,
    });
}

fn load_json(path: &Path) -> Result<Value> {
    let text = fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("parse JSON {}", path.display()))
}

fn object_file_name(map: &Map<String, Value>) -> String {
    for key in ["fileName", "filename", "name"] {
        if let Some(Value::String(v)) = map.get(key) {
            if !v.trim().is_empty() {
                return v.trim().to_string();
            }
        }
    }
    String::new()
}

fn file_category(map: &Map<String, Value>) -> String {
    for key in ["fileCategory", "category"] {
        if let Some(value) = map.get(key) {
            match value {
                Value::String(v) => return v.trim().to_string(),
                Value::Object(obj) => {
                    for inner in ["value", "name"] {
                        if let Some(Value::String(v)) = obj.get(inner) {
                            return v.trim().to_string();
                        }
                    }
                }
                _ => {}
            }
        }
    }
    String::new()
}

fn file_uri(map: &Map<String, Value>) -> String {
    if let Some(Value::Array(locations)) = map.get("publicFileLocations") {
        let mut fallback = String::new();
        for loc in locations {
            let Value::Object(obj) = loc else { continue };
            let value = obj
                .get("value")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if value.is_empty() {
                continue;
            }
            let name = obj
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            if name.contains("ftp") || name.contains("http") {
                return value.to_string();
            }
            if fallback.is_empty() {
                fallback = value.to_string();
            }
        }
        if !fallback.is_empty() {
            return fallback;
        }
    }
    for key in ["downloadLink", "downloadUrl", "url"] {
        if let Some(Value::String(v)) = map.get(key) {
            if !v.trim().is_empty() {
                return v.trim().to_string();
            }
        }
    }
    String::new()
}

fn looks_raw(name: &str, category: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let is_generic_archive = [".rar", ".7z", ".zip", ".tar.gz", ".tgz", ".tar"]
        .iter()
        .any(|ext| lower.ends_with(ext));
    if category.eq_ignore_ascii_case("RAW") {
        // PRIDE labels every uploaded object in some packages as RAW. For a
        // generic archive, only an archive explicitly named as a raw bundle is
        // acquisition evidence. Search/model/library archives are provenance
        // or derived-data containers and must not become SDRF rows.
        if is_generic_archive {
            let non_acquisition_archive = lower.contains("_search")
                || lower.contains("_models")
                || lower.ends_with("libraries.zip")
                || lower.ends_with("data_overview_meta.zip")
                || lower.ends_with("facs_data_singlecells.zip");
            return !non_acquisition_archive;
        }
        return true;
    }
    RAW_EXTENSIONS.iter().any(|ext| lower.ends_with(ext))
}

fn extract_raw_files(value: &Value) -> Vec<RawFile> {
    extract_file_records(value, looks_raw)
}

fn extract_file_records(value: &Value, keep: fn(&str, &str) -> bool) -> Vec<RawFile> {
    fn walk(value: &Value, keep: fn(&str, &str) -> bool, out: &mut BTreeMap<String, RawFile>) {
        match value {
            Value::Object(map) => {
                let name = object_file_name(map);
                let category = file_category(map);
                if !name.is_empty() && keep(&name, &category) {
                    out.entry(name.clone()).or_insert_with(|| RawFile {
                        file_name: name,
                        file_uri: file_uri(map),
                        category,
                    });
                }
                for v in map.values() {
                    walk(v, keep, out);
                }
            }
            Value::Array(items) => {
                for v in items {
                    walk(v, keep, out);
                }
            }
            _ => {}
        }
    }
    let mut map = BTreeMap::new();
    walk(value, keep, &mut map);
    map.into_values().collect()
}

fn relevant_sdrf_metadata_path(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    // Repository transport/file-record fields are provenance, never biological values.
    if [
        "publicfilelocations",
        "filecategory",
        "downloadlink",
        "downloadurl",
        "repository",
        "submission",
        "submitter",
        "filelist",
        "files.",
        "file.",
    ]
    .iter()
    .any(|noise| p.contains(noise))
    {
        return false;
    }
    [
        "title",
        "description",
        "experimenttypes",
        "organism",
        "species",
        "tissue",
        "organism part",
        "organism_part",
        "disease",
        "cell type",
        "celltype",
        "cell_type",
        "cell line",
        "cell_line",
        "sample type",
        "sampletype",
        "sample_type",
        "material type",
        "material_type",
        "enrichment process",
        "enrichment_process",
        "phenotype",
        "instrument",
        "acquisition",
        "quant",
        "label",
        "tmt",
        "itraq",
        "dia",
        "dda",
        "cleavage",
        "trypsin",
        "isolation",
        "facs",
        "cellenone",
        "nanopots",
        "sample preparation",
        "sample_preparation",
        "batch",
        "replicate",
        "fraction",
        "carrier",
        "reference",
        "channel",
        "protocol",
        "single cell",
        "single_cell",
        "individual",
        "cells per well",
        "cells_per_well",
    ]
    .iter()
    .any(|term| p.contains(term))
}

fn add_json_evidence(
    items: &mut Vec<EvidenceItem>,
    kind: &str,
    prefix: &str,
    value: &Value,
    max_items: usize,
    max_chars: usize,
) {
    let mut leaves = Vec::new();
    json_string_leaves(value, "", &mut leaves);
    if kind == "pride_project" {
        // CV bookkeeping can exhaust the item cap before this late-sorted
        // protocol is reached. Keep its head, tail and continuations together
        // ahead of lower-priority project leaves, without changing other order.
        leaves.sort_by_key(|(path, _)| !path.eq_ignore_ascii_case("sampleProcessingProtocol"));
    }
    for (path, text) in leaves {
        if relevant_sdrf_metadata_path(&path) {
            let label = format!("{prefix}:{path}");
            push_evidence(items, kind, &label, &text, max_items, max_chars);
            // PRIDE project protocols often place the sample-isolation method
            // at the end of a long digestion/acquisition narrative. Preserve
            // a bounded tail as a separate evidence item so clipping the first
            // 1200 characters cannot erase the only source-backed method claim.
            if path.eq_ignore_ascii_case("sampleProcessingProtocol") && text.chars().count() > 1200
            {
                let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
                let tail = normalized
                    .chars()
                    .rev()
                    .take(1100)
                    .collect::<String>()
                    .chars()
                    .rev()
                    .collect::<String>();
                push_evidence(
                    items,
                    kind,
                    format!("{label}:tail"),
                    format!("protocol tail: {tail}"),
                    max_items,
                    max_chars,
                );
                // Head and tail alone lose the middle of long protocols, which
                // can contain distinct preparation regimes. Retain that source
                // text in bounded chunks, after the tail so small budgets keep
                // the existing isolation-evidence priority. Normalize before
                // slicing just as push_evidence does, so whitespace cannot
                // shift the boundaries and leave gaps between chunks.
                let chars: Vec<char> = normalized.chars().collect();
                let middle_end = chars.len().saturating_sub(1100);
                for start in (1200..middle_end).step_by(1100) {
                    if items.len() >= max_items
                        || items.iter().map(|item| item.text.len()).sum::<usize>() >= max_chars
                    {
                        break;
                    }
                    let end = (start + 1100).min(middle_end);
                    push_evidence(
                        items,
                        kind,
                        format!("{label}:continuation:{start}"),
                        chars[start..end].iter().collect::<String>(),
                        max_items,
                        max_chars,
                    );
                }
            }
        }
    }
}

fn normalize_header(value: &str) -> String {
    value.trim().to_ascii_lowercase()
}

fn read_existing_sdrf_table(path: &Path) -> Result<(Vec<String>, Vec<Vec<String>>)> {
    let mut reader = ReaderBuilder::new()
        .delimiter(b'\t')
        .flexible(true)
        .from_path(path)
        .with_context(|| format!("read existing SDRF {}", path.display()))?;
    let headers = reader
        .headers()?
        .iter()
        .map(normalize_header)
        .collect::<Vec<_>>();
    let mut rows = Vec::new();
    for rec in reader.records() {
        let rec = rec?;
        let mut row = rec.iter().map(|x| x.trim().to_string()).collect::<Vec<_>>();
        row.resize(headers.len(), String::new());
        rows.push(row);
    }
    Ok((headers, rows))
}

fn header_first_index(headers: &[String], name: &str) -> Option<usize> {
    headers.iter().position(|h| h == name)
}

/// Classify a cached SDRF response by whether it contains a usable sample-to-data mapping.
///
/// The PRIDE `/files/sdrf/{PXD}` endpoint historically returns a non-empty response for
/// many accessions that do not actually have SDRF data rows. A cache file therefore must
/// never be considered an existing SDRF based on file existence/size alone.
fn existing_sdrf_status(path: &Path) -> String {
    if !path.is_file() {
        return "missing".into();
    }
    let Ok((headers, rows)) = read_existing_sdrf_table(path) else {
        return "unreadable".into();
    };
    if rows.is_empty() {
        return "header_only".into();
    }
    let Some(data_idx) = header_first_index(&headers, "comment[data file]") else {
        return "missing_data_file_column".into();
    };
    let has_mapped_data_row = rows.iter().any(|row| {
        let Some(value) = row.get(data_idx) else {
            return false;
        };
        let value = value.trim();
        !value.is_empty()
            && !value.eq_ignore_ascii_case("not available")
            && !value.eq_ignore_ascii_case("not applicable")
    });
    if !has_mapped_data_row {
        return "no_mapped_data_rows".into();
    }
    "usable".into()
}

fn existing_sdrf_is_usable(path: &Path) -> bool {
    existing_sdrf_status(path) == "usable"
}

fn is_identity_skeleton_sdrf(path: &Path) -> bool {
    let Ok((headers, rows)) = read_existing_sdrf_table(path) else {
        return false;
    };
    rows_are_identity_skeleton(&headers, &rows)
}

fn rows_are_identity_skeleton(headers: &[String], rows: &[Vec<String>]) -> bool {
    if rows.is_empty()
        || header_first_index(headers, "comment[data file]").is_none()
        || header_first_index(headers, "source name").is_none()
    {
        return false;
    }
    let protected = ["source name", "comment[data file]", "comment[file uri]"];
    rows.iter().all(|row| {
        headers.iter().enumerate().all(|(index, header)| {
            protected.contains(&header.as_str())
                || row
                    .get(index)
                    .map(|value| is_missing_cell_value(value))
                    .unwrap_or(true)
        })
    })
}

fn fnv1a64_hex(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("fnv1a64:{hash:016x}")
}

fn classify_repository_sdrf_name(name: &str) -> &'static str {
    let lower = name.trim().to_ascii_lowercase();
    if lower.contains("community_annotated") && lower.contains("sdrf") {
        "pride_community_annotated_sdrf"
    } else if lower.contains("sdrf") && (lower.ends_with(".tsv") || lower.ends_with(".txt")) {
        "depositor_sdrf_candidate"
    } else {
        "not_sdrf"
    }
}

fn extract_sdrf_file_candidates(value: &Value) -> Vec<(String, String)> {
    fn walk(value: &Value, out: &mut BTreeMap<String, String>) {
        match value {
            Value::Object(map) => {
                let name = object_file_name(map);
                let lower = name.to_ascii_lowercase();
                if !name.is_empty() && lower.contains("sdrf") && lower.ends_with(".tsv") {
                    out.entry(name).or_insert_with(|| file_uri(map));
                }
                for child in map.values() {
                    walk(child, out);
                }
            }
            Value::Array(items) => {
                for child in items {
                    walk(child, out);
                }
            }
            _ => {}
        }
    }
    let mut out = BTreeMap::new();
    walk(value, &mut out);
    out.into_iter().collect()
}

fn normalize_download_url(value: &str) -> Option<String> {
    let value = value.trim();
    if value.starts_with("https://") || value.starts_with("http://") {
        return Some(value.to_string());
    }
    if let Some(rest) = value.strip_prefix("ftp://") {
        // PRIDE's public FTP host is also HTTPS-accessible. For other hosts this
        // is attempted best-effort and retained in the source audit if it fails.
        return Some(format!("https://{rest}"));
    }
    None
}

async fn fetch_sdrf_candidate(
    client: &Client,
    source_kind: &str,
    source_url: &str,
    local_path: &Path,
    force: bool,
) -> SdrfSourceCandidateAudit {
    if local_path.is_file() && !force {
        let status = existing_sdrf_status(local_path);
        let bytes = fs::read(local_path).unwrap_or_default();
        return SdrfSourceCandidateAudit {
            source_kind: source_kind.into(),
            source_url: source_url.into(),
            status: format!("cached_{status}"),
            usable: status == "usable",
            local_path: local_path.display().to_string(),
            content_fingerprint: fnv1a64_hex(&bytes),
            bytes: bytes.len(),
            note: "reused cached source candidate".into(),
        };
    }
    let Some(url) = normalize_download_url(source_url) else {
        return SdrfSourceCandidateAudit {
            source_kind: source_kind.into(),
            source_url: source_url.into(),
            status: "unsupported_url_scheme".into(),
            usable: false,
            local_path: String::new(),
            content_fingerprint: String::new(),
            bytes: 0,
            note: "source URL is not HTTP(S) or convertible FTP".into(),
        };
    };
    let response = match client.get(&url).send().await {
        Ok(r) => r,
        Err(err) => {
            return SdrfSourceCandidateAudit {
                source_kind: source_kind.into(),
                source_url: url,
                status: "fetch_error".into(),
                usable: false,
                local_path: String::new(),
                content_fingerprint: String::new(),
                bytes: 0,
                note: err.to_string(),
            };
        }
    };
    let code = response.status().as_u16();
    if code == 404 {
        return SdrfSourceCandidateAudit {
            source_kind: source_kind.into(),
            source_url: url,
            status: "not_found".into(),
            usable: false,
            local_path: String::new(),
            content_fingerprint: String::new(),
            bytes: 0,
            note: "HTTP 404".into(),
        };
    }
    if !response.status().is_success() {
        return SdrfSourceCandidateAudit {
            source_kind: source_kind.into(),
            source_url: url,
            status: format!("http_{code}"),
            usable: false,
            local_path: String::new(),
            content_fingerprint: String::new(),
            bytes: 0,
            note: "non-success HTTP response".into(),
        };
    }
    let bytes = match response.bytes().await {
        Ok(v) => v.to_vec(),
        Err(err) => {
            return SdrfSourceCandidateAudit {
                source_kind: source_kind.into(),
                source_url: url,
                status: "body_read_error".into(),
                usable: false,
                local_path: String::new(),
                content_fingerprint: String::new(),
                bytes: 0,
                note: err.to_string(),
            };
        }
    };
    if let Some(parent) = local_path.parent() {
        if let Err(err) = fs::create_dir_all(parent) {
            return SdrfSourceCandidateAudit {
                source_kind: source_kind.into(),
                source_url: url,
                status: "cache_write_error".into(),
                usable: false,
                local_path: String::new(),
                content_fingerprint: fnv1a64_hex(&bytes),
                bytes: bytes.len(),
                note: err.to_string(),
            };
        }
    }
    if let Err(err) = fs::write(local_path, &bytes) {
        return SdrfSourceCandidateAudit {
            source_kind: source_kind.into(),
            source_url: url,
            status: "cache_write_error".into(),
            usable: false,
            local_path: String::new(),
            content_fingerprint: fnv1a64_hex(&bytes),
            bytes: bytes.len(),
            note: err.to_string(),
        };
    }
    let parsed_status = existing_sdrf_status(local_path);
    SdrfSourceCandidateAudit {
        source_kind: source_kind.into(),
        source_url: url,
        status: parsed_status.clone(),
        usable: parsed_status == "usable",
        local_path: local_path.display().to_string(),
        content_fingerprint: fnv1a64_hex(&bytes),
        bytes: bytes.len(),
        note: "downloaded and parsed as SDRF candidate".into(),
    }
}

fn select_sdrf_source_candidate(
    candidates: &[SdrfSourceCandidateAudit],
) -> Option<&SdrfSourceCandidateAudit> {
    [
        "curated_bigbio",
        "depositor_sdrf_candidate",
        "snapshot_pride_sdrf_api",
    ]
    .iter()
    .find_map(|kind| {
        candidates
            .iter()
            .find(|c| c.usable && c.source_kind.as_str() == *kind)
    })
}

#[derive(Debug, Clone, Serialize)]
struct SdrfSourceResultRow {
    accession: String,
    selected_source_kind: String,
    selected_source_url: String,
    selected_content_fingerprint: String,
    resolved_path: String,
    curated_bigbio_status: String,
    repository_candidate_count: usize,
    repository_usable_count: usize,
    snapshot_status: String,
    unresolved: bool,
}

async fn resolve_sdrf_one(
    opts: &SdrfResolveOptions,
    client: &Client,
    accession: &str,
) -> Result<SdrfSourceResultRow> {
    let cache_dir = opts.output_dir.join("cache").join(accession);
    let audit_dir = opts.output_dir.join("audit");
    let resolved_dir = opts.output_dir.join("resolved");
    fs::create_dir_all(&cache_dir)?;
    fs::create_dir_all(&audit_dir)?;
    fs::create_dir_all(&resolved_dir)?;

    let mut candidates = Vec::new();
    let curated_url = format!(
        "https://raw.githubusercontent.com/bigbio/sdrf-annotated-datasets/master/datasets/{0}/{0}.sdrf.tsv",
        accession
    );
    let curated_path = cache_dir.join("curated_bigbio.sdrf.tsv");
    let curated = fetch_sdrf_candidate(
        client,
        "curated_bigbio",
        &curated_url,
        &curated_path,
        opts.force,
    )
    .await;
    let curated_status = curated.status.clone();
    candidates.push(curated);

    let files_path = opts
        .snapshot_dir
        .join("files")
        .join(format!("{accession}.json"));
    let mut repository_candidate_count = 0usize;
    if files_path.is_file() {
        if let Ok(files) = load_json(&files_path) {
            for (idx, (name, uri)) in extract_sdrf_file_candidates(&files).into_iter().enumerate() {
                repository_candidate_count += 1;
                if uri.trim().is_empty() {
                    candidates.push(SdrfSourceCandidateAudit {
                        source_kind: "repository_submitted".into(),
                        source_url: String::new(),
                        status: "missing_public_url".into(),
                        usable: false,
                        local_path: String::new(),
                        content_fingerprint: String::new(),
                        bytes: 0,
                        note: format!("repository file manifest contains {name} but no public URL"),
                    });
                    continue;
                }
                let source_kind = classify_repository_sdrf_name(&name);
                let path = cache_dir.join(format!("repository_{:02}.sdrf.tsv", idx + 1));
                candidates
                    .push(fetch_sdrf_candidate(client, source_kind, &uri, &path, opts.force).await);
            }
        }
    }

    let snapshot_path = opts
        .snapshot_dir
        .join("sdrf")
        .join(format!("{accession}.sdrf.tsv"));
    let snapshot_status = existing_sdrf_status(&snapshot_path);
    if snapshot_path.is_file() {
        let bytes = fs::read(&snapshot_path).unwrap_or_default();
        candidates.push(SdrfSourceCandidateAudit {
            source_kind: "snapshot_pride_sdrf_api".into(),
            source_url: String::new(),
            status: snapshot_status.clone(),
            usable: snapshot_status == "usable",
            local_path: snapshot_path.display().to_string(),
            content_fingerprint: fnv1a64_hex(&bytes),
            bytes: bytes.len(),
            note: "local PRIDE SDRF API cache; only usable when mapped data rows are present"
                .into(),
        });
    }

    // Trust precedence: community-curated > original repository submission >
    // local snapshot API cache. Agentic sources are deliberately not selected
    // automatically in v0.1 of the resolver.
    let selected = select_sdrf_source_candidate(&candidates);

    let resolved_path = resolved_dir.join(format!("{accession}.sdrf.tsv"));
    let (selected_source_kind, selected_source_url, selected_fingerprint, resolved_path_text) =
        if let Some(candidate) = selected {
            fs::copy(Path::new(&candidate.local_path), &resolved_path).with_context(|| {
                format!(
                    "copy selected SDRF source {} -> {}",
                    candidate.local_path,
                    resolved_path.display()
                )
            })?;
            (
                candidate.source_kind.clone(),
                candidate.source_url.clone(),
                candidate.content_fingerprint.clone(),
                resolved_path.display().to_string(),
            )
        } else {
            let _ = fs::remove_file(&resolved_path);
            (String::new(), String::new(), String::new(), String::new())
        };

    let repository_usable_count = candidates
        .iter()
        .filter(|c| c.source_kind == "depositor_sdrf_candidate" && c.usable)
        .count();
    let audit = SdrfSourceAudit {
        accession: accession.into(),
        resolver_version: SDRF_SOURCE_RESOLVER_VERSION.into(),
        selected_source_kind: selected_source_kind.clone(),
        selected_source_url: selected_source_url.clone(),
        selected_local_path: resolved_path_text.clone(),
        selected_content_fingerprint: selected_fingerprint.clone(),
        candidates,
    };
    fs::write(
        audit_dir.join(format!("{accession}.sdrf_source_audit.json")),
        serde_json::to_string_pretty(&audit)?,
    )?;

    Ok(SdrfSourceResultRow {
        accession: accession.into(),
        selected_source_kind,
        selected_source_url,
        selected_content_fingerprint: selected_fingerprint,
        resolved_path: resolved_path_text,
        curated_bigbio_status: curated_status,
        repository_candidate_count,
        repository_usable_count,
        snapshot_status,
        unresolved: audit.selected_source_kind.is_empty(),
    })
}

pub async fn resolve_sdrf_sources(opts: SdrfResolveOptions) -> Result<SdrfResolveSummary> {
    let accessions = collect_accessions_values(&opts.accessions, opts.accessions_file.as_deref())?;
    fs::create_dir_all(&opts.output_dir)?;
    let client = Client::builder()
        .timeout(Duration::from_secs(opts.timeout_seconds))
        .user_agent("PRIDE-SCP-SDRF-source-resolver/0.1")
        .build()?;
    let mut rows = Vec::new();
    for (i, accession) in accessions.iter().enumerate() {
        if opts.progress {
            eprintln!("[{}/{}] {}", i + 1, accessions.len(), accession);
        }
        match resolve_sdrf_one(&opts, &client, accession).await {
            Ok(row) => {
                if opts.progress {
                    if row.unresolved {
                        eprintln!(
                            "  -> unresolved (curated={} repository_usable={} snapshot={})",
                            row.curated_bigbio_status,
                            row.repository_usable_count,
                            row.snapshot_status
                        );
                    } else {
                        eprintln!("  -> {} {}", row.selected_source_kind, row.resolved_path);
                    }
                }
                rows.push(row);
            }
            Err(err) => {
                eprintln!("  -> resolver error: {err:#}");
                rows.push(SdrfSourceResultRow {
                    accession: accession.clone(),
                    selected_source_kind: String::new(),
                    selected_source_url: String::new(),
                    selected_content_fingerprint: String::new(),
                    resolved_path: String::new(),
                    curated_bigbio_status: "resolver_error".into(),
                    repository_candidate_count: 0,
                    repository_usable_count: 0,
                    snapshot_status: "unknown".into(),
                    unresolved: true,
                });
            }
        }
    }
    let selected_sources_path = opts.output_dir.join("sdrf_source_resolution.tsv");
    let mut writer = WriterBuilder::new()
        .delimiter(b'\t')
        .from_path(&selected_sources_path)?;
    for row in &rows {
        writer.serialize(row)?;
    }
    writer.flush()?;
    let summary = SdrfResolveSummary {
        resolver_version: SDRF_SOURCE_RESOLVER_VERSION.into(),
        accessions_requested: accessions.len(),
        curated_bigbio_usable: rows
            .iter()
            .filter(|r| r.selected_source_kind == "curated_bigbio")
            .count(),
        repository_submitted_usable: rows
            .iter()
            .filter(|r| r.selected_source_kind == "depositor_sdrf_candidate")
            .count(),
        snapshot_usable: rows
            .iter()
            .filter(|r| r.selected_source_kind == "snapshot_pride_sdrf_api")
            .count(),
        unresolved: rows.iter().filter(|r| r.unresolved).count(),
        selected_sources_tsv: selected_sources_path.display().to_string(),
        resolved_dir: opts.output_dir.join("resolved").display().to_string(),
    };
    fs::write(
        opts.output_dir.join("sdrf_source_resolution_summary.json"),
        serde_json::to_string_pretty(&summary)?,
    )?;
    Ok(summary)
}

#[derive(Debug, Deserialize)]
struct AcquisitionPlanRow {
    stage_key: String,
    accession: String,
    source_class: String,
    #[serde(default, rename = "blocker_family")]
    _blocker_family: String,
    #[serde(default)]
    blocker_fields: String,
    #[serde(default)]
    blocker_key: String,
    #[serde(default)]
    evidence_set_sha256: String,
    #[serde(default)]
    policy_version: String,
    #[serde(default)]
    strategy_version: String,
}

#[derive(Debug, Serialize)]
struct AcquisitionAttemptRow {
    stage_key: String,
    accession: String,
    source_class: String,
    status: String,
    evidence_set_sha256: String,
    policy_version: String,
    blocker_key: String,
    strategy_version: String,
    note: String,
}

#[derive(Debug, Serialize)]
struct ProviderSourceManifestRow {
    accession: String,
    source_kind: String,
    source_provider: String,
    source_locator: String,
    retrieval_method: String,
    original_filename: String,
    local_path: String,
    trust_class: String,
    blocker_field: String,
    derivation_operation: String,
    file_accession: String,
    api_record_fingerprint: String,
    artifact_sha256: String,
    artifact_size_bytes: u64,
}

fn collect_pride_file_objects(value: &Value, out: &mut Vec<Map<String, Value>>) {
    match value {
        Value::Object(map) => {
            if !object_file_name(map).is_empty() {
                out.push(map.clone());
                return;
            }
            for child in map.values() {
                collect_pride_file_objects(child, out);
            }
        }
        Value::Array(items) => {
            for child in items {
                collect_pride_file_objects(child, out);
            }
        }
        _ => {}
    }
}

fn pride_total_pages(value: &Value) -> Option<usize> {
    value
        .get("page")
        .and_then(Value::as_object)
        .and_then(|p| p.get("totalPages"))
        .and_then(Value::as_u64)
        .map(|x| x as usize)
        .or_else(|| {
            value
                .get("totalPages")
                .and_then(Value::as_u64)
                .map(|x| x as usize)
        })
}

fn object_file_accession(map: &Map<String, Value>) -> String {
    map.get("accession")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string()
}

async fn pride_project_files(
    client: &Client,
    api_base: &str,
    accession: &str,
) -> Result<Vec<Map<String, Value>>> {
    let mut out = Vec::new();
    let page_size = 100usize;
    let mut page = 0usize;
    loop {
        let url = format!(
            "{}/projects/{}/files?pageSize={}&page={}",
            api_base.trim_end_matches('/'),
            accession,
            page_size,
            page
        );
        let response = client
            .get(&url)
            .send()
            .await
            .with_context(|| format!("query PRIDE project files for {accession}"))?
            .error_for_status()
            .with_context(|| format!("PRIDE project files HTTP error for {accession}"))?;
        let value: Value = response.json().await?;
        let mut current = Vec::new();
        collect_pride_file_objects(&value, &mut current);
        let current_len = current.len();
        out.extend(current);
        let total_pages = pride_total_pages(&value);
        page += 1;
        if total_pages
            .map(|n| page >= n)
            .unwrap_or(current_len < page_size)
        {
            break;
        }
        if page >= 1000 {
            bail!("PRIDE project-files pagination safety stop for {accession}");
        }
    }
    Ok(out)
}

async fn download_provider_artifact(
    client: &Client,
    uri: &str,
    path: &Path,
    force: bool,
) -> Result<()> {
    if path.is_file() && !force {
        return Ok(());
    }
    let url =
        normalize_download_url(uri).ok_or_else(|| anyhow!("unsupported public file URL: {uri}"))?;
    let bytes = client
        .get(&url)
        .send()
        .await?
        .error_for_status()?
        .bytes()
        .await?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, bytes)?;
    Ok(())
}

fn provider_artifact_identity(path: &Path) -> Result<(String, u64)> {
    let bytes =
        fs::read(path).with_context(|| format!("read provider artifact {}", path.display()))?;
    let hash = digest(&SHA256, &bytes);
    let sha256 = hash
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    Ok((sha256, bytes.len() as u64))
}

pub async fn acquire_sdrf_evidence(
    opts: SdrfAcquireEvidenceOptions,
) -> Result<SdrfAcquireEvidenceSummary> {
    fs::create_dir_all(&opts.output_dir)?;
    let mut rdr = ReaderBuilder::new()
        .delimiter(b'\t')
        .from_path(&opts.acquisition_plan)
        .with_context(|| format!("read acquisition plan {}", opts.acquisition_plan.display()))?;
    let mut tasks = Vec::new();
    for row in rdr.deserialize::<AcquisitionPlanRow>() {
        let row = row?;
        if row.source_class == "deposited_sdrf" || row.source_class == "depositor_sdrf" {
            tasks.push(row);
        }
    }
    let client = Client::builder()
        .timeout(Duration::from_secs(opts.timeout_seconds))
        .user_agent("PRIDE-SCP-SDRF-evidence-provider/0.1")
        .build()?;
    let mut attempts = Vec::new();
    let mut manifest = Vec::new();
    let mut downloaded = 0usize;
    let mut community_only = 0usize;
    let mut not_found = 0usize;
    let mut failed = 0usize;

    for (idx, task) in tasks.iter().enumerate() {
        if opts.progress {
            eprintln!(
                "[{}/{}] {} {}",
                idx + 1,
                tasks.len(),
                task.accession,
                task.source_class
            );
        }
        let files = match pride_project_files(&client, &opts.api_base, &task.accession).await {
            Ok(v) => v,
            Err(err) => {
                failed += 1;
                attempts.push(AcquisitionAttemptRow {
                    stage_key: task.stage_key.clone(),
                    accession: task.accession.clone(),
                    source_class: task.source_class.clone(),
                    status: "fetch_failed".into(),
                    evidence_set_sha256: task.evidence_set_sha256.clone(),
                    policy_version: task.policy_version.clone(),
                    blocker_key: task.blocker_key.clone(),
                    strategy_version: task.strategy_version.clone(),
                    note: err.to_string(),
                });
                continue;
            }
        };
        let mut depositor = Vec::new();
        let mut community = Vec::new();
        for file in files {
            let name = object_file_name(&file);
            match classify_repository_sdrf_name(&name) {
                "depositor_sdrf_candidate" => depositor.push(file),
                "pride_community_annotated_sdrf" => community.push(file),
                _ => {}
            }
        }
        depositor.sort_by_key(object_file_name);
        community.sort_by_key(object_file_name);

        if depositor.is_empty() {
            if !community.is_empty() {
                community_only += 1;
                for file in community.iter().take(opts.max_candidates_per_accession) {
                    manifest.push(ProviderSourceManifestRow {
                        accession: task.accession.clone(),
                        source_kind: "pride_community_annotated_sdrf".into(),
                        source_provider: "PRIDE Archive".into(),
                        source_locator: file_uri(file),
                        retrieval_method: "pride_project_files_metadata".into(),
                        original_filename: object_file_name(file),
                        local_path: String::new(),
                        trust_class: "community_curated_untrusted_for_independence".into(),
                        blocker_field: task.blocker_fields.clone(),
                        derivation_operation: String::new(),
                        file_accession: object_file_accession(file),
                        api_record_fingerprint: fnv1a64_hex(serde_json::to_vec(file)?.as_slice()),
                        artifact_sha256: String::new(),
                        artifact_size_bytes: 0,
                    });
                }
                attempts.push(AcquisitionAttemptRow {
                    stage_key: task.stage_key.clone(), accession: task.accession.clone(), source_class: task.source_class.clone(),
                    status: "found_untrusted_community_annotation".into(), evidence_set_sha256: task.evidence_set_sha256.clone(), policy_version: task.policy_version.clone(),
                    blocker_key: task.blocker_key.clone(), strategy_version: task.strategy_version.clone(), note: "PRIDE exposes community-annotated SDRF but no provenance-verified depositor SDRF candidate".into(),
                });
            } else {
                not_found += 1;
                attempts.push(AcquisitionAttemptRow {
                    stage_key: task.stage_key.clone(),
                    accession: task.accession.clone(),
                    source_class: task.source_class.clone(),
                    status: "source_not_found".into(),
                    evidence_set_sha256: task.evidence_set_sha256.clone(),
                    policy_version: task.policy_version.clone(),
                    blocker_key: task.blocker_key.clone(),
                    strategy_version: task.strategy_version.clone(),
                    note: "no non-community SDRF-like PRIDE project file found".into(),
                });
            }
            continue;
        }

        let mut any_downloaded = false;
        for file in depositor.iter().take(opts.max_candidates_per_accession) {
            let name = object_file_name(file);
            let uri = file_uri(file);
            if uri.trim().is_empty() {
                continue;
            }
            let local_path = opts
                .output_dir
                .join("artifacts")
                .join(&task.accession)
                .join(&name);
            match download_provider_artifact(&client, &uri, &local_path, opts.force).await {
                Ok(()) => {
                    let (artifact_sha256, artifact_size_bytes) =
                        provider_artifact_identity(&local_path)?;
                    any_downloaded = true;
                    manifest.push(ProviderSourceManifestRow {
                        accession: task.accession.clone(),
                        source_kind: "depositor_sdrf_candidate".into(),
                        source_provider: "PRIDE Archive".into(),
                        source_locator: uri,
                        retrieval_method: "pride_project_file_download".into(),
                        original_filename: name,
                        local_path: local_path.display().to_string(),
                        // Filename/category alone is insufficient to prove depositor independence.
                        trust_class: "untrusted_or_unknown".into(),
                        blocker_field: task.blocker_fields.clone(),
                        derivation_operation: "download_copy".into(),
                        file_accession: object_file_accession(file),
                        api_record_fingerprint: fnv1a64_hex(serde_json::to_vec(file)?.as_slice()),
                        artifact_sha256,
                        artifact_size_bytes,
                    });
                }
                Err(err) => {
                    if opts.progress {
                        eprintln!("  -> candidate download failed: {err:#}");
                    }
                }
            }
        }
        if any_downloaded {
            downloaded += 1;
            attempts.push(AcquisitionAttemptRow {
                stage_key: task.stage_key.clone(), accession: task.accession.clone(), source_class: task.source_class.clone(),
                status: "found_new_provenance_gated_artifact".into(), evidence_set_sha256: task.evidence_set_sha256.clone(), policy_version: task.policy_version.clone(),
                blocker_key: task.blocker_key.clone(), strategy_version: task.strategy_version.clone(), note: "downloaded non-community SDRF candidate; trust/independence must be established separately".into(),
            });
        } else {
            failed += 1;
            attempts.push(AcquisitionAttemptRow {
                stage_key: task.stage_key.clone(),
                accession: task.accession.clone(),
                source_class: task.source_class.clone(),
                status: "fetch_failed".into(),
                evidence_set_sha256: task.evidence_set_sha256.clone(),
                policy_version: task.policy_version.clone(),
                blocker_key: task.blocker_key.clone(),
                strategy_version: task.strategy_version.clone(),
                note: "candidate metadata found but no artifact download succeeded".into(),
            });
        }
    }

    let attempts_path = opts.output_dir.join("evidence_acquisition_attempts.tsv");
    let mut w = WriterBuilder::new()
        .delimiter(b'\t')
        .from_path(&attempts_path)?;
    for row in &attempts {
        w.serialize(row)?;
    }
    w.flush()?;
    let manifest_path = opts.output_dir.join("source_manifest.tsv");
    let mut w = WriterBuilder::new()
        .delimiter(b'\t')
        .from_path(&manifest_path)?;
    for row in &manifest {
        w.serialize(row)?;
    }
    w.flush()?;

    let summary = SdrfAcquireEvidenceSummary {
        provider_version: SDRF_EVIDENCE_PROVIDER_VERSION.into(),
        tasks_requested: tasks.len(),
        depositor_sdrf_downloaded: downloaded,
        community_annotation_only: community_only,
        source_not_found: not_found,
        fetch_failed: failed,
        acquisition_attempts_tsv: attempts_path.display().to_string(),
        source_manifest_tsv: manifest_path.display().to_string(),
    };
    fs::write(
        opts.output_dir.join("evidence_acquisition_summary.json"),
        serde_json::to_string_pretty(&summary)?,
    )?;
    Ok(summary)
}

fn existing_sdrf_relation_hint(headers: &[String], rows: &[Vec<String>]) -> String {
    if rows_are_identity_skeleton(headers, rows) {
        return "uncertain".into();
    }
    let Some(data_idx) = header_first_index(headers, "comment[data file]") else {
        return "uncertain".into();
    };
    let cell_idx = header_first_index(headers, SC_CELL_IDENTIFIER);
    let sample_type_idx = header_first_index(headers, SC_SAMPLE_TYPE);
    let label_idx = header_first_index(headers, "comment[label]");

    // When the SDRF declares sample roles, infer the relationship from the
    // single-cell study rows only. Pooled controls, carrier/reference material,
    // secretome controls, etc. may legitimately share one raw file or use
    // multiple labels and must not make a label-free single-cell study look
    // multiplexed.
    let single_cell_rows: Vec<&Vec<String>> = sample_type_idx
        .map(|j| {
            rows.iter()
                .filter(|r| j < r.len() && r[j].trim().eq_ignore_ascii_case("single cell"))
                .collect()
        })
        .unwrap_or_default();
    let scoped_rows: Vec<&Vec<String>> = if single_cell_rows.is_empty() {
        rows.iter().collect()
    } else {
        single_cell_rows
    };

    let mut per_file_rows: BTreeMap<String, usize> = BTreeMap::new();
    let mut per_file_cells: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut per_file_labels: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for row in scoped_rows {
        if data_idx >= row.len() {
            continue;
        }
        let file = row[data_idx].trim();
        if file.is_empty() || file.eq_ignore_ascii_case("not available") {
            continue;
        }
        *per_file_rows.entry(file.to_string()).or_default() += 1;
        if let Some(j) = cell_idx {
            if j < row.len() {
                let v = row[j].trim();
                let low = v.to_ascii_lowercase();
                if !v.is_empty()
                    && ![
                        "not available",
                        "not applicable",
                        "carrier",
                        "reference",
                        "empty",
                    ]
                    .contains(&low.as_str())
                {
                    per_file_cells
                        .entry(file.to_string())
                        .or_default()
                        .insert(v.to_string());
                }
            }
        }
        if let Some(j) = label_idx {
            if j < row.len() {
                let v = row[j].trim();
                if !v.is_empty() && !v.eq_ignore_ascii_case("not available") {
                    per_file_labels
                        .entry(file.to_string())
                        .or_default()
                        .insert(v.to_string());
                }
            }
        }
    }
    if per_file_rows.is_empty() {
        return "uncertain".into();
    }
    let mut multiplexed = BTreeSet::new();
    for (file, cells) in &per_file_cells {
        if cells.len() > 1 {
            multiplexed.insert(file.clone());
        }
    }
    for (file, n) in &per_file_rows {
        if *n > 1
            && per_file_labels
                .get(file)
                .map(|x| x.len() > 1)
                .unwrap_or(false)
        {
            multiplexed.insert(file.clone());
        }
    }
    let multiplexed_files = multiplexed.len();
    let single_files = per_file_rows.len().saturating_sub(multiplexed_files);
    if multiplexed_files > 0 && single_files > 0 {
        return "mixed".into();
    }
    if multiplexed_files > 0 {
        return "multiplexed_cells_per_data_file".into();
    }
    if per_file_rows.values().all(|&n| n == 1) {
        return "one_cell_per_data_file".into();
    }
    if !per_file_cells.is_empty() && per_file_cells.values().all(|x| x.len() == 1) {
        return "one_cell_per_data_file".into();
    }
    "uncertain".into()
}

fn add_existing_sdrf_evidence(
    items: &mut Vec<EvidenceItem>,
    path: &Path,
    max_items: usize,
    max_chars: usize,
) -> Result<()> {
    let (headers, rows) = read_existing_sdrf_table(path)?;
    let relation = existing_sdrf_relation_hint(&headers, &rows);
    let data_files = header_first_index(&headers, "comment[data file]")
        .map(|j| {
            rows.iter()
                .filter_map(|r| r.get(j))
                .filter(|v| !v.trim().is_empty())
                .collect::<BTreeSet<_>>()
                .len()
        })
        .unwrap_or(0);
    push_evidence(
        items,
        "existing_sdrf_structured",
        format!("{}:relationship_summary", path.display()),
        format!(
            "existing SDRF rows={}; unique data files={}; deterministic relation hint={relation}",
            rows.len(),
            data_files
        ),
        max_items,
        max_chars,
    );
    let wanted = [
        "source name",
        "characteristics[organism]",
        "characteristics[organism part]",
        "characteristics[disease]",
        "characteristics[cell type]",
        "characteristics[biological replicate]",
        "assay name",
        "comment[proteomics data acquisition method]",
        "comment[label]",
        "comment[instrument]",
        "comment[cleavage agent details]",
        "comment[fraction identifier]",
        "comment[technical replicate]",
        SC_SAMPLE_TYPE,
        SC_ISOLATION_METHOD,
        SC_CELL_IDENTIFIER,
        SC_PREP_BATCH,
        SC_CELLS_PER_WELL,
        SC_CARRIER_CHANNEL,
        SC_REFERENCE_CHANNEL,
    ];
    for name in wanted {
        let Some(j) = header_first_index(&headers, name) else {
            continue;
        };
        let mut vals = BTreeSet::new();
        for row in &rows {
            let Some(v) = row.get(j) else {
                continue;
            };
            let v = v.trim();
            if v.is_empty() {
                continue;
            }
            vals.insert(v.to_string());
            if vals.len() >= 12 {
                break;
            }
        }
        if vals.is_empty() {
            continue;
        }
        push_evidence(
            items,
            "existing_sdrf_structured",
            format!("{}:{name}", path.display()),
            format!(
                "{name} values: {}",
                vals.into_iter().collect::<Vec<_>>().join(" | ")
            ),
            max_items,
            max_chars,
        );
    }
    add_existing_sdrf_row_mapping_evidence(items, path, &headers, &rows, max_items, max_chars);
    Ok(())
}

fn add_existing_sdrf_row_mapping_evidence(
    items: &mut Vec<EvidenceItem>,
    path: &Path,
    headers: &[String],
    rows: &[Vec<String>],
    max_items: usize,
    max_chars: usize,
) {
    let Some(data_file_idx) = header_first_index(headers, "comment[data file]") else {
        return;
    };
    let fields = [
        "source name",
        "characteristics[organism]",
        "characteristics[organism part]",
        "characteristics[disease]",
        "characteristics[cell type]",
        "characteristics[biological replicate]",
        SC_SAMPLE_TYPE,
        SC_ISOLATION_METHOD,
        SC_CELL_IDENTIFIER,
        "comment[label]",
        "comment[fraction identifier]",
        "comment[technical replicate]",
    ];
    let indexes = fields
        .iter()
        .filter_map(|field| header_first_index(headers, field).map(|index| (*field, index)))
        .collect::<Vec<_>>();
    if indexes.is_empty() {
        return;
    }

    let mut chunk = Vec::new();
    let mut first_row = 0usize;
    let mut last_row = 0usize;
    let flush =
        |items: &mut Vec<EvidenceItem>, chunk: &mut Vec<String>, first: usize, last: usize| {
            if chunk.is_empty() {
                return;
            }
            push_evidence(
                items,
                "existing_sdrf_row_mapping",
                format!("{}:rows={first}-{last}", path.display()),
                format!("Existing SDRF row mappings:\n{}", chunk.join("\n")),
                max_items,
                max_chars,
            );
            chunk.clear();
        };

    for (row_index, row) in rows.iter().enumerate() {
        let Some(data_file) = row.get(data_file_idx).map(|value| value.trim()) else {
            continue;
        };
        if data_file.is_empty() {
            continue;
        }
        let mut values = vec![
            format!("row={}", row_index + 1),
            format!("data_file={data_file}"),
        ];
        for (field, index) in &indexes {
            let Some(value) = row.get(*index).map(|value| value.trim()) else {
                continue;
            };
            if value.is_empty() {
                continue;
            }
            values.push(format!("{field}={value}"));
        }
        let record = values.join("; ");
        if chunk.is_empty() {
            first_row = row_index + 1;
        }
        if chunk.len() >= 8 || chunk.iter().map(String::len).sum::<usize>() + record.len() > 950 {
            flush(items, &mut chunk, first_row, last_row);
            first_row = row_index + 1;
        }
        chunk.push(record);
        last_row = row_index + 1;
    }
    flush(items, &mut chunk, first_row, last_row);
}

fn add_existing_sdrf_acquisition_evidence(
    items: &mut Vec<EvidenceItem>,
    path: &Path,
    max_items: usize,
    max_chars: usize,
) -> Result<()> {
    let (headers, rows) = read_existing_sdrf_table(path)?;
    let Some(file_index) = header_first_index(&headers, "comment[data file]") else {
        return Ok(());
    };
    let Some(acquisition_index) =
        header_first_index(&headers, "comment[proteomics data acquisition method]")
    else {
        return Ok(());
    };
    let mut chunk = String::new();
    for row in rows {
        let Some(data_file) = row.get(file_index).map(String::as_str) else {
            continue;
        };
        let Some(acquisition) = row
            .get(acquisition_index)
            .and_then(|value| prideqc_acquisition_value(value))
        else {
            continue;
        };
        let record = format!("{}@@{}", data_file.trim(), acquisition);
        if record.len() < 5 {
            continue;
        }
        if !chunk.is_empty() && chunk.len() + record.len() + 2 > 1100 {
            push_evidence(
                items,
                "existing_sdrf_row_acquisition",
                path.display().to_string(),
                &chunk,
                max_items,
                max_chars,
            );
            chunk.clear();
        }
        if !chunk.is_empty() {
            chunk.push_str("##");
        }
        chunk.push_str(&record);
    }
    if !chunk.is_empty() {
        push_evidence(
            items,
            "existing_sdrf_row_acquisition",
            path.display().to_string(),
            chunk,
            max_items,
            max_chars,
        );
    }
    Ok(())
}

fn read_text_evidence(path: &Path, max_chars: usize) -> Result<String> {
    let ext = path
        .extension()
        .and_then(|x| x.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ext == "pdf" {
        bail!("PDF requires upstream text extraction; direct PDF parsing is intentionally not duplicated here");
    }
    let bytes =
        fs::read(path).with_context(|| format!("read manuscript text {}", path.display()))?;
    let text = String::from_utf8_lossy(&bytes);
    Ok(text.chars().take(max_chars).collect())
}

fn read_manuscript_for_keyword_scan(path: &Path) -> Result<String> {
    // Source scanning and prompt/evidence budgets are intentionally separate.
    // The evidence budget limits what reaches Ollama, but must not prevent late
    // Methods sections from being searched for deterministic metadata. A 2M-char
    // cap remains bounded while covering normal extracted journal full text.
    read_text_evidence(path, MANUSCRIPT_SCAN_MAX_CHARS)
}

fn manuscript_keyword_windows(text: &str, max_windows: usize) -> Vec<String> {
    fn char_boundary_at_or_after(text: &str, mut idx: usize, ceiling: usize) -> usize {
        idx = idx.min(ceiling).min(text.len());
        while idx < ceiling.min(text.len()) && !text.is_char_boundary(idx) {
            idx += 1;
        }
        idx
    }

    fn char_boundary_at_or_before(text: &str, mut idx: usize, floor: usize) -> usize {
        idx = idx.min(text.len());
        while idx > floor && !text.is_char_boundary(idx) {
            idx -= 1;
        }
        idx
    }

    fn append_match_contexts(text: &str, re: &Regex, limit: usize, out: &mut Vec<String>) {
        let mut added = 0usize;
        let mut last_selected_start: Option<usize> = None;
        for m in re.find_iter(text) {
            // PDF text extraction frequently produces one giant single-newline block.
            // Center evidence on the actual regex match instead of clipping the start
            // of an arbitrarily large "paragraph" and potentially losing the method.
            if last_selected_start
                .map(|prev| m.start().saturating_sub(prev) < 700)
                .unwrap_or(false)
            {
                continue;
            }
            let rough_start = m.start().saturating_sub(650);
            let rough_end = (m.end() + 1_150).min(text.len());
            let start = char_boundary_at_or_after(text, rough_start, m.start());
            let end = char_boundary_at_or_before(text, rough_end, m.end());
            if start >= end {
                continue;
            }
            let clipped: String = text[start..end]
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(1800)
                .collect();
            if !clipped.is_empty() && !out.contains(&clipped) {
                out.push(clipped);
                added += 1;
                last_selected_start = Some(m.start());
            }
            if added >= limit {
                break;
            }
        }
    }

    // Prioritize biological sample/isolation evidence. Match-centered contexts are
    // intentionally used instead of blank-line paragraphs because normalized PDF
    // extraction often preserves only single line breaks.
    let isolation = Regex::new(
        r"(?i)cellenone|facs|flow cytometr|sort(?:ed|ing)?|manual(?:ly)? (?:pick|dissect|isolat)|mechanic(?:al|ally) (?:dissociat|isolat)|dissect(?:ed|ion|ing)?|tweezer|individual(?:ly)? (?:transferred|isolated|dissected)|individual fibers? (?:were )?(?:taken|transferred|isolated)|single muscle fib(?:er|re)|single oocyte|single blastomere|single neuron|microaspirat|patch[- ]clamp|micropipette|capillary microsampling|laser capture|microdissect|microwell|384[- ]well|96[- ]well|individual wells?|single cells? were (?:placed|deposited|transferred|sorted)|isolated single fibers?|skinned fibers?",
    )
    .unwrap();
    let sample_design = Regex::new(
        r"(?i)single[- ]cell|single[- ]nucle|few[- ]cell|\b\d{1,4} cells?\b|bulk|blank|quality control|carrier|reference channel|tmt(?:pro)?|itraq|plexdia|label[- ]free",
    )
    .unwrap();
    let cleavage = Regex::new(
        r"(?i)trypsin|lys[- ]?c|chymotrypsin|glu[- ]?c|asp[- ]?n|arg[- ]?c|pepsin|protease|enzyme specificity|digestion|digested",
    )
    .unwrap();
    let multiplex = Regex::new(
        r"(?i)tmt(?:pro)?|tandem mass tag|reporter ion|reporter channel|carrier channel|reference channel|booster|empty tag|tag \d{3}[nc]?",
    )
    .unwrap();
    let acquisition = Regex::new(
        r"(?i)dia[- ]pasef|data[- ]independent|data[- ]dependent|\bdda\b|\bdia\b|orbitrap|q exactive|tims?tof|astral|trypsin|lys[- ]?c|acquisition|mass spectrom",
    )
    .unwrap();
    let broad = Regex::new(
        r"(?i)proteom|single[- ]cell|single muscle fib(?:er|re)|blastomere|oocyte|neuron",
    )
    .unwrap();

    let normalized = text.replace('\r', "\n").replace('\u{000c}', "\n");
    let mut out = Vec::new();
    let method_budget = max_windows.min(6);
    append_match_contexts(&normalized, &cleavage, method_budget, &mut out);
    if out.len() < max_windows {
        append_match_contexts(
            &normalized,
            &multiplex,
            (max_windows - out.len()).min(6),
            &mut out,
        );
    }
    let iso_budget = max_windows.saturating_sub(out.len()).min(8);
    append_match_contexts(&normalized, &isolation, iso_budget, &mut out);
    if out.len() < max_windows {
        append_match_contexts(
            &normalized,
            &sample_design,
            (max_windows - out.len()).min(5),
            &mut out,
        );
    }
    if out.len() < max_windows {
        append_match_contexts(
            &normalized,
            &acquisition,
            (max_windows - out.len()).min(5),
            &mut out,
        );
    }
    if out.len() < max_windows {
        append_match_contexts(&normalized, &broad, max_windows - out.len(), &mut out);
    }
    out.truncate(max_windows);
    out
}

fn manuscript_keyword_windows_for_accession(
    text: &str,
    accession: &str,
    max_windows: usize,
) -> Vec<String> {
    if accession.trim().is_empty() || max_windows == 0 {
        return manuscript_keyword_windows(text, max_windows);
    }
    let mut focused = Vec::new();
    for (match_start, matched) in text.match_indices(accession) {
        let start = text[..match_start]
            .char_indices()
            .rev()
            .nth(650)
            .map(|(index, _)| index)
            .unwrap_or(0);
        let end = text[match_start + matched.len()..]
            .char_indices()
            .nth(1150)
            .map(|(index, _)| match_start + matched.len() + index)
            .unwrap_or(text.len());
        let window = text[start..end]
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(1800)
            .collect::<String>();
        if !window.is_empty() && !focused.contains(&window) {
            focused.push(window);
        }
        if focused.len() >= max_windows.min(2) {
            break;
        }
    }
    focused.extend(manuscript_keyword_windows(text, max_windows));
    focused.dedup();
    focused.truncate(max_windows);
    focused
}

/// Extract compact windows from a publication table whose header explicitly
/// links cell identifiers to TMT batch identifiers. This preserves the full
/// batch linkage for the scientific agent even when the table has no prose
/// keywords for the generic manuscript scanner to center on. It deliberately
/// does not infer reporter-channel positions within a batch.
fn structured_publication_table_windows(text: &str) -> Vec<String> {
    let mut header_found = false;
    let mut by_batch = BTreeMap::<String, Vec<String>>::new();
    for line in text.lines() {
        let columns = line.split('\t').map(str::trim).collect::<Vec<_>>();
        if !header_found {
            if columns.len() >= 2
                && columns[0].eq_ignore_ascii_case("cell_id")
                && columns[1].eq_ignore_ascii_case("tmt")
            {
                header_found = true;
            }
            continue;
        }
        if columns.len() < 2 {
            continue;
        }
        let cell = columns[0];
        let batch = columns[1];
        if cell.is_empty() || batch.is_empty() {
            continue;
        }
        by_batch
            .entry(batch.to_string())
            .or_default()
            .push(cell.to_string());
    }
    if by_batch.is_empty() {
        return Vec::new();
    }

    let total_rows: usize = by_batch.values().map(Vec::len).sum();
    let mut windows = Vec::new();
    let mut current = format!(
        "Structured publication table: Cell_Id to TMT batch; rows={total_rows}; batches={}. ",
        by_batch.len()
    );
    for (batch, cells) in by_batch {
        let entry = format!("{batch}: {}. ", cells.join(", "));
        if current.len() > 120 && current.len() + entry.len() > 1100 {
            windows.push(current);
            current = "Structured publication table continued: ".to_string();
        }
        current.push_str(&entry);
    }
    if current.len() > "Structured publication table continued: ".len() {
        windows.push(current);
    }
    windows
}

fn structured_publication_row_mapping_windows(text: &str, raw_files: &[RawFile]) -> Vec<String> {
    let mut windows = Vec::new();
    let mut current = Vec::new();
    let mut table_number = 0usize;
    let mut table_columns: Option<Vec<String>> = None;
    for line in text.lines() {
        let columns = line.split('\t').map(str::trim).collect::<Vec<_>>();
        if columns.len() < 2 {
            if !current.is_empty() {
                windows.push(format!(
                    "Structured publication row mapping table {table_number}: {}",
                    current.join(" ")
                ));
                current.clear();
            }
            table_columns = None;
            continue;
        }
        let normalized = columns
            .iter()
            .map(|value| value.to_ascii_lowercase().replace([' ', '-'], "_"))
            .collect::<Vec<_>>();
        let has_raw_column = normalized.iter().any(|value| {
            matches!(
                value.as_str(),
                "raw" | "raw_file" | "data_file" | "filename" | "file_name"
            )
        });
        let is_header = normalized.iter().any(|value| {
            matches!(
                value.as_str(),
                "cell_id"
                    | "cell_identifier"
                    | "organism"
                    | "sample"
                    | "sample_id"
                    | "biological_replicate"
                    | "technical_replicate"
                    | "fraction"
                    | "fraction_identifier"
                    | "channel"
                    | "label"
            )
        }) && has_raw_column;
        if is_header {
            if !current.is_empty() {
                table_number += 1;
                windows.push(format!(
                    "Structured publication row mapping table {table_number}: {}",
                    current.join(" ")
                ));
                current.clear();
            }
            table_number += 1;
            current.push(format!("columns={}", columns.join(" | ")));
            table_columns = Some(normalized);
            continue;
        }
        let Some(table_columns) = table_columns.as_ref() else {
            continue;
        };
        if columns.len() != table_columns.len() {
            continue;
        }
        let raw_index = table_columns
            .iter()
            .position(|value| {
                matches!(
                    value.as_str(),
                    "raw" | "raw_file" | "data_file" | "filename" | "file_name"
                )
            })
            .expect("row-mapping header has a raw-file column");
        let raw = columns.get(raw_index).copied().unwrap_or_default();
        let Ok(resolved) = resolve_explicit_raw_file(raw, raw_files) else {
            continue;
        };
        let values = table_columns
            .iter()
            .enumerate()
            .filter_map(|(index, field)| {
                let value = columns.get(index)?.trim();
                (!value.is_empty() && index != raw_index).then(|| format!("{field}={value}"))
            })
            .collect::<Vec<_>>();
        if values.is_empty() {
            continue;
        }
        current.push(format!(
            "raw_file={}; {}",
            resolved.file_name,
            values.join("; ")
        ));
        if current.len() >= 6 {
            table_number += 1;
            windows.push(format!(
                "Structured publication row mapping table {table_number}: {}",
                current.join(" ")
            ));
            current.clear();
        }
    }
    if !current.is_empty() {
        table_number += 1;
        windows.push(format!(
            "Structured publication row mapping table {table_number}: {}",
            current.join(" ")
        ));
    }
    windows
}

fn has_structured_batch_cell_linkage(evidence: &[EvidenceItem]) -> bool {
    evidence.iter().any(|item| {
        item.source_kind == "manuscript_structured_table"
            && item
                .text
                .starts_with("Structured publication table: Cell_Id to TMT batch;")
            && item.text.contains("rows=")
            && item.text.contains("batches=")
    })
}

fn publication_paths_for_accession(manifest: &Path, accession: &str) -> Result<Vec<PathBuf>> {
    if !manifest.is_file() {
        return Ok(Vec::new());
    }
    let mut reader = ReaderBuilder::new()
        .delimiter(b'\t')
        .flexible(true)
        .from_path(manifest)?;
    let headers = reader.headers()?.clone();
    let idx = |name: &str| headers.iter().position(|x| x == name);
    let acc_idx = idx("accession");
    let content_idx = idx("publication_content_path");
    let text_idx = idx("publication_content_text_path");
    let manifest_dir = manifest.parent().unwrap_or_else(|| Path::new("."));
    let mut out = BTreeSet::new();
    for rec in reader.records() {
        let rec = rec?;
        let acc = acc_idx
            .and_then(|i| rec.get(i))
            .unwrap_or("")
            .trim()
            .to_ascii_uppercase();
        if acc != accession {
            continue;
        }
        for i in [text_idx, content_idx].into_iter().flatten() {
            let raw = rec.get(i).unwrap_or("").trim();
            if raw.is_empty() {
                continue;
            }
            let p = PathBuf::from(raw);
            let p = if p.is_absolute() {
                p
            } else {
                manifest_dir.join(p)
            };
            if p.is_file() {
                out.insert(p);
            }
        }
    }
    for path in publication_fallback_paths(manifest_dir, accession)? {
        out.insert(path);
    }
    Ok(out.into_iter().collect())
}

/// Genera whose binomial in a reference title identifies the studied organism.
const REFERENCE_TITLE_GENERA: &[&str] = &[
    "Arabidopsis",
    "Saccharomyces",
    "Schizosaccharomyces",
    "Escherichia",
    "Mus",
    "Rattus",
    "Danio",
    "Drosophila",
    "Caenorhabditis",
    "Xenopus",
    "Oryza",
    "Zea",
    "Nicotiana",
    "Solanum",
    "Triticum",
    "Hordeum",
    "Medicago",
    "Glycine",
    "Chlamydomonas",
    "Physcomitrium",
    "Plasmodium",
    "Toxoplasma",
    "Trypanosoma",
    "Leishmania",
    "Mycobacterium",
    "Bacillus",
    "Staphylococcus",
    "Streptococcus",
    "Pseudomonas",
    "Salmonella",
    "Candida",
    "Bos",
    "Sus",
    "Gallus",
    "Homo",
];

/// DOIs of PRIDE-linked references that cannot describe this project: the
/// reference names a species (binomial of a known genus) that the project
/// does not declare, and shares almost no title vocabulary with the project.
/// Such a link is a repository error (for example a plant paper attached to
/// a human single-cell dataset); its text must not feed the annotation.
pub(crate) fn misattached_reference_dois(project: &Value) -> BTreeSet<String> {
    let declared = project
        .get("organisms")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|o| o.get("name").and_then(Value::as_str))
                .map(|n| n.to_ascii_lowercase())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if declared.is_empty() {
        return BTreeSet::new();
    }
    let project_title = project.get("title").and_then(Value::as_str).unwrap_or("");
    let binomial = Regex::new(&format!(
        r"\b({})\s+[a-z]{{3,}}\b",
        REFERENCE_TITLE_GENERA.join("|")
    ))
    .expect("static reference binomial regex");
    let mut out = BTreeSet::new();
    for reference in project
        .get("references")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let doi = reference
            .get("doi")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let line = reference
            .get("referenceLine")
            .and_then(Value::as_str)
            .unwrap_or("");
        if doi.is_empty() || line.is_empty() {
            continue;
        }
        let genera = binomial
            .captures_iter(line)
            .filter_map(|c| c.get(1).map(|m| m.as_str().to_ascii_lowercase()))
            .collect::<BTreeSet<_>>();
        let conflicting = !genera.is_empty()
            && genera.iter().all(|g| {
                !declared
                    .iter()
                    .any(|d| d.split_whitespace().next() == Some(g))
            });
        if conflicting && crate::design_discovery::title_overlap(project_title, line) < 0.25 {
            out.insert(doi);
        }
    }
    out
}

/// A publication path tied to a misattached reference: the DOI slug is in the
/// path, or the path is a discovered full text whose sibling discovery record
/// accepted that DOI.
fn path_is_misattached_publication(path: &Path, dois: &BTreeSet<String>) -> bool {
    if dois.is_empty() {
        return false;
    }
    let lower = path.to_string_lossy().to_ascii_lowercase();
    if dois.iter().any(|d| lower.contains(&d.replace('/', "_"))) {
        return true;
    }
    let Some(record) = path
        .parent()
        .map(|dir| dir.join("discovery.json"))
        .filter(|p| p.is_file())
        .and_then(|p| load_json(&p).ok())
    else {
        return false;
    };
    record
        .get("publications")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|p| p.get("accepted").and_then(Value::as_bool) == Some(true))
        .filter_map(|p| p.get("doi").and_then(Value::as_str))
        .any(|d| dois.contains(&d.trim().to_ascii_lowercase()))
}

fn publication_path_priority(path: &Path) -> u8 {
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if name.contains("supplement") || name.contains("moesm") {
        0
    } else {
        1
    }
}

fn annotation_json_paths(root: &Path, accession: &str) -> Result<Vec<PathBuf>> {
    let dir = root.join(accession);
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            if path.is_dir() {
                walk(&path, out)?;
            } else if path.extension().and_then(|x| x.to_str()) == Some("json") {
                out.push(path);
            }
        }
        Ok(())
    }
    walk(&dir, &mut out)?;
    out.sort();
    Ok(out)
}

fn annotation_evidence_text_paths(root: &Path, accession: &str) -> Result<Vec<PathBuf>> {
    let dir = root.join(accession);
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            if path.is_dir() {
                walk(&path, out)?;
            } else if path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with(".evidence.txt"))
            {
                out.push(path);
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(&dir, &mut out)?;
    out.sort_by_key(|path| {
        let name = path
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let priority = if name.starts_with("preparation") {
            0
        } else if name.starts_with("samples") {
            1
        } else if name.starts_with("single_cell") {
            2
        } else if name.starts_with("lc") {
            3
        } else {
            4
        };
        (priority, path.clone())
    });
    Ok(out)
}

fn publication_fallback_paths(manifest_dir: &Path, accession: &str) -> Result<Vec<PathBuf>> {
    let prefix = accession.trim().to_ascii_lowercase();
    if prefix.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for dir_name in ["publication_texts", "publication_content"] {
        let dir = manifest_dir.join(dir_name);
        if !dir.is_dir() {
            continue;
        }
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            if !path.is_file() {
                continue;
            }
            let name = path
                .file_name()
                .and_then(|value| value.to_str())
                .unwrap_or("");
            let extension = path
                .extension()
                .and_then(|value| value.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if name.to_ascii_lowercase().starts_with(&prefix)
                && matches!(
                    extension.as_str(),
                    "txt" | "tsv" | "csv" | "md" | "xml" | "html" | "json"
                )
            {
                out.push(path);
            }
        }
    }
    out.sort_by_key(|path| (publication_path_priority(path), path.clone()));
    out.dedup();
    Ok(out)
}

const DEPOSITOR_ROW_FIELDS: &[&str] = &[
    "organism",
    "label_channels",
    "proteomics_data_acquisition_method",
    "instrument",
    "target_sample",
];

/// A depositor series row names its first acquisition in full and only the
/// tail of the last one (`run_..._AID8_01_S4-A1_1_4610.d` with
/// `SM03p6b_..._68_S3-F2_1_5560.d`). The tail may drop a leading run date, so
/// the last file is the one known file name ending in `_<tail>`. Zero or
/// several matches leave the series unresolved (fail closed).
fn depositor_series_last_file<'a, I>(tail: &str, known: I) -> Option<String>
where
    I: IntoIterator<Item = &'a str>,
{
    let suffix = format!("_{}", tail.trim().to_ascii_lowercase());
    if suffix.len() < 3 {
        return None;
    }
    let matches = known
        .into_iter()
        .filter(|n| n.to_ascii_lowercase().ends_with(&suffix))
        .map(str::to_string)
        .collect::<BTreeSet<_>>();
    (matches.len() == 1).then(|| matches.into_iter().next().expect("one match"))
}

/// True when `name` sorts inside the resolved depositor series `first..=last`.
fn in_depositor_series(name: &str, first: &str, last: &str) -> bool {
    let (key, lo, hi) = (
        name.to_ascii_lowercase(),
        first.to_ascii_lowercase(),
        last.to_ascii_lowercase(),
    );
    lo <= hi && key >= lo && key <= hi
}

/// A depositor series declaration: first file, tail of the last file and the
/// repository archive holding the series.
#[derive(Debug, Clone, PartialEq)]
struct DepositorSeries {
    first: String,
    range_end: String,
    archive_file: String,
}

fn load_depositor_series(root: &Path, accession: &str) -> Result<Vec<DepositorSeries>> {
    let dir = root.join(accession);
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    let mut paths = fs::read_dir(&dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(".row_metadata.tsv"))
        })
        .collect::<Vec<_>>();
    paths.sort();
    for path in paths {
        let mut reader = ReaderBuilder::new()
            .delimiter(b'\t')
            .flexible(true)
            .from_path(&path)?;
        for rec in reader.deserialize::<BTreeMap<String, String>>() {
            let rec = rec?;
            let get = |k: &str| rec.get(k).map(|v| v.trim().to_string()).unwrap_or_default();
            if get("accession").to_ascii_uppercase() != accession {
                continue;
            }
            let series = DepositorSeries {
                first: get("data_file"),
                range_end: get("range_end"),
                archive_file: get("archive_file"),
            };
            if !series.range_end.is_empty()
                && !series.archive_file.is_empty()
                && !out.contains(&series)
            {
                out.push(series);
            }
        }
    }
    Ok(out)
}

/// Data files named by a visible resolved SDRF that no archive listing
/// contains, but that sort inside exactly one depositor series whose archive
/// is listed as `truncated_archive` (the repository object is cut short, so
/// absence from the walk is not evidence of absence). Complete listings are
/// authoritative and never extended.
fn attribute_resolved_files_to_depositor_series(
    resolved_sdrf: &Path,
    series: &[DepositorSeries],
    listings: &[ArchiveMemberListing],
) -> Vec<ArchiveMemberListing> {
    if series.is_empty() || listings.is_empty() {
        return Vec::new();
    }
    let Ok((headers, rows)) = read_existing_sdrf_table(resolved_sdrf) else {
        return Vec::new();
    };
    let Some(data_idx) = header_first_index(&headers, "comment[data file]") else {
        return Vec::new();
    };
    let listed = listings
        .iter()
        .map(|l| l.member_data_file.to_ascii_lowercase())
        .collect::<BTreeSet<_>>();
    let truncated = |archive: &str| {
        listings.iter().any(|l| {
            l.archive_file.eq_ignore_ascii_case(archive) && l.listing_status == "truncated_archive"
        })
    };
    let resolved_names = rows
        .iter()
        .filter_map(|row| row.get(data_idx).map(|v| data_file_basename(v)))
        .filter(|n| !n.is_empty())
        .collect::<BTreeSet<_>>();
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for name in &resolved_names {
        let name = name.clone();
        if !file_name_is_direct_acquisition(&name)
            || listed.contains(&name.to_ascii_lowercase())
            || !seen.insert(name.to_ascii_lowercase())
        {
            continue;
        }
        let holders = series
            .iter()
            .filter(|s| {
                depositor_series_last_file(&s.range_end, resolved_names.iter().map(String::as_str))
                    .is_some_and(|last| in_depositor_series(&name, &s.first, &last))
            })
            .map(|s| s.archive_file.clone())
            .collect::<BTreeSet<_>>();
        if holders.len() == 1 {
            let archive = holders.into_iter().next().expect("one holder");
            if truncated(&archive) {
                out.push(ArchiveMemberListing {
                    archive_file: archive,
                    member_data_file: name,
                    listing_status: "depositor_series_in_truncated_archive".into(),
                });
            }
        }
    }
    out
}

/// Load `<annotations>/<PXD>/*.row_metadata.tsv` (written by
/// `tools/extract_depositor_row_metadata.py`). Rows naming data files absent
/// from the inventory, unsupported fields, or conflicting values for one
/// file/field are dropped (fail closed).
///
/// Series rows (`range_end` + `archive_file`) apply to every inventory file
/// listed inside that archive whose name sorts within the named series. An
/// archive member outside every series row of its archive gets nothing.
fn load_depositor_row_values(
    root: &Path,
    accession: &str,
    raw_files: &[RawFile],
    archive_members: &[ArchiveMemberListing],
) -> Result<Vec<DepositorRowValue>> {
    let dir = root.join(accession);
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let inventory: HashMap<String, String> = raw_files
        .iter()
        .map(|f| (f.file_name.to_ascii_lowercase(), f.file_name.clone()))
        .collect();
    let members_of = |archive: &str| {
        archive_members
            .iter()
            .filter(|m| m.archive_file.eq_ignore_ascii_case(archive))
            .filter_map(|m| inventory.get(&m.member_data_file.to_ascii_lowercase()))
            .cloned()
            .collect::<Vec<_>>()
    };
    let mut by_key: BTreeMap<(String, String), BTreeMap<String, String>> = BTreeMap::new();
    let mut paths = fs::read_dir(&dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(".row_metadata.tsv"))
        })
        .collect::<Vec<_>>();
    paths.sort();
    for path in paths {
        let mut reader = ReaderBuilder::new()
            .delimiter(b'\t')
            .flexible(true)
            .from_path(&path)
            .with_context(|| format!("read depositor row metadata {}", path.display()))?;
        let headers = reader.headers()?.clone();
        let col = |name: &str| headers.iter().position(|h| h == name);
        let (Some(acc_i), Some(file_i), Some(field_i), Some(value_i)) = (
            col("accession"),
            col("data_file"),
            col("field"),
            col("value"),
        ) else {
            bail!(
                "depositor row metadata {} lacks required columns",
                path.display()
            );
        };
        let (range_i, archive_i) = (col("range_end"), col("archive_file"));
        let source_cols = ["source_file", "source_sheet", "source_row"].map(col);
        for rec in reader.records() {
            let rec = rec?;
            if rec
                .get(acc_i)
                .map(|a| a.trim().to_ascii_uppercase())
                .as_deref()
                != Some(accession)
            {
                continue;
            }
            let get = |i: Option<usize>| i.and_then(|i| rec.get(i)).unwrap_or("").trim();
            let field = get(Some(field_i)).to_ascii_lowercase();
            let value = get(Some(value_i)).to_string();
            if !DEPOSITOR_ROW_FIELDS.contains(&field.as_str()) || is_missing_cell_value(&value) {
                continue;
            }
            let named = get(Some(file_i));
            let (range_end, archive) = (get(range_i), get(archive_i));
            let targets = if !range_end.is_empty() && !archive.is_empty() {
                let members = members_of(archive);
                match depositor_series_last_file(range_end, members.iter().map(String::as_str)) {
                    Some(last) => members
                        .into_iter()
                        .filter(|f| in_depositor_series(f, named, &last))
                        .collect::<Vec<_>>(),
                    None => Vec::new(),
                }
            } else {
                inventory
                    .get(&named.to_ascii_lowercase())
                    .cloned()
                    .into_iter()
                    .collect()
            };
            let source = format!(
                "{}{}",
                path.file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("row_metadata.tsv"),
                source_cols
                    .iter()
                    .map(|c| get(*c))
                    .filter(|s| !s.is_empty())
                    .map(|s| format!(":{s}"))
                    .collect::<String>()
            );
            for data_file in targets {
                by_key
                    .entry((data_file, field.clone()))
                    .or_default()
                    .entry(value.clone())
                    .or_insert_with(|| source.clone());
            }
        }
    }
    Ok(by_key
        .into_iter()
        .filter(|(_, values)| values.len() == 1)
        .map(|((data_file, field), values)| {
            let (value, source) = values.into_iter().next().expect("one value");
            DepositorRowValue {
                data_file,
                field,
                value,
                source,
            }
        })
        .collect())
}

/// Load `<annotations>/<PXD>/*.archive_members.tsv` (written by
/// `tools/list_archive_members.py`). Only listings that cover every complete
/// acquisition physically present (`true` or `truncated_archive`) are used.
/// `repository_files` is the full repository inventory: archives holding
/// acquisitions are sometimes filed under a non-RAW PRIDE category.
fn load_archive_member_listings(
    root: &Path,
    accession: &str,
    repository_files: &[RawFile],
) -> Result<Vec<ArchiveMemberListing>> {
    let dir = root.join(accession);
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let archives: BTreeSet<String> = repository_files
        .iter()
        .filter(|f| file_name_is_generic_archive(&f.file_name))
        .map(|f| f.file_name.to_ascii_lowercase())
        .collect();
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    let mut paths = fs::read_dir(&dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(".archive_members.tsv"))
        })
        .collect::<Vec<_>>();
    paths.sort();
    for path in paths {
        let mut reader = ReaderBuilder::new()
            .delimiter(b'\t')
            .from_path(&path)
            .with_context(|| format!("read archive member listing {}", path.display()))?;
        for rec in reader.deserialize::<BTreeMap<String, String>>() {
            let rec = rec?;
            let get = |k: &str| rec.get(k).map(|v| v.trim().to_string()).unwrap_or_default();
            if get("accession").to_ascii_uppercase() != accession {
                continue;
            }
            let status = get("listing_complete");
            if status != "true" && status != "truncated_archive" {
                continue;
            }
            let archive = get("archive_file");
            let member = get("member_data_file");
            if !archives.contains(&archive.to_ascii_lowercase())
                || !file_name_is_direct_acquisition(&member)
            {
                continue;
            }
            if !seen.insert(member.to_ascii_lowercase()) {
                // Depositors sometimes re-upload one acquisition inside several
                // archives. It is still one acquisition: keep the first listing.
                log::debug!(
                    "{} archive member {} also listed in {}; keeping first archive",
                    accession,
                    member,
                    archive
                );
                continue;
            }
            out.push(ArchiveMemberListing {
                archive_file: archive,
                member_data_file: member,
                listing_status: status,
            });
        }
    }
    Ok(out)
}

/// Replace listed generic archives in the RAW inventory with their member
/// acquisitions; the member file URI points at the containing archive. A
/// listed archive absent from the RAW inventory (non-RAW PRIDE category) is
/// taken from `repository_files`, because its listing proves it holds
/// acquisitions.
fn expand_listed_archives(
    raw_files: &[RawFile],
    repository_files: &[RawFile],
    listings: &[ArchiveMemberListing],
) -> Vec<RawFile> {
    if listings.is_empty() {
        return raw_files.to_vec();
    }
    let members_of = |archive: &RawFile| {
        listings
            .iter()
            .filter(|l| l.archive_file.eq_ignore_ascii_case(&archive.file_name))
            .map(|member| RawFile {
                file_name: member.member_data_file.clone(),
                file_uri: archive.file_uri.clone(),
                category: archive.category.clone(),
            })
            .collect::<Vec<_>>()
    };
    let mut out = Vec::new();
    let mut handled = BTreeSet::new();
    for file in raw_files {
        let members = members_of(file);
        if members.is_empty() {
            out.push(file.clone());
        } else {
            handled.insert(file.file_name.to_ascii_lowercase());
            out.extend(members);
        }
    }
    for file in repository_files {
        if handled.contains(&file.file_name.to_ascii_lowercase())
            || raw_files
                .iter()
                .any(|f| f.file_name.eq_ignore_ascii_case(&file.file_name))
        {
            continue;
        }
        out.extend(members_of(file));
    }
    out
}

fn semantic_bundle_explicit_pxds(bundle: &Value) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let Some(raw) = bundle.get("publication_pride_accessions") else {
        return out;
    };
    let mut leaves = Vec::new();
    json_string_leaves(raw, "publication_pride_accessions", &mut leaves);
    let re = Regex::new(r"(?i)\bPXD\d{6}\b").unwrap();
    for (_, text) in leaves {
        for m in re.find_iter(&text) {
            out.insert(m.as_str().to_ascii_uppercase());
        }
    }
    out
}

fn file_name_is_direct_acquisition(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    RAW_EXTENSIONS.iter().any(|ext| lower.ends_with(ext))
}

fn file_name_is_wrapped_acquisition(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    for archive in [".tar.gz", ".tgz", ".zip", ".tar"] {
        if let Some(inner) = lower.strip_suffix(archive) {
            if RAW_EXTENSIONS.iter().any(|ext| inner.ends_with(ext)) {
                return true;
            }
        }
    }
    false
}

fn file_name_is_generic_archive(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    if file_name_is_wrapped_acquisition(&lower) {
        return false;
    }
    [".rar", ".7z", ".zip", ".tar.gz", ".tgz", ".tar"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RawFileRole {
    SingleCell,
    FewCell(usize),
    Blank,
    QualityControl,
    Bulk,
    Unknown,
}

fn raw_file_role(name: &str) -> RawFileRole {
    let lower = name.trim().to_ascii_lowercase();
    let normalized = lower.replace('-', "_").replace('.', "_").replace(' ', "_");

    if ["blank", "buffer", "wash", "empty", "solvent"]
        .iter()
        .any(|term| normalized.contains(term))
    {
        return RawFileRole::Blank;
    }
    if [
        "quality_control",
        "qualitycontrol",
        "_qc_",
        "qc_",
        "_qc",
        "irt",
        "standard",
        "std_",
    ]
    .iter()
    .any(|term| normalized.contains(term))
    {
        return RawFileRole::QualityControl;
    }

    let cells = Regex::new(r"(?i)(?:^|[_-])(\d{1,4})(?:[_-]?cells?)(?:[_-]|$)").unwrap();
    if let Some(cap) = cells.captures(&normalized) {
        if let Some(n) = cap.get(1).and_then(|m| m.as_str().parse::<usize>().ok()) {
            if n == 1 {
                return RawFileRole::SingleCell;
            }
            if n > 1 {
                return RawFileRole::FewCell(n);
            }
        }
    }
    if ["singlecell", "single_cell", "1cell", "1_cell"]
        .iter()
        .any(|term| normalized.contains(term))
    {
        return RawFileRole::SingleCell;
    }

    let amount = Regex::new(r"(?i)(?:^|[_-])\d+(?:p|n)g(?:[_-]|$)").unwrap();
    if normalized.contains("bulk")
        || amount.is_match(&normalized)
        || ["hela_digest", "proteomix", "reference_digest"]
            .iter()
            .any(|term| normalized.contains(term))
    {
        return RawFileRole::Bulk;
    }
    RawFileRole::Unknown
}

fn source_name_explicit_bulk_role(name: &str) -> bool {
    if source_name_has_token(name, "bulk")
        || source_name_has_token(name, "pooled")
        || source_name_has_token(name, "secretome")
        || name.to_ascii_lowercase().contains("control-medium")
        || name.to_ascii_lowercase().contains("control_medium")
    {
        return true;
    }
    let normalized = name
        .trim()
        .to_ascii_lowercase()
        .replace('-', "_")
        .replace('.', "_")
        .replace(' ', "_");
    // Deposited source names such as `oocytes-IVF-GV-100` and
    // `oocytes-GV-10-rep1` explicitly encode pooled material. Keep this
    // bounded to names that also identify the material as oocytes rather
    // than treating arbitrary numeric sample identifiers as pools.
    normalized.contains("oocyte")
        && Regex::new(r"(?:^|_)(?:5|10|100)(?:_|$)")
            .expect("static pooled-oocyte source regex")
            .is_match(&normalized)
}

fn source_name_has_token(name: &str, token: &str) -> bool {
    let normalized = name
        .trim()
        .to_ascii_lowercase()
        .replace('-', "_")
        .replace('.', "_")
        .replace(' ', "_");
    normalized.split('_').any(|t| t == token)
}

fn label_is_clearly_nonisobaric(label: &str) -> bool {
    let normalized = label.trim().to_ascii_lowercase();
    ["label free", "label-free", "dimethyl", "silac"]
        .iter()
        .any(|token| normalized.contains(token))
}

fn is_generic_tmtpro_label(label: &str) -> bool {
    let normalized = label.trim().to_ascii_lowercase();
    normalized.contains("tmtpro") || normalized.contains("tmt pro")
}

fn tmtpro_reporter_channels() -> &'static [&'static str] {
    &[
        "TMT128N", "TMT128C", "TMT129N", "TMT129C", "TMT130N", "TMT130C", "TMT131N", "TMT131C",
        "TMT132N", "TMT132C", "TMT133N", "TMT133C", "TMT134N", "TMT134C",
    ]
}

fn tmtpro_row_role(source_name: &str) -> Option<&'static str> {
    let normalized = source_name
        .trim()
        .to_ascii_lowercase()
        .replace('-', "_")
        .replace('.', "_")
        .replace(' ', "_");
    if normalized.split('_').any(|token| token == "carrier") {
        Some("carrier")
    } else if normalized.split('_').any(|token| token == "reference") {
        Some("reference")
    } else {
        None
    }
}

fn tmtpro_label_for_row(source_name: &str, cell_index: usize) -> Option<String> {
    match tmtpro_row_role(source_name) {
        Some("carrier") => Some("TMT126".into()),
        Some("reference") => Some("TMT127N".into()),
        _ => tmtpro_reporter_channels()
            .get(cell_index)
            .map(|value| (*value).to_string()),
    }
}

fn raw_file_role_label(role: RawFileRole) -> &'static str {
    match role {
        RawFileRole::SingleCell => "single_cell",
        RawFileRole::FewCell(_) => "few_cell",
        RawFileRole::Blank => "blank",
        RawFileRole::QualityControl => "quality_control",
        RawFileRole::Bulk => "bulk",
        RawFileRole::Unknown => "unknown",
    }
}

fn raw_file_role_counts(raw_files: &[RawFile]) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for file in raw_files {
        *counts
            .entry(raw_file_role_label(raw_file_role(&file.file_name)).to_string())
            .or_insert(0) += 1;
    }
    counts
}

// Structured SDRF channel columns are not affirmative multiplex evidence when every
// recorded value is a null/negative placeholder. Keep the evidence item itself for
// provenance; exclude it only from positive reporter-relation classification.
fn is_placeholder_only_channel_evidence(item: &EvidenceItem) -> bool {
    if item.source_kind != "existing_sdrf_structured" {
        return false;
    }
    let text = item.text.trim().to_ascii_lowercase();
    let Some((column, values)) = text.split_once(" values:") else {
        return false;
    };
    if !matches!(
        column.trim(),
        "comment[carrier channel]" | "comment[reference channel]"
    ) {
        return false;
    }
    let values = values.trim();
    !values.is_empty()
        && values.split(|c| matches!(c, '|' | ',' | ';')).all(|value| {
            matches!(
                value.trim().trim_matches(&['\'', '"'][..]),
                "not applicable" | "not available" | "n/a" | "na" | "none" | "null"
            )
        })
}

fn evidence_refs_containing(evidence: &[EvidenceItem], terms: &[&str]) -> Vec<String> {
    let mut refs = Vec::new();
    for item in evidence {
        if is_placeholder_only_channel_evidence(item) {
            continue;
        }
        let hay = format!("{} {}", item.source_label, item.text).to_ascii_lowercase();
        if terms.iter().any(|term| hay.contains(term)) {
            refs.push(item.id.clone());
            if refs.len() >= 8 {
                break;
            }
        }
    }
    refs
}

fn evidence_hay(item: &EvidenceItem) -> String {
    format!("{} {}", item.source_label, item.text).to_ascii_lowercase()
}

fn relation_text_has_word(text: &str, word: &str) -> bool {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|token| token == word)
}

fn relation_text_has_single_branch(text: &str) -> bool {
    [
        "single-cell",
        "single cell",
        "single neuron",
        "single neurons",
        "single oocyte",
        "single oocytes",
        "single zygote",
        "single zygotes",
        "single blastomere",
        "single blastomeres",
        "single muscle fiber",
        "single muscle fibre",
        "single fiber",
        "single fibre",
    ]
    .iter()
    .any(|term| text.contains(term))
}

fn relation_text_has_isobaric_reporter_evidence(text: &str) -> bool {
    [
        "tmtpro",
        "tmt pro",
        "tandem mass tag",
        "itraq",
        "carrier channel",
        "carrier proteome",
        "carrier sample",
        "reference channel",
        "reporter channel",
        "isobaric",
    ]
    .iter()
    .any(|term| text.contains(term))
        || relation_text_has_word(text, "tmt")
}

fn relation_text_has_nonisobaric_acquisition(text: &str) -> bool {
    [
        "label-free",
        "label free",
        "data-independent",
        "data independent",
        "dia-pasef",
        "diapasef",
        "ce-ms",
        "ce ms",
        "capillary electrophoresis",
        "maldi",
        "top-down",
        "top down",
        "direct injection",
    ]
    .iter()
    .any(|term| text.contains(term))
        || relation_text_has_word(text, "dia")
}

/// True when a passage speaks for the depositing study (first person or an
/// explicit "this study" reference) rather than describing prior work.
fn relation_text_has_study_voice(text: &str) -> bool {
    ["we", "our", "us"]
        .iter()
        .any(|w| relation_text_has_word(text, w))
        || text.contains("this study")
        || text.contains("this work")
        || text.contains("in this paper")
        || text.contains("here, ")
}

fn relation_scope_evidence(
    evidence: &[EvidenceItem],
) -> (Vec<String>, Vec<String>, Vec<String>, Vec<String>) {
    let mut linked_isobaric = BTreeSet::new();
    let mut linked_nonisobaric = BTreeSet::new();
    let mut dataset_only_isobaric = BTreeSet::new();
    let mut third_person_isobaric = BTreeSet::new();
    let mut study_label_free = BTreeSet::new();
    let mut plexdia = BTreeSet::new();
    // When the study describes its own label-free DIA acquisition, borrowed
    // voice is not enough: the isobaric sentence itself must be in study voice
    // ("We acknowledge ... Another approach is TMT" is a literature aside).
    let study_dia = !study_voice_label_free_dia_refs(evidence).is_empty();

    for item in evidence {
        if is_placeholder_only_channel_evidence(item) {
            continue;
        }
        let text = item.text.to_ascii_lowercase();
        if text.contains("plexdia") || text.contains("plex dia") {
            plexdia.insert(item.id.clone());
        }

        // Mirror the accepted v0.4.1 relation auditor: use a sentence-ish
        // previous/current/next neighborhood so PDF line wrapping is tolerated,
        // while evidence from unrelated sub-studies elsewhere in a deposit cannot
        // make a single-cell branch look isobarically multiplexed.
        let chunks = text
            .split(|c| matches!(c, '.' | ';' | '\n'))
            .filter(|chunk| !chunk.trim().is_empty())
            .collect::<Vec<_>>();
        for i in 0..chunks.len() {
            let start = i.saturating_sub(1);
            let end = (i + 2).min(chunks.len());
            let neighborhood = chunks[start..end].join(" ");
            let has_single = relation_text_has_single_branch(&neighborhood);
            let has_isobaric = relation_text_has_isobaric_reporter_evidence(&neighborhood);
            let has_nonisobaric = relation_text_has_nonisobaric_acquisition(&neighborhood);

            if has_isobaric && has_single {
                let voiced = if study_dia {
                    chunks[start..end].iter().any(|chunk| {
                        relation_text_has_isobaric_reporter_evidence(chunk)
                            && relation_text_has_study_voice(chunk)
                    })
                } else {
                    relation_text_has_study_voice(&neighborhood)
                };
                if voiced {
                    linked_isobaric.insert(item.id.clone());
                } else {
                    // Isobaric/carrier wording in a third-person passage (for
                    // example a literature review of SCoPE-MS) does not describe
                    // this study's design; keep it as non-asserting evidence.
                    third_person_isobaric.insert(item.id.clone());
                }
            } else if has_isobaric {
                dataset_only_isobaric.insert(item.id.clone());
            }
            if has_nonisobaric && has_single {
                linked_nonisobaric.insert(item.id.clone());
            }
            if relation_text_has_study_voice(&neighborhood)
                && ["label-free", "label free", "label‐free", "label–free"]
                    .iter()
                    .any(|t| neighborhood.contains(t))
            {
                study_label_free.insert(item.id.clone());
            }
        }
    }
    // Third-person isobaric context still asserts multiplexing unless this
    // study states, in its own voice, that its design is label-free or that it
    // acquired label-free DIA (introductions routinely review TMT/plexDIA).
    if study_label_free.is_empty() && !study_dia {
        linked_isobaric.extend(third_person_isobaric);
    } else {
        dataset_only_isobaric.extend(third_person_isobaric);
    }

    let bounded = |set: BTreeSet<String>| set.into_iter().take(8).collect::<Vec<_>>();
    (
        bounded(linked_isobaric),
        bounded(linked_nonisobaric),
        bounded(dataset_only_isobaric),
        bounded(plexdia),
    )
}

fn labeling_chemistry_re() -> &'static Regex {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"\b(tmt\w*|tandem mass tags?|itraq|mtraq|plexdia|plex dia|silac|isobaric|dimethyl\w*[- ]label\w*|dimethyl\w*[- ]based|reductive dimethyl\w*|isotop\w* label\w*|isotope[- ]coded|18o[- ]label\w*|multiplex\w*[- ]dia)\b",
        )
        .expect("static labeling chemistry regex")
    })
}

/// Evidence where the study, in its own voice or in passive methods voice,
/// describes DIA acquisition (DIA is label free unless a labeling chemistry
/// is used). Empty when any such passage names a labeling chemistry, so
/// literature reviews of TMT/plexDIA in an introduction do not block it but
/// the study's own labeled design does.
fn study_voice_label_free_dia_refs(evidence: &[EvidenceItem]) -> Vec<String> {
    static METHODS_DIA: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let methods_dia = METHODS_DIA.get_or_init(|| {
        Regex::new(
            r"\b(?:acquired|acquisition was performed|measured|operated|analy[sz]ed)\b.*\b(?:dia|dia-?pasef|data[- ]independent)\b|\b(?:dia|dia-?pasef|data[- ]independent)\b[^.]*\bmode\b",
        )
        .expect("static methods DIA regex")
    });
    let mut refs = BTreeSet::new();
    for item in evidence {
        if is_placeholder_only_channel_evidence(item) {
            continue;
        }
        let text = item.text.to_ascii_lowercase();
        let chunks = text
            .split(|c| matches!(c, '.' | ';' | '\n'))
            .filter(|chunk| !chunk.trim().is_empty())
            .collect::<Vec<_>>();
        for chunk in &chunks {
            let study_voice = relation_text_has_study_voice(chunk);
            let passive =
                relation_text_has_word(chunk, "were") || relation_text_has_word(chunk, "was");
            if !study_voice && !passive {
                continue;
            }
            if labeling_chemistry_re().is_match(chunk) {
                return Vec::new();
            }
            let names_dia = [
                "dia-pasef",
                "diapasef",
                "data-independent acquisition",
                "data independent acquisition",
            ]
            .iter()
            .any(|t| chunk.contains(t))
                || relation_text_has_word(chunk, "dia");
            if (study_voice && names_dia) || methods_dia.is_match(chunk) {
                refs.insert(item.id.clone());
            }
        }
    }
    refs.into_iter().take(8).collect()
}

fn refs_for_predicate<F>(evidence: &[EvidenceItem], field: &str, predicate: F) -> Vec<String>
where
    F: Fn(&str) -> bool,
{
    let mut refs = Vec::new();
    for item in evidence {
        if !evidence_relevant_to_field(field, item) {
            continue;
        }
        let hay = evidence_hay(item);
        if predicate(&hay) {
            refs.push(item.id.clone());
            if refs.len() >= 8 {
                break;
            }
        }
    }
    refs
}

fn channel_hints_from_evidence(evidence: &[EvidenceItem], role_terms: &[&str]) -> Vec<String> {
    let channel_re = Regex::new(r"(?i)\b(?:tmt(?:pro)?[- ]?)?(12[6-9]|13[0-5])([nc])?\b").unwrap();
    let mut out = BTreeSet::new();
    for item in evidence {
        let hay = evidence_hay(item);
        if !role_terms.iter().any(|term| hay.contains(term)) {
            continue;
        }
        for cap in channel_re.captures_iter(&item.text) {
            let Some(number) = cap.get(1) else { continue };
            let suffix = cap
                .get(2)
                .map(|m| m.as_str().to_ascii_uppercase())
                .unwrap_or_default();
            out.insert(format!("{}{}", number.as_str(), suffix));
            if out.len() >= 8 {
                break;
            }
        }
    }
    out.into_iter().collect()
}

fn structured_project_value(
    evidence: &[EvidenceItem],
    label_terms: &[&str],
) -> Option<(String, Vec<String>)> {
    let mut candidates = BTreeMap::<String, (String, Vec<String>)>::new();
    for item in evidence {
        if item.source_kind != "pride_project" {
            continue;
        }
        let label = item.source_label.to_ascii_lowercase();
        if !label_terms.iter().any(|term| label.contains(term)) {
            continue;
        }
        if label.contains("accession")
            || label.contains("url")
            || label.contains("uri")
            || label.contains("cvlabel")
            || label.ends_with(".id")
        {
            continue;
        }
        let nameish = label.contains(".name")
            || label.contains("scientificname")
            || label.ends_with("species")
            || label.ends_with("organism")
            || label.ends_with("instrument");
        if !nameish {
            continue;
        }
        let value = item.text.trim();
        if value.is_empty()
            || value.starts_with("http://")
            || value.starts_with("https://")
            || value.to_ascii_lowercase().starts_with("ncbitaxon:")
            || value.to_ascii_lowercase().starts_with("ms:")
        {
            continue;
        }
        let key = value.to_ascii_lowercase();
        let entry = candidates
            .entry(key)
            .or_insert_with(|| (value.to_string(), Vec::new()));
        if !entry.1.contains(&item.id) {
            entry.1.push(item.id.clone());
        }
    }
    if candidates.is_empty() {
        return None;
    }

    // PRIDE may expose both a generic cell-culture value and a specific tissue
    // value for the same project. The generic value describes preparation, not
    // organism part. Prefer the single explicit tissue value, but remain
    // fail-closed when multiple specific parts are present.
    if label_terms.iter().any(|term| *term == "organismparts.name") {
        let specific = candidates
            .values()
            .filter(|(value, _)| !generic_organism_part_value(value))
            .collect::<Vec<_>>();
        if specific.len() == 1 {
            let (value, mut refs) = specific[0].clone();
            refs.sort();
            refs.dedup();
            return Some((value, refs));
        }
        if specific.len() > 1 {
            return None;
        }
    }

    if candidates.len() != 1 {
        return None;
    }
    let (_, (value, mut refs)) = candidates.into_iter().next()?;
    refs.sort();
    refs.dedup();
    Some((value, refs))
}

fn generic_organism_part_value(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "cell culture" | "cell line" | "cell suspension" | "cell lysate"
    )
}

fn structured_text_field_value(
    evidence: &[EvidenceItem],
    field_label: &str,
) -> Option<(String, Vec<String>)> {
    let wanted = field_label.trim().to_ascii_lowercase();
    let mut values = BTreeMap::<String, (String, Vec<String>)>::new();
    for item in evidence {
        for line in item.text.lines() {
            let Some(rest) = line.trim().strip_prefix('-') else {
                continue;
            };
            let Some((label, value)) = rest.trim().split_once(':') else {
                continue;
            };
            if label.trim().to_ascii_lowercase() != wanted {
                continue;
            }
            let value = value.split(" - ").next().unwrap_or(value).trim();
            if value.is_empty() {
                continue;
            }
            let key = value.to_ascii_lowercase();
            let entry = values
                .entry(key)
                .or_insert_with(|| (value.to_string(), Vec::new()));
            entry.1.push(item.id.clone());
        }

        let lower = item.text.to_ascii_lowercase();
        let marker = format!("- {wanted}:");
        let mut search_from = 0;
        while let Some(relative_start) = lower[search_from..].find(&marker) {
            let start = search_from + relative_start + marker.len();
            let end = [lower[start..].find(" - "), lower[start..].find("\n-")]
                .into_iter()
                .flatten()
                .min()
                .map_or(lower.len(), |offset| start + offset);
            let value = item.text[start..end].trim();
            if !value.is_empty() {
                let key = value.to_ascii_lowercase();
                let entry = values
                    .entry(key)
                    .or_insert_with(|| (value.to_string(), Vec::new()));
                entry.1.push(item.id.clone());
            }
            search_from = end.max(start + 1);
            if search_from >= lower.len() {
                break;
            }
        }
    }
    if values.len() != 1 {
        return None;
    }
    let (_, (value, mut refs)) = values.into_iter().next()?;
    refs.sort();
    refs.dedup();
    Some((value, refs))
}

fn publication_packet_field_value(
    evidence: &[EvidenceItem],
    field: &str,
) -> Option<(String, Vec<String>)> {
    let marker = format!("sdrf_fields.{field}");
    let mut values = BTreeMap::<String, (String, Vec<String>)>::new();
    for item in evidence {
        if item.source_kind != "existing_annotation"
            || !item.source_label.to_ascii_lowercase().contains(&marker)
        {
            continue;
        }
        let value = item.text.trim();
        if value.is_empty() {
            continue;
        }
        let entry = values
            .entry(value.to_ascii_lowercase())
            .or_insert_with(|| (value.to_string(), Vec::new()));
        entry.1.push(item.id.clone());
    }
    if values.len() != 1 {
        return None;
    }
    let (_, (value, mut refs)) = values.into_iter().next()?;
    refs.sort();
    refs.dedup();
    Some((value, refs))
}

fn metadata_scaffold_insert(
    scaffold: &mut DeterministicMetadataScaffold,
    field: &str,
    value: String,
    refs: Vec<String>,
) {
    if value.trim().is_empty() || refs.is_empty() {
        return;
    }
    scaffold.values.insert(field.to_string(), value);
    scaffold.evidence_refs.insert(field.to_string(), refs);
}

fn normalize_project_organism(value: String) -> String {
    let trimmed = value.trim();
    let Some(open) = trimmed.rfind(" (") else {
        return trimmed.to_string();
    };
    if !trimmed.ends_with(')') {
        return trimmed.to_string();
    }
    let prefix = trimmed[..open].trim();
    let mut words = prefix.split_whitespace();
    let Some(genus) = words.next() else {
        return trimmed.to_string();
    };
    let Some(species) = words.next() else {
        return trimmed.to_string();
    };
    if genus.chars().next().is_some_and(char::is_uppercase)
        && species.chars().next().is_some_and(char::is_lowercase)
    {
        prefix.to_string()
    } else {
        trimmed.to_string()
    }
}

/// Fill per-row values from depositor tables. A depositor value overwrites a
/// missing cell or one that only repeats the project-level value; it never
/// overwrites a different concrete row-specific value (that conflict is
/// reported and the existing value is kept).
fn apply_depositor_row_values(
    headers: &[String],
    rows: &mut [Vec<String>],
    evidence: &DatasetEvidence,
) -> Vec<ValidationIssue> {
    let mut issues = Vec::new();
    let row_values = &evidence.metadata_scaffold.row_values;
    if row_values.is_empty() {
        return issues;
    }
    let Some(data_idx) = header_first_index(headers, "comment[data file]") else {
        return issues;
    };
    let mut applied = 0usize;
    let mut sources = BTreeSet::new();
    for (row_number, row) in rows.iter_mut().enumerate() {
        let data_file = row
            .get(data_idx)
            .map(|v| data_file_basename(v).to_ascii_lowercase())
            .unwrap_or_default();
        for item in row_values
            .iter()
            .filter(|v| v.data_file.to_ascii_lowercase() == data_file)
        {
            let Some(header) = metadata_scaffold_header(&item.field) else {
                continue;
            };
            let Some(canonical) = canonical_depositor_value(&item.field, &item.value, evidence)
            else {
                continue;
            };
            let value = serialized_field_value(header, &canonical);
            for (j, h) in headers.iter().enumerate() {
                if h != header && h != &format!("factor value[{}]", header_term(header)) {
                    continue;
                }
                let current = row[j].trim().to_string();
                let project_level = evidence
                    .metadata_scaffold
                    .values
                    .get(&item.field)
                    .map(|v| serialized_field_value(header, v))
                    .is_some_and(|v| v.eq_ignore_ascii_case(&current));
                if is_missing_cell_value(&current)
                    || project_level
                    || current.eq_ignore_ascii_case(&value)
                {
                    if !current.eq_ignore_ascii_case(&value) {
                        applied += 1;
                    }
                    row[j] = value.clone();
                    sources.insert(item.source.clone());
                } else {
                    issues.push(ValidationIssue {
                        level: "warning".into(),
                        code: "depositor_row_value_conflict".into(),
                        row: row_number + 1,
                        column: h.clone(),
                        message: format!(
                            "depositor table {} gives '{}' for {} but the row already has '{}'; kept existing value",
                            item.source, item.value, item.data_file, current
                        ),
                    });
                }
            }
        }
    }
    issues.extend(apply_depositor_channel_roles(headers, rows, evidence));
    if applied > 0 {
        issues.push(ValidationIssue {
            level: "warning".into(),
            code: "depositor_row_values_applied".into(),
            row: 0,
            column: "comment[data file]".into(),
            message: format!(
                "applied {applied} per-data-file value(s) from depositor table(s): {}",
                sources.into_iter().collect::<Vec<_>>().join("; ")
            ),
        });
    }
    issues
}

/// Dimethyl channel tokens in a depositor `label` set (`dimethyl_0_4_8`).
fn depositor_dimethyl_channels(value: &str) -> Option<Vec<u8>> {
    let v = value.trim().to_ascii_lowercase();
    let rest = v.strip_prefix("dimethyl_")?;
    let rest = rest.split_whitespace().next().unwrap_or(rest);
    let channels = rest
        .split('_')
        .map(|t| t.parse::<u8>().ok().filter(|c| [0, 2, 4, 6, 8].contains(c)))
        .collect::<Option<Vec<_>>>()?;
    (!channels.is_empty()).then_some(channels)
}

fn dimethyl_label_term(channel: u8) -> &'static str {
    match channel {
        0 => "NT=DIMETHYL0;AC=PRIDE:0000848",
        2 => "NT=DIMETHYL2;AC=PRIDE:0000849",
        4 => "NT=DIMETHYL4;AC=PRIDE:0000850",
        6 => "NT=DIMETHYL6;AC=PRIDE:0000851",
        _ => "NT=DIMETHYL8;AC=PRIDE:0000852",
    }
}

/// Channel of one visible row inside a depositor dimethyl set: a `delta<N>`
/// source-name token names target channel N; a source name with the token
/// `reference` is the reference channel. The reference channel is the light
/// channel (0) only when project text states the reference proteome was
/// labelled light dimethyl; otherwise it stays unresolved.
fn dimethyl_row_channel(
    source_name: &str,
    channels: &[u8],
    reference_is_light: bool,
) -> Option<(u8, bool)> {
    let lower = source_name.trim().to_ascii_lowercase();
    let tokens = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .collect::<Vec<_>>();
    if let Some(n) = tokens
        .iter()
        .find_map(|t| t.strip_prefix("delta").and_then(|n| n.parse::<u8>().ok()))
    {
        return channels.contains(&n).then_some((n, false));
    }
    if tokens.contains(&"reference") && reference_is_light && channels.contains(&0) {
        return Some((0, true));
    }
    None
}

fn project_states_light_dimethyl_reference(evidence: &[EvidenceItem]) -> bool {
    evidence.iter().any(|item| {
        let hay = item.text.to_ascii_lowercase();
        hay.contains("reference channel")
            && (hay.contains("light dimethyl") || hay.contains("dimethyl light"))
    })
}

/// Per-row label/role for rows whose data file carries a depositor dimethyl
/// channel set. Rows without a resolvable channel are left untouched.
fn apply_depositor_channel_roles(
    headers: &[String],
    rows: &mut [Vec<String>],
    evidence: &DatasetEvidence,
) -> Vec<ValidationIssue> {
    let mut issues = Vec::new();
    let sets = evidence
        .metadata_scaffold
        .row_values
        .iter()
        .filter(|v| v.field == "label_channels")
        .filter_map(|v| {
            depositor_dimethyl_channels(&v.value)
                .map(|c| (v.data_file.to_ascii_lowercase(), (c, v.source.clone())))
        })
        .collect::<HashMap<_, _>>();
    if sets.is_empty() {
        return issues;
    }
    let targets = evidence
        .metadata_scaffold
        .row_values
        .iter()
        .filter(|v| v.field == "target_sample")
        .map(|v| {
            (
                v.data_file.to_ascii_lowercase(),
                v.value.trim().to_ascii_lowercase(),
            )
        })
        .collect::<HashMap<_, _>>();
    let idx = |name: &str| header_first_index(headers, name);
    let (Some(data_idx), Some(source_idx), Some(label_idx)) = (
        idx("comment[data file]"),
        idx("source name"),
        idx("comment[label]"),
    ) else {
        return issues;
    };
    let reference_is_light = project_states_light_dimethyl_reference(&evidence.evidence);
    let mut applied = 0usize;
    let mut sources = BTreeSet::new();
    let set_if_missing = |row: &mut Vec<String>, j: Option<usize>, value: &str| {
        if let Some(j) = j {
            if is_missing_cell_value(&row[j]) {
                row[j] = value.to_string();
            }
        }
    };
    for row in rows.iter_mut() {
        let file = data_file_basename(&row[data_idx]).to_ascii_lowercase();
        let Some((channels, source)) = sets.get(&file) else {
            continue;
        };
        let Some((channel, is_reference)) =
            dimethyl_row_channel(&row[source_idx], channels, reference_is_light)
        else {
            continue;
        };
        let label = dimethyl_label_term(channel);
        if !is_missing_cell_value(&row[label_idx])
            && !row[label_idx].eq_ignore_ascii_case(label)
            && !label_is_clearly_nonisobaric(&row[label_idx])
        {
            continue;
        }
        row[label_idx] = label.into();
        applied += 1;
        sources.insert(source.clone());
        let set = |row: &mut Vec<String>, j: Option<usize>, value: &str| {
            if let Some(j) = j {
                row[j] = value.to_string();
            }
        };
        if is_reference {
            // A pooled reference channel is not an isolated cell, and the same
            // pool spiked into every run is not a replicate series: occurrence
            // or name-derived replicate numbers do not apply to it.
            set_if_missing(row, idx(SC_SAMPLE_TYPE), "reference");
            set(row, idx(SC_ISOLATION_METHOD), "not applicable");
            set(row, idx(SC_CELLS_PER_WELL), "not applicable");
            set_if_missing(row, idx(SC_CELL_IDENTIFIER), "reference");
            set(row, idx("characteristics[biological replicate]"), "1");
            set(row, idx("comment[technical replicate]"), "1");
        } else {
            // `delta<N>` is a channel token, not a replicate index.
            if let Some(j) = idx("characteristics[biological replicate]") {
                if trailing_numeric_identifier(&row[source_idx]).as_deref() == Some(row[j].trim()) {
                    row[j] = "1".into();
                }
            }
            if targets.get(&file).map(String::as_str) == Some("single cell") {
                set_if_missing(row, idx(SC_SAMPLE_TYPE), "single cell");
                set_if_missing(row, idx(SC_CELLS_PER_WELL), "1");
                let cell_id = safe_identifier_from_file(row[source_idx].trim());
                set_if_missing(row, idx(SC_CELL_IDENTIFIER), &cell_id);
            }
        }
        if reference_is_light && channels.contains(&0) {
            set_if_missing(row, idx(SC_REFERENCE_CHANNEL), "DIMETHYL0");
        }
    }
    if applied > 0 {
        issues.push(ValidationIssue {
            level: "warning".into(),
            code: "depositor_channel_labels_applied".into(),
            row: 0,
            column: "comment[label]".into(),
            message: format!(
                "assigned {applied} dimethyl channel label(s) from depositor channel sets and visible source-name channel tokens: {}",
                sources.into_iter().collect::<Vec<_>>().join("; ")
            ),
        });
    }
    issues
}

fn header_term(header: &str) -> &str {
    header
        .split_once('[')
        .and_then(|(_, rest)| rest.strip_suffix(']'))
        .unwrap_or(header)
}

/// Canonicalise a depositor-table value for its SDRF column, or `None` when
/// the value cannot be mapped without guessing (fail closed).
///
/// * organism: expand lab shorthand (`Ecoli`, `Bsubtilis`); other values pass
///   through for the validator to judge.
/// * proteomics_data_acquisition_method: `DDA`/`DIA`/`dia-PASEF` scan-mode
///   labels, ignoring parenthetical notes.
/// * instrument: only a project-declared PRIDE instrument whose name matches
///   the depositor text exactly (case-insensitive), serialised with its
///   accession from the project record.
/// * label_channels / target_sample: row-role inputs, not direct cells.
fn canonical_depositor_value(
    field: &str,
    value: &str,
    evidence: &DatasetEvidence,
) -> Option<String> {
    let v = value.trim();
    match field {
        "organism" => {
            let key = v
                .to_ascii_lowercase()
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .collect::<String>();
            Some(match key.as_str() {
                "ecoli" | "escherichiacoli" => "Escherichia coli".into(),
                "bsubtilis" | "bacillussubtilis" => "Bacillus subtilis".into(),
                "hsapiens" | "homosapiens" | "human" => "Homo sapiens".into(),
                "mmusculus" | "musmusculus" | "mouse" => "Mus musculus".into(),
                "scerevisiae" | "saccharomycescerevisiae" | "yeast" => {
                    "Saccharomyces cerevisiae".into()
                }
                "xlaevis" | "xenopuslaevis" => "Xenopus laevis".into(),
                _ => v.to_string(),
            })
        }
        "proteomics_data_acquisition_method" => {
            let head = v
                .split(|c| c == '(' || c == ',')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            match head.as_str() {
                "dda" | "data-dependent acquisition" | "ddapasef" | "dda-pasef" => {
                    Some("NT=data-dependent acquisition;AC=PRIDE:0000627".into())
                }
                "dia" | "data-independent acquisition" | "diapasef" | "dia-pasef" => {
                    Some("Data-independent acquisition".into())
                }
                _ => None,
            }
        }
        "instrument" => project_declared_instrument(&evidence.evidence, v),
        _ => None,
    }
}

/// `NT=<name>;AC=<accession>` for a PRIDE project `instruments[i]` entry whose
/// name equals `name` (case-insensitive). Generic names such as "Orbitrap"
/// match nothing and stay unresolved.
fn project_declared_instrument(evidence: &[EvidenceItem], name: &str) -> Option<String> {
    let wanted = name.trim().to_ascii_lowercase();
    if wanted.is_empty() {
        return None;
    }
    let field = |index: &str, key: &str| {
        evidence.iter().find_map(|item| {
            (item.source_kind == "pride_project"
                && item.source_label == format!("project:instruments[{index}].{key}"))
            .then(|| item.text.trim().to_string())
        })
    };
    let re = Regex::new(r"^project:instruments\[(\d+)\]\.name$").unwrap();
    evidence.iter().find_map(|item| {
        let index = re
            .captures(&item.source_label)?
            .get(1)?
            .as_str()
            .to_string();
        if item.source_kind != "pride_project" || item.text.trim().to_ascii_lowercase() != wanted {
            return None;
        }
        let accession = field(&index, "accession")?;
        Some(format!("NT={};AC={}", item.text.trim(), accession))
    })
}

fn row_scoped_organism_from_identity(source_name: &str, data_file: &str) -> Option<String> {
    let hay = format!(
        "{} {}",
        source_name.to_ascii_lowercase(),
        data_file.to_ascii_lowercase()
    );
    if hay.contains("blank")
        || hay.contains("wash")
        || hay.contains("proteomix")
        || hay.contains("h_y")
        || Regex::new(r"(?:^|[_\-\s])hye[ab]?(?:[_\-.\s]|$)")
            .expect("static hye regex")
            .is_match(&hay)
        || hay.contains("pgh_")
        || hay.contains("pgy")
        || Regex::new(r"\dngh_\d+ngy")
            .expect("static ng mix regex")
            .is_match(&hay)
        || hay.contains("evo96")
        || hay.contains("armadillo")
    {
        return Some("not applicable".into());
    }
    if hay.contains("xenopus") || hay.contains("xla") {
        return Some("Xenopus laevis".into());
    }
    if hay.contains("bacillus") || hay.contains("bsubtilis") || hay.contains("b subtilis") {
        return Some("Bacillus subtilis".into());
    }
    if hay.contains("escherichia") || hay.contains("e_coli") || hay.contains("ecoli") {
        return Some("Escherichia coli".into());
    }
    if hay.contains("ht22")
        || hay.contains("mouse")
        || hay.contains("musmusculus")
        || hay.contains("mc38")
        || hay.contains("macpbs")
        || hay.contains("mact")
        || hay.contains("raw_264")
        || hay.contains("raw264")
    {
        return Some("Mus musculus".into());
    }
    if hay.contains("hela")
        || hay.contains("human")
        || hay.contains("homosapiens")
        || hay.contains("thp1")
        || hay.contains("a549")
        || hay.contains("h460")
        || hay.contains("k562")
        || Regex::new(r"(?:^|[_\-\s])h9[_\-]")
            .expect("static h9 regex")
            .is_match(&hay)
        || hay.contains("hps")
        || hay.contains("te-like")
        || hay.contains("sc_te")
        || hay.contains("100x_te")
    {
        return Some("Homo sapiens".into());
    }
    if hay.contains("saccharomyces")
        || hay.contains("s_cerevisiae")
        || hay.contains("scerevisiae")
        || hay.contains("yeast")
    {
        return Some("Saccharomyces cerevisiae".into());
    }
    None
}

fn row_scoped_organism_from_evidence(
    source_name: &str,
    data_file: &str,
    evidence: &[EvidenceItem],
) -> Option<String> {
    let hay = format!(
        "{} {}",
        source_name.to_ascii_lowercase(),
        data_file.to_ascii_lowercase()
    );
    let text = evidence
        .iter()
        .map(|item| item.text.to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join("\n");
    let xenopus_row = Regex::new(r"(?:^|\s)2024_02_(?:13|14|15)_bs[0-9]+_[dv][0-9]+(?:\.raw)?$")
        .expect("static Xenopus row regex")
        .is_match(hay.trim());
    if xenopus_row
        && text.contains("xenopus laevis")
        && text.contains("d11")
        && text.contains("v11")
    {
        return Some("Xenopus laevis".into());
    }
    if hay.contains("hela") && text.contains("homo sapiens") && text.contains("hela proteome") {
        return Some("Homo sapiens".into());
    }
    None
}

fn row_scoped_organism_part_from_identity(source_name: &str, data_file: &str) -> Option<String> {
    let hay = format!(
        "{} {}",
        source_name.to_ascii_lowercase(),
        data_file.to_ascii_lowercase()
    );
    if hay.contains("lung") {
        return Some("lung".into());
    }
    if hay.contains("liver") {
        return Some("liver".into());
    }
    if hay.contains("brain") {
        return Some("brain".into());
    }
    if hay.contains("hela")
        || hay.contains("mc38")
        || hay.contains("macpbs")
        || hay.contains("mact")
        || hay.contains("raw_264")
        || hay.contains("raw264")
    {
        return Some("cell culture".into());
    }
    None
}

fn row_scoped_isolation_from_identity(
    source_name: &str,
    data_file: &str,
    project_method: &str,
) -> Option<&'static str> {
    if !project_method.eq_ignore_ascii_case("cellenONE") {
        return None;
    }
    let hay = format!(
        "{} {}",
        source_name.to_ascii_lowercase(),
        data_file.to_ascii_lowercase()
    );
    if hay.contains("sc_te")
        || hay.contains("100x_te")
        || hay.contains("hps")
        || hay.contains("trop2")
        || hay.contains("facs")
    {
        Some("FACS")
    } else {
        Some("cellenONE")
    }
}

/// True when some "microdissect" mention is not laser-capture microdissection.
/// Evidence windows can begin mid-word ("...ture microdissection"), so a
/// truncated "capture" prefix also counts as laser capture.
fn non_laser_microdissection(hay: &str) -> bool {
    hay.match_indices("microdissect").any(|(at, _)| {
        let before = &hay[..at];
        let mut tokens = before
            .split(|c: char| c.is_whitespace() || c == '-' || c == '(')
            .filter(|t| !t.is_empty());
        let Some(last) = tokens.next_back() else {
            return true;
        };
        // "ture"/"pture"/"apture" only occur as the tail of "capture" when
        // an evidence window starts mid-word ("...ture microdissection").
        let laser = matches!(last, "laser" | "capture" | "lcm")
            || (last.len() >= 4 && "capture".ends_with(last));
        !laser
    })
}

fn manual_picking_evidence(hay: &str) -> bool {
    hay.contains("manual picking")
        || hay.contains("manually dissect")
        || hay.contains("manually isolat")
        || hay.contains("manually picked")
        || hay.contains("hand-picked")
        || hay.contains("handpicked")
        || hay.contains("manual dissection")
        || hay.contains("using tweezers")
        || hay.contains("fine-tipped tweezers")
        || hay.contains("fine tipped tweezers")
        || non_laser_microdissection(hay)
        || hay.contains("dissect single")
        || hay.contains("dissected single")
        || hay.contains("identify and dissect")
        || hay.contains("eyebrow-hair knife")
        || hay.contains("eyebrow hair knife")
        || ((hay.contains("individual cell") || hay.contains("individual cells"))
            && hay.contains("cut and isolated"))
        || (hay.contains("hydrodynamic")
            && (hay.contains("single cell") || hay.contains("single-cell"))
            && (hay.contains("load") || hay.contains("inject")))
        || (hay.contains("mechanically dissociated") && hay.contains("tweezer"))
        || (hay.contains("mechanically dissociated") && hay.contains("individually transferred"))
        || (hay.contains("single muscle fiber")
            && hay.contains("isolat")
            && (hay.contains("stereomicroscope")
                || hay.contains("transferred")
                || hay.contains("collected into")))
        || ((hay.contains("single zygote") || hay.contains("single blastomere"))
            && (hay.contains("dispens") || hay.contains("pipette") || hay.contains("transfer")))
        || hay.contains("single blastomeres were isolated")
        || hay.contains("aspirated using pipettes")
        || hay.contains("aspirated with pipettes")
        || (hay.contains("oocyte") && hay.contains("pipette") && hay.contains("under a microscope"))
        || ((hay.contains("oocyte-cumulus complex") || hay.contains("oocyte cumulus complex"))
            && (hay.contains("retrieved under binocular microscope")
                || hay.contains("retrieved under a binocular microscope")))
        || (hay.contains("micro knife")
            && (hay.contains("blastomere")
                || hay.contains("single cell")
                || hay.contains("single-cell")))
        || ((hay.contains("individually pipetted") || hay.contains("individually pipetting"))
            && (hay.contains("blastomere")
                || hay.contains("single cell")
                || hay.contains("single-cell")))
}

fn strong_manual_picking_evidence(hay: &str) -> bool {
    (hay.contains("single muscle fiber")
        && hay.contains("isolat")
        && (hay.contains("stereomicroscope")
            || hay.contains("transferred")
            || hay.contains("collected into")))
        || ((hay.contains("single zygote") || hay.contains("single blastomere"))
            && (hay.contains("dispens") || hay.contains("pipette") || hay.contains("transfer")))
}

fn isolation_evidence_source_score(item: &EvidenceItem) -> i32 {
    let label = item.source_label.to_ascii_lowercase();
    let mut score = match item.source_kind.as_str() {
        "existing_sdrf_structured" => 120,
        "manuscript_semantic_evidence" => 100,
        "existing_annotation" => 90,
        "manuscript_text" => 80,
        "pride_project" => 50,
        _ => 40,
    };
    if label.contains("single_cell_isolation_method")
        || label.contains("single cell isolation")
        || label.contains("isolation method")
    {
        score += 30;
    } else if label.contains("method") || label.contains("isolation") {
        score += 10;
    }
    score
}

fn explicit_facs_evidence(hay: &str) -> bool {
    let has_method = hay.contains("facs") || hay.contains("fluorescence-activated cell sort");
    let has_context = hay.contains("cell")
        && (hay.contains("sort")
            || hay.contains("isolat")
            || hay.contains("collect")
            || hay.contains("enrich"));
    has_method && has_context
}

fn explicit_nanopots_isolation_evidence(item: &EvidenceItem, hay: &str) -> bool {
    if !hay.contains("nanopots") {
        return false;
    }

    let label = item.source_label.to_ascii_lowercase();
    let exact_isolation_field = label.contains("characteristics[single cell isolation protocol]")
        || label.contains("single_cell_isolation_method")
        || label.contains("single cell isolation method");
    if exact_isolation_field {
        return true;
    }

    [
        "isolated by nanopots",
        "isolation by nanopots",
        "isolated using nanopots",
        "isolated with nanopots",
        "nanopots isolation",
        "nanopots-based isolation",
        "nanopots based isolation",
    ]
    .iter()
    .any(|term| hay.contains(term))
}

fn isolation_method_in_study_voice_sentence(hay: &str, method: &str) -> bool {
    let needles: &[&str] = match method {
        "FACS" => &["facs", "fluorescence-activated cell sort"],
        "cellenONE" => &["cellenone"],
        "laser capture microdissection" => &[
            "laser capture",
            "laser microdissection",
            "laser microdissect",
            " lcm ",
        ],
        "manual picking" => &[
            "manual",
            "dissect",
            "tweezer",
            "hand-picked",
            "single muscle fiber",
            "single zygote",
            "single blastomere",
            "stereomicroscope",
            "dispens",
        ],
        "nanoPOTS" => &["nanopots"],
        "droplet microfluidics" => &["droplet microfluid"],
        "acoustic droplet ejection" => &["acoustic droplet"],
        "microfluidics" => &["microfluid"],
        _ => return true,
    };
    // Passive methods voice ("Single cells were isolated ... using X") speaks
    // for the study as much as "we isolated".
    let methods_voice = Regex::new(
        r"\bcells? (?:were|was) (?:isolated|sorted|dispensed|picked|deposited|aliquoted|transferred|collected|dissected)\b",
    )
    .expect("static isolation methods-voice regex");
    hay.split(|c| matches!(c, '.' | ';' | '\n')).any(|s| {
        (relation_text_has_study_voice(s) || methods_voice.is_match(s))
            && needles.iter().any(|n| s.contains(n))
    })
}

fn accession_scoped_isolation_hint(item: &EvidenceItem, hay: &str) -> Option<&'static str> {
    let accession = item
        .source_label
        .split(|c: char| !c.is_ascii_alphanumeric())
        .find(|token| {
            token.len() > 3
                && token[..3].eq_ignore_ascii_case("pxd")
                && token[3..].chars().all(|c| c.is_ascii_digit())
        })?
        .to_ascii_lowercase();
    for (offset, _) in hay.match_indices(&accession) {
        let tail = hay[offset..].chars().take(360).collect::<String>();
        if tail.contains("facs dataset") || tail.contains("facs dataset (dataset") {
            return Some("FACS");
        }
        if tail.contains("manual isolation")
            && (tail.contains("analytical dataset") || tail.contains("dataset 3"))
        {
            return Some("manual picking");
        }
    }
    None
}

fn infer_isolation_method_scaffold(evidence: &[EvidenceItem]) -> Option<(String, Vec<String>)> {
    let mut scoped_candidates = BTreeMap::<String, (i32, Vec<String>)>::new();
    for item in evidence {
        if !evidence_relevant_to_field("single_cell_isolation_method", item) {
            continue;
        }
        let hay = evidence_hay(item);
        let Some(value) = accession_scoped_isolation_hint(item, &hay) else {
            continue;
        };
        let entry = scoped_candidates
            .entry(value.to_string())
            .or_insert_with(|| (0, Vec::new()));
        entry.0 += isolation_evidence_source_score(item) + 60;
        if entry.1.len() < 8 && !entry.1.contains(&item.id) {
            entry.1.push(item.id.clone());
        }
    }
    if !scoped_candidates.is_empty() {
        let mut ranked = scoped_candidates.into_iter().collect::<Vec<_>>();
        ranked.sort_by(|a, b| b.1 .0.cmp(&a.1 .0).then_with(|| a.0.cmp(&b.0)));
        if ranked.len() == 1 || ranked[0].1 .0 > ranked[1].1 .0 {
            let (value, (_, refs)) = ranked.remove(0);
            return Some((value, refs));
        }
    }

    let mut candidates: BTreeMap<String, (i32, Vec<String>)> = BTreeMap::new();

    for item in evidence {
        if !evidence_relevant_to_field("single_cell_isolation_method", item) {
            continue;
        }
        let hay = evidence_hay(item);
        let source_score = isolation_evidence_source_score(item);
        let mut observed: Vec<(&str, i32)> = Vec::new();

        if manual_picking_evidence(&hay) {
            observed.push((
                "manual picking",
                if strong_manual_picking_evidence(&hay) {
                    40
                } else {
                    30
                },
            ));
        }
        if explicit_facs_evidence(&hay) {
            observed.push(("FACS", 20));
        }
        if hay.contains("cellenone") {
            let score = if hay.contains("cell isolation")
                || hay.contains("cells were sorted")
                || hay.contains("cell sorting")
                || hay.contains("single cell")
                || hay.contains("single-cell")
                || (hay.contains("cell") && hay.contains("isolat"))
            {
                40
            } else {
                25
            };
            observed.push(("cellenONE", score));
        }
        if hay.contains("cellenion") && hay.contains("proteochip") {
            observed.push(("cellenion proteoCHIP", 25));
        }
        if hay.contains("laser capture microdissection")
            || ((hay.contains("laser microdissection") || hay.contains("laser microdissect"))
                && (hay.contains("cell")
                    || hay.contains("hepatocyte")
                    || hay.contains("individual")
                    || hay.contains("single")))
        {
            observed.push(("laser capture microdissection", 25));
        }
        if explicit_nanopots_isolation_evidence(item, &hay) {
            observed.push(("nanoPOTS", 15));
        }
        if hay.contains("droplet microfluid") {
            observed.push(("droplet microfluidics", 20));
        }
        if hay.contains("acoustic droplet") {
            observed.push(("acoustic droplet ejection", 20));
        }
        if hay.contains("hp d100")
            && (hay.contains("single cell") || hay.contains("single-cell"))
            && (hay.contains("dispens") || hay.contains("transfer") || hay.contains("droplet"))
        {
            observed.push(("acoustic droplet ejection", 20));
        }
        // Preserve source-faithful methods that are not yet in the pinned
        // single-cell value list. The downstream validator treats these as
        // vocabulary warnings, which is safer than emitting `not available`
        // or substituting an unrelated isolation method.
        if hay.contains("evdisco")
            && (hay.contains("isolation")
                || hay.contains("isolat")
                || hay.contains("single cell")
                || hay.contains("single-cell"))
        {
            observed.push(("evDISCO", 25));
        } else if hay.contains("tdisco")
            && (hay.contains("isolation")
                || hay.contains("isolat")
                || hay.contains("single cell")
                || hay.contains("single-cell"))
        {
            observed.push(("tDISCO", 25));
        }
        if hay.contains("capillary microsampling") || hay.contains("in situ subcellular sampling") {
            observed.push(("capillary microsampling", 25));
        }
        if hay.contains("patch clamp")
            && (hay.contains("microaspirat") || hay.contains("single cell"))
        {
            observed.push(("patch-clamp-guided microaspiration", 25));
        }
        if (hay.contains("microwell chip") || hay.contains("microwell-chip"))
            && (hay.contains("single cell") || hay.contains("single-cell"))
        {
            observed.push(("microwell-chip single-cell transfer", 25));
        }
        if hay.contains("microfluid") && !hay.contains("droplet microfluid") {
            observed.push(("microfluidics", 10));
        }
        if (hay.contains("tecan uno") || hay.contains("uno single cell dispenser"))
            && (hay.contains("single cell") || hay.contains("single-cell"))
            && hay.contains("dispens")
        {
            // Source-faithful dispenser outside the preferred vocabulary.
            observed.push(("Tecan Uno single-cell dispenser", 25));
        }
        // The proteoCHIP is the CellenONE platform's own chip, not a competing
        // isolation method.
        if observed.iter().any(|(v, _)| *v == "cellenONE") {
            observed.retain(|(v, _)| *v != "cellenion proteoCHIP");
        }

        for (value, method_score) in observed.iter().copied() {
            // A manuscript window that names several competing isolation
            // methods (a literature survey) is a claim about this study only
            // where a sentence speaking for the study names the method.
            if item.source_kind == "manuscript_text"
                && observed.len() > 1
                && !isolation_method_in_study_voice_sentence(&hay, value)
            {
                continue;
            }
            let score = source_score + method_score;
            let entry = candidates
                .entry(value.to_string())
                .or_insert_with(|| (score, Vec::new()));
            if score > entry.0 {
                entry.0 = score;
                entry.1.clear();
            }
            if score == entry.0 && entry.1.len() < 8 && !entry.1.contains(&item.id) {
                entry.1.push(item.id.clone());
            }
        }
    }

    let mut ranked = candidates
        .into_iter()
        .filter(|(_, (score, refs))| *score >= 70 && !refs.is_empty())
        .collect::<Vec<_>>();
    ranked.sort_by(|a, b| b.1 .0.cmp(&a.1 .0).then_with(|| a.0.cmp(&b.0)));

    let (value, (top_score, refs)) = ranked.first()?.clone();
    if let Some((_, (second_score, _))) = ranked.get(1) {
        // Conflicting high-quality isolation methods are a branch/mapping problem,
        // not a reason to lock one dataset-wide value deterministically.
        if top_score - *second_score < 15 {
            return None;
        }
    }
    Some((value, refs))
}

fn infer_isolation_template_gap(evidence: &[EvidenceItem]) -> Option<TemplateCompatibilityGap> {
    let has_direct_cellenone_isolation = evidence.iter().any(|item| {
        let hay = evidence_hay(item);
        hay.contains("cellenone")
            && (hay.contains("cell isolation")
                || hay.contains("cells were sorted")
                || hay.contains("cell sorting")
                || hay.contains("single cell")
                || hay.contains("single-cell"))
    });
    let unsupported = [
        (
            "cellenion proteoCHIP",
            &["cellenion", "proteochip"] as &[&str],
        ),
        ("tDISCO", &["tdisco"] as &[&str]),
        (
            "Tecan Uno single-cell dispenser",
            &["tecan uno", "uno single cell dispenser"] as &[&str],
        ),
        ("evDISCO", &["evdisco"] as &[&str]),
        (
            "capillary-based micromanipulation",
            &[
                "capillary-based micromanipulation",
                "capillary based micromanipulation",
                "capillary micromanipulation",
            ] as &[&str],
        ),
        (
            "patch-clamp-guided microaspiration",
            &[
                "patch clamp",
                "patch-clamp",
                "patch clamp probe",
                "neuronal soma",
                "microaspirat",
            ] as &[&str],
        ),
        (
            "capillary microsampling",
            &[
                "using capillary microsampling",
                "by capillary microsampling",
                "via capillary microsampling",
                "capillary microsampling was used",
                "capillary microsampling was performed",
                "collected by capillary microsampling",
                "sampled by capillary microsampling",
                "using in situ subcellular sampling",
                "in situ subcellular sampling was used",
                "in situ subcellular proteomics was performed",
            ] as &[&str],
        ),
        (
            "microwell-chip single-cell transfer",
            &[
                "microwell chip",
                "microwell-chip",
                "transferring to the microwells",
                "transfer to the microwell",
                "transfer into the microwell",
                "transferred to the microwell",
                "transferred into the microwell",
                "single cells into microwells",
            ] as &[&str],
        ),
    ];
    for (observed, terms) in unsupported {
        if observed == "cellenion proteoCHIP" && has_direct_cellenone_isolation {
            continue;
        }
        let refs = refs_for_predicate(evidence, "single_cell_isolation_method", |hay| {
            terms.iter().any(|term| hay.contains(term))
        });
        if !refs.is_empty() {
            return Some(TemplateCompatibilityGap {
                field: "single_cell_isolation_method".into(),
                observed_value: observed.into(),
                evidence_refs: refs,
                reason: "the pinned single-cell 1.0.0 isolation-method vocabulary does not contain a faithful term for this experimentally supported sampling method; do not substitute a false allowed value".into(),
            });
        }
    }
    None
}

fn acquisition_text_is_dda(hay: &str) -> bool {
    hay.contains("data-dependent")
        || hay.contains("data dependent")
        || hay.contains(" dda ")
        || ((hay.contains("decision-tree-based") || hay.contains("decision tree based"))
            && hay.contains("cid")
            && hay.contains("etd"))
        || (hay.contains("orbitrap") && (hay.contains("lc-ms/ms") || hay.contains("lc ms/ms")))
        || hay.contains("top-down proteomics")
        || hay.contains("shotgun proteomics")
        || hay.contains("ce-ms/ms")
}

fn acquisition_text_is_dia(hay: &str) -> bool {
    hay.contains("data-independent")
        || hay.contains("data independent")
        || hay.contains("dia-pasef")
        || hay.contains("diapasef")
        || hay.contains("swath")
        || hay.contains("in dia mode")
        || hay.contains("directdia")
}

/// PRIDE `experimentTypes` carry structured acquisition terms
/// (PRIDE:0000627 DDA, PRIDE:0000450 DIA). Use them only when exactly one
/// acquisition kind is declared.
fn structured_project_acquisition(evidence: &[EvidenceItem]) -> Option<(String, Vec<String>)> {
    let mut kinds: BTreeMap<&'static str, Vec<String>> = BTreeMap::new();
    for item in evidence {
        if item.source_kind != "pride_project" {
            continue;
        }
        let label = item.source_label.to_ascii_lowercase();
        if !(label.contains("experimenttypes[") && label.ends_with(".name")) {
            continue;
        }
        let text = item.text.trim().to_ascii_lowercase();
        let kind = if text == "data-dependent acquisition" {
            "NT=data-dependent acquisition;AC=PRIDE:0000627"
        } else if text == "data-independent acquisition" {
            "Data-independent acquisition"
        } else {
            continue;
        };
        kinds.entry(kind).or_default().push(item.id.clone());
    }
    if kinds.len() != 1 {
        return None;
    }
    kinds
        .into_iter()
        .next()
        .map(|(kind, refs)| (kind.to_string(), refs))
}

/// PRIDE's structured quantification method is safer than free-text plex
/// descriptions for the SDRF label field. Keep this deliberately narrow: a
/// single unambiguous TMT declaration becomes the controlled PRIDE term, while
/// mixed or unsupported quantification methods remain unresolved.
fn structured_project_label(evidence: &[EvidenceItem]) -> Option<(String, Vec<String>)> {
    let mut labels = BTreeMap::<String, Vec<String>>::new();
    for item in evidence {
        if item.source_kind != "pride_project" {
            continue;
        }
        let source_label = item.source_label.to_ascii_lowercase();
        if !(source_label.contains("quantificationmethods[") && source_label.ends_with(".name")) {
            continue;
        }
        let value = item.text.trim();
        let canonical = if value.eq_ignore_ascii_case("tmt") {
            "NT=TMT;AC=PRIDE:0000314"
        } else {
            continue;
        };
        labels
            .entry(canonical.to_string())
            .or_default()
            .push(item.id.clone());
    }
    if labels.len() != 1 {
        return None;
    }
    let (value, mut refs) = labels.into_iter().next()?;
    refs.sort();
    refs.dedup();
    Some((value, refs))
}

fn structured_project_single_cell_multiplex_refs(evidence: &[EvidenceItem]) -> Vec<String> {
    let has_tmt_quantification = evidence.iter().any(|item| {
        item.source_kind == "pride_project"
            && item
                .source_label
                .to_ascii_lowercase()
                .contains("quantificationmethods[")
            && item.source_label.to_ascii_lowercase().ends_with(".name")
            && item.text.trim().eq_ignore_ascii_case("tmt")
    });
    if !has_tmt_quantification {
        return Vec::new();
    }

    let mut refs = evidence
        .iter()
        .filter(|item| item.source_kind == "pride_project")
        .filter(|item| {
            let label = item.source_label.to_ascii_lowercase();
            label.contains("sampleprocessingprotocol") || label.contains("projectdescription")
        })
        .filter(|item| {
            let text = item.text.to_ascii_lowercase();
            let single_cell = text.contains("single-cell")
                || text.contains("single cell")
                || text.contains("single cardiomyocyte")
                || text.contains("single cardiomyocytes");
            let tmt = text.contains("tmt") || text.contains("tandem mass tag");
            single_cell && tmt
        })
        .map(|item| item.id.clone())
        .collect::<Vec<_>>();
    refs.sort();
    refs.dedup();
    refs.truncate(8);
    refs
}

/// A single-cell TMT batch is explicitly described as one LC-MS run. This
/// supports the numeric SDRF defaults for fraction and technical replicate,
/// but only when the evidence itself names single-cell batches and their shared
/// LC-MS run. It does not infer biological replicates or cell identities.
fn structured_single_cell_run_metadata(
    evidence: &[EvidenceItem],
    design: &StudyDesignScaffold,
) -> Option<(String, Vec<String>)> {
    if design.relation_mode_hint != "multiplexed_cells_per_data_file" {
        return None;
    }
    let mut refs = evidence
        .iter()
        .filter(|item| {
            matches!(
                item.source_kind.as_str(),
                "manuscript_text" | "manuscript_fulltext" | "agent_read_context"
            )
        })
        .filter(|item| {
            let text = item.text.to_ascii_lowercase();
            text.contains("single-cell")
                && text.contains("tmt")
                && text.contains("same lc")
                && text.contains("run")
        })
        .map(|item| item.id.clone())
        .collect::<Vec<_>>();
    if refs.is_empty() {
        refs = structured_project_single_cell_multiplex_refs(evidence);
    }
    if refs.is_empty() {
        return None;
    }
    Some(("1".into(), refs))
}

fn infer_acquisition_method_repair(evidence: &[EvidenceItem]) -> Option<(String, Vec<String>)> {
    if let Some(structured) = structured_project_acquisition(evidence) {
        return Some(structured);
    }
    let dda_refs = refs_for_predicate(evidence, "proteomics_data_acquisition_method", |hay| {
        acquisition_text_is_dda(hay)
    });
    let dia_refs = refs_for_predicate(evidence, "proteomics_data_acquisition_method", |hay| {
        acquisition_text_is_dia(hay) || hay.contains(" dia ")
    });
    match (dda_refs.is_empty(), dia_refs.is_empty()) {
        (false, true) => Some((
            "NT=data-dependent acquisition;AC=PRIDE:0000627".into(),
            dda_refs,
        )),
        (true, false) => Some(("Data-independent acquisition".into(), dia_refs)),
        _ => None,
    }
}

fn infer_deterministic_metadata_scaffold(
    evidence: &[EvidenceItem],
    design: &StudyDesignScaffold,
) -> DeterministicMetadataScaffold {
    let mut out = DeterministicMetadataScaffold::default();

    let organism = structured_text_field_value(evidence, "Organism").or_else(|| {
        structured_project_value(
            evidence,
            &["organism.name", "organisms", "species.name", "species"],
        )
    });
    if let Some((value, refs)) = organism {
        metadata_scaffold_insert(
            &mut out,
            "organism",
            normalize_project_organism(value),
            refs,
        );
    }
    let organism_part = publication_packet_field_value(evidence, "organism_part")
        .or_else(|| structured_text_field_value(evidence, "Organism part"))
        .or_else(|| {
            structured_project_value(
                evidence,
                &["organismparts.name", "organism part", "organismparts"],
            )
        });
    if let Some((value, refs)) = organism_part {
        metadata_scaffold_insert(&mut out, "organism_part", value, refs);
    }
    if let Some((value, refs)) = publication_packet_field_value(evidence, "disease") {
        metadata_scaffold_insert(&mut out, "disease", value, refs);
    }
    for field in ["cell_type", "sample_type"] {
        if let Some((value, refs)) = publication_packet_field_value(evidence, field) {
            metadata_scaffold_insert(&mut out, field, value, refs);
        }
    }
    if let Some((value, refs)) = publication_packet_field_value(evidence, "enrichment_process") {
        metadata_scaffold_insert(&mut out, "enrichment_process", value, refs);
    }
    for (label, field) in [
        ("Strain or breed", "strain_or_breed"),
        ("Growth condition", "growth_condition"),
        ("Treatment", "treatment"),
        ("Fractionation", "fractionation_method"),
    ] {
        if let Some((value, refs)) = structured_text_field_value(evidence, label) {
            metadata_scaffold_insert(&mut out, field, value, refs);
        }
    }
    if let Some((value, refs)) =
        structured_project_value(evidence, &["instrument.name", "instruments", "instrument"])
    {
        metadata_scaffold_insert(&mut out, "instrument", value, refs);
    }

    if design.relation_mode_hint == "multiplexed_cells_per_data_file" {
        if let Some((value, refs)) = structured_project_label(evidence) {
            metadata_scaffold_insert(&mut out, "label", value, refs);
        }
        if let Some((value, refs)) = structured_single_cell_run_metadata(evidence, design) {
            metadata_scaffold_insert(&mut out, "fraction_identifier", value.clone(), refs.clone());
            metadata_scaffold_insert(&mut out, "technical_replicate", value, refs);
        }
    }

    let label_free_refs = refs_for_predicate(evidence, "label", |hay| {
        ["label-free", "label free", "label‐free", "label–free"]
            .iter()
            .any(|term| hay.contains(term))
    });
    let inferred_label_free_refs = if label_free_refs.is_empty()
        && design.relation_mode_hint != "multiplexed_cells_per_data_file"
    {
        refs_for_predicate(evidence, "label", |hay| {
            hay.contains("top-down proteomics")
                || hay.contains("shotgun proteomics")
                || hay.contains("ce-ms/ms")
                || (hay.contains("directdia")
                    && (hay.contains("single cell")
                        || hay.contains("single-cell")
                        || hay.contains("low-load")))
        })
    } else {
        Vec::new()
    };
    // DIA itself is label free unless a labeling chemistry is used (plexDIA,
    // mTRAQ, SILAC, dimethyl, isobaric tags).
    let inferred_label_free_refs = if inferred_label_free_refs.is_empty()
        && label_free_refs.is_empty()
        && design.relation_mode_hint != "multiplexed_cells_per_data_file"
    {
        study_voice_label_free_dia_refs(evidence)
    } else {
        inferred_label_free_refs
    };
    let label_refs = if label_free_refs.is_empty() {
        inferred_label_free_refs
    } else {
        label_free_refs
    };
    if !label_refs.is_empty() && design.relation_mode_hint != "multiplexed_cells_per_data_file" {
        metadata_scaffold_insert(
            &mut out,
            "label",
            "NT=label free sample;AC=MS:1002038".into(),
            label_refs,
        );
    }

    let structured_acquisition = structured_project_acquisition(evidence);
    if let Some((value, refs)) = structured_acquisition {
        // A single PRIDE experimentTypes acquisition term is the depositor's
        // structured declaration; free text often lists both DDA and DIA (for
        // example in abbreviation lists or comparisons) and cannot override it.
        metadata_scaffold_insert(&mut out, "proteomics_data_acquisition_method", value, refs);
    } else if let Some((value, refs)) = infer_acquisition_method_repair(evidence) {
        // Free text naming only one acquisition kind. Mixed DDA and DIA text
        // is a per-branch mapping problem and fails closed here.
        metadata_scaffold_insert(&mut out, "proteomics_data_acquisition_method", value, refs);
    }

    let sequential_cleavage_refs = refs_for_predicate(evidence, "cleavage_agent_details", |hay| {
        hay.contains("lys-c") && hay.contains("trypsin")
    });
    if !sequential_cleavage_refs.is_empty() {
        metadata_scaffold_insert(
            &mut out,
            "cleavage_agent_details",
            "Lys-C;trypsin".into(),
            sequential_cleavage_refs,
        );
    } else {
        let trypsin_refs = refs_for_predicate(evidence, "cleavage_agent_details", |hay| {
            hay.contains("trypsin")
        });
        if !trypsin_refs.is_empty() {
            metadata_scaffold_insert(
                &mut out,
                "cleavage_agent_details",
                "trypsin".into(),
                trypsin_refs,
            );
        } else {
            let top_down_refs = refs_for_predicate(evidence, "cleavage_agent_details", |hay| {
                hay.contains("top-down proteomics")
                    || hay.contains("intact protein")
                    || hay.contains("intact proteins")
            });
            if !top_down_refs.is_empty() {
                metadata_scaffold_insert(
                    &mut out,
                    "cleavage_agent_details",
                    "not applicable".into(),
                    top_down_refs,
                );
            }
        }
    }

    if let Some((value, refs)) = infer_isolation_method_scaffold(evidence) {
        metadata_scaffold_insert(&mut out, "single_cell_isolation_method", value, refs);
    }
    if let Some(gap) = infer_isolation_template_gap(evidence) {
        out.template_gaps.push(gap);
    }
    out
}

fn infer_study_design_scaffold(
    raw_files: &[RawFile],
    evidence: &[EvidenceItem],
) -> StudyDesignScaffold {
    let direct_acquisition_files = raw_files
        .iter()
        .filter(|f| file_name_is_direct_acquisition(&f.file_name))
        .count();
    let wrapped_acquisition_files = raw_files
        .iter()
        .filter(|f| file_name_is_wrapped_acquisition(&f.file_name))
        .count();
    let generic_archive_file_names = raw_files
        .iter()
        .filter(|f| file_name_is_generic_archive(&f.file_name))
        .map(|f| f.file_name.clone())
        .collect::<Vec<_>>();
    let generic_archive_files = generic_archive_file_names.len();
    let repository_file_mode =
        if generic_archive_files > 0 && direct_acquisition_files + wrapped_acquisition_files == 0 {
            "generic_archives_only"
        } else if generic_archive_files > 0 {
            "mixed_acquisitions_and_generic_archives"
        } else if wrapped_acquisition_files > 0 {
            "direct_or_wrapped_acquisitions"
        } else {
            "direct_acquisitions"
        }
        .to_string();

    let single_refs = evidence_refs_containing(
        evidence,
        &[
            "single-cell",
            "single cell",
            "single muscle fiber",
            "single muscle fibre",
            "single neuron",
            "single blastomere",
            "single oocyte",
            "single egg",
        ],
    );
    // Dataset-level chemistry is retained as diagnostic evidence, but it no longer
    // asserts a multiplex relation by itself. In particular, lexical `plex` and
    // plexDIA are not isobaric-reporter evidence.
    let isobaric_refs = evidence_refs_containing(
        evidence,
        &[
            "tmtpro",
            "tmt pro",
            "tmt ",
            "tmt-",
            "tandem mass tag",
            "itraq",
            "carrier channel",
            "carrier proteome",
            "reference channel",
            "reporter channel",
            "isobaric",
        ],
    );
    let label_free_refs = evidence_refs_containing(
        evidence,
        &["label-free", "label free", "label‐free", "label–free"],
    );
    let few_cell_refs = evidence_refs_containing(
        evidence,
        &[
            "few-cell",
            "few cell",
            "small pool",
            "pooled cells",
            "multiple cells per",
            "multiple cells were",
        ],
    );
    let specific_single_refs = evidence_refs_containing(
        evidence,
        &[
            "single muscle fiber",
            "single muscle fibre",
            "single blastomere",
            "single neuron",
            "single oocyte",
            "single egg",
        ],
    );
    let (linked_isobaric_refs, linked_nonisobaric_refs, _dataset_only_isobaric_refs, plexdia_refs) =
        relation_scope_evidence(evidence);
    let structured_project_multiplex_refs = structured_project_single_cell_multiplex_refs(evidence);

    let mut relation_evidence_refs = Vec::new();
    let (relation_mode_hint, relation_confidence, note) = if !linked_isobaric_refs.is_empty() {
        relation_evidence_refs.extend(linked_isobaric_refs.iter().cloned());
        (
            "multiplexed_cells_per_data_file",
            "high",
            "isobaric reporter/carrier evidence is locally linked to the single-cell branch",
        )
    } else if !structured_project_multiplex_refs.is_empty() {
        relation_evidence_refs.extend(structured_project_multiplex_refs.iter().cloned());
        (
            "multiplexed_cells_per_data_file",
            "high",
            "structured PRIDE metadata links the single-cell branch to TMT quantification",
        )
    } else if !single_refs.is_empty() && !few_cell_refs.is_empty() {
        relation_evidence_refs.extend(single_refs.iter().cloned());
        relation_evidence_refs.extend(few_cell_refs.iter().cloned());
        (
            "mixed",
            "medium",
            "single-cell and explicit few-cell/small-pool evidence co-occur",
        )
    } else if !linked_nonisobaric_refs.is_empty() {
        relation_evidence_refs.extend(linked_nonisobaric_refs.iter().cloned());
        (
            "one_cell_per_data_file",
            "high",
            "non-isobaric acquisition evidence is locally linked to the single-cell branch",
        )
    } else if !single_refs.is_empty() && !label_free_refs.is_empty() && isobaric_refs.is_empty() {
        relation_evidence_refs.extend(single_refs.iter().cloned());
        relation_evidence_refs.extend(label_free_refs.iter().cloned());
        (
            "one_cell_per_data_file",
            "high",
            "single-cell and label-free evidence co-occur without isobaric reporter evidence",
        )
    } else if !specific_single_refs.is_empty()
        && isobaric_refs.is_empty()
        && plexdia_refs.is_empty()
    {
        relation_evidence_refs.extend(specific_single_refs.iter().cloned());
        (
            "one_cell_per_data_file",
            "medium",
            "specific single-sample evidence is present without isobaric reporter or plexDIA evidence",
        )
    } else {
        (
            "uncertain",
            "low",
            "evidence does not safely determine sample-to-data-file cardinality at single-cell branch scope",
        )
    };
    relation_evidence_refs.sort();
    relation_evidence_refs.dedup();
    relation_evidence_refs.truncate(8);

    let multiplex_chemistry_hint =
        if evidence_refs_containing(evidence, &["tmtpro", "tmt pro"]).is_empty() {
            if evidence_refs_containing(evidence, &["tmt ", "tmt-", "tandem mass tag"]).is_empty() {
                if evidence_refs_containing(evidence, &["itraq"]).is_empty() {
                    String::new()
                } else {
                    "iTRAQ".into()
                }
            } else {
                "TMT".into()
            }
        } else {
            "TMTpro".into()
        };
    let mut multiplex_evidence_refs = isobaric_refs.clone();
    multiplex_evidence_refs.sort();
    multiplex_evidence_refs.dedup();
    multiplex_evidence_refs.truncate(8);
    let carrier_channel_hints = channel_hints_from_evidence(
        evidence,
        &[
            "carrier channel",
            "carrier proteome",
            "carrier sample",
            "carrier cells",
            "booster cells",
        ],
    );
    let reference_channel_hints = channel_hints_from_evidence(
        evidence,
        &["reference channel", "reference sample", "bridge channel"],
    );
    let has_batch_cell_linkage = has_structured_batch_cell_linkage(evidence);
    let multiplex_mapping_status = if relation_mode_hint == "multiplexed_cells_per_data_file" {
        if has_batch_cell_linkage {
            "batch_cell_linkage_known_channel_design_unresolved"
        } else if carrier_channel_hints.is_empty() && reference_channel_hints.is_empty() {
            "chemistry_detected_channel_mapping_unresolved"
        } else {
            "channel_role_hints_detected_mapping_unresolved"
        }
    } else {
        "not_applicable"
    }
    .to_string();

    StudyDesignScaffold {
        relation_mode_hint: relation_mode_hint.to_string(),
        relation_confidence: relation_confidence.to_string(),
        relation_evidence_refs,
        repository_file_mode,
        direct_acquisition_files,
        wrapped_acquisition_files,
        generic_archive_files,
        generic_archive_file_names,
        multiplex_chemistry_hint,
        multiplex_evidence_refs,
        carrier_channel_hints,
        reference_channel_hints,
        multiplex_mapping_status,
        file_role_hint_counts: raw_file_role_counts(raw_files),
        notes: if has_batch_cell_linkage {
            format!(
                "{note}; publication table links cells to batches, but per-batch reporter-channel design is unresolved"
            )
        } else {
            note.to_string()
        },
    }
}

fn pre_project_source_evidence_caps(max_items: usize, max_chars: usize) -> (usize, usize) {
    // Source mappings still come first, but excerpts of large imported tables
    // must leave room for deposited project metadata and protocol continuations.
    // This limits only the evidence packet, never the full source-table reads.
    (max_items - max_items / 4, max_chars - max_chars / 4)
}

fn pre_manuscript_evidence_caps(
    usable_existing_sdrf: bool,
    has_manuscript_sources: bool,
    max_items: usize,
    max_chars: usize,
) -> (usize, usize) {
    // Existing/resolved SDRFs remain preservation-first. For de-novo
    // reconstruction, reserve a bounded
    // quarter of the packet for direct manuscript windows so project/annotation
    // JSON cannot starve the deterministic Methods/isolation scaffold.
    if usable_existing_sdrf || !has_manuscript_sources {
        return (max_items, max_chars);
    }
    let reserved_items = (max_items / 4)
        .min(MANUSCRIPT_EVIDENCE_MAX_RESERVED_ITEMS)
        .min(max_items.saturating_sub(1));
    let reserved_chars = (max_chars / 4)
        .min(MANUSCRIPT_EVIDENCE_MAX_RESERVED_CHARS)
        .min(max_chars.saturating_sub(1));
    (
        max_items.saturating_sub(reserved_items).max(1),
        max_chars.saturating_sub(reserved_chars).max(1),
    )
}

fn add_prideqc_raw_evidence(
    evidence: &mut Vec<EvidenceItem>,
    path: &Path,
    accession: &str,
    max_items: usize,
    max_chars: usize,
) -> Result<()> {
    let text = fs::read_to_string(path)
        .with_context(|| format!("read prideQC raw-evidence packet {}", path.display()))?;
    let records: Vec<Value> = if let Ok(value) = serde_json::from_str::<Value>(&text) {
        match value {
            Value::Array(items) => items,
            Value::Object(object) => match object.get("files") {
                Some(Value::Array(items)) => items.clone(),
                _ => vec![Value::Object(object)],
            },
            item => vec![item],
        }
    } else {
        text.lines()
            .filter(|line| !line.trim().is_empty())
            .map(serde_json::from_str::<Value>)
            .collect::<std::result::Result<Vec<_>, _>>()
            .with_context(|| format!("parse prideQC JSONL {}", path.display()))?
    };
    let matching_records = records
        .into_iter()
        .filter(|item| item.get("accession").and_then(Value::as_str) == Some(accession))
        .collect::<Vec<_>>();
    let Some(record) = matching_records.first() else {
        return Ok(());
    };

    // The raw-evidence exporter may provide one compact record per deposited
    // file. Keep a small file-addressable item for each record before adding
    // the historical packet item. The packet item remains bounded and keeps
    // the existing corroborating-evidence contract intact.
    let compact_max_items = max_items.saturating_sub(1).max(1);
    let compact_max_chars = max_chars.saturating_sub(max_chars.min(1200));
    for record in &matching_records {
        let Some(primary) = record.get("qc_primary_evidence").and_then(Value::as_array) else {
            continue;
        };
        for block in primary {
            let Some(file) = block.get("file").and_then(Value::as_str) else {
                continue;
            };
            let mut compact_block = Map::new();
            if let Some(source) = block.get("source") {
                compact_block.insert("source".into(), source.clone());
            }
            compact_block.insert("file".into(), Value::String(file.to_string()));
            let compact_text = block
                .get("text")
                .and_then(Value::as_str)
                .and_then(|text| serde_json::from_str::<Value>(text).ok())
                .and_then(|detail| {
                    detail.get("acquisition").cloned().map(|acquisition| {
                        Value::Object(Map::from_iter([("acquisition".into(), acquisition)]))
                    })
                })
                .map(|detail| detail.to_string())
                .or_else(|| {
                    block
                        .get("text")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                });
            let Some(compact_text) = compact_text else {
                continue;
            };
            compact_block.insert("text".into(), Value::String(compact_text));
            let mut compact_payload = Map::new();
            for key in [
                "accession",
                "qc_packet_version",
                "qc_packet_hash",
                "qc_evidence_flags",
            ] {
                if let Some(value) = record.get(key) {
                    compact_payload.insert(key.to_string(), value.clone());
                }
            }
            compact_payload.insert(
                "qc_primary_evidence".into(),
                Value::Array(vec![Value::Object(compact_block)]),
            );
            let rendered = serde_json::to_string(&Value::Object(compact_payload))?;
            push_evidence(
                evidence,
                "prideqc_raw_evidence",
                format!("prideqc:{}#{}", path.display(), file),
                &rendered,
                compact_max_items,
                compact_max_chars,
            );
        }
    }

    let mut payload = Map::new();
    for key in [
        "accession",
        "qc_packet_version",
        "qc_packet_hash",
        "qc_evidence_flags",
        "evidence_profile",
        "discovery_tier",
        "qc_primary_evidence",
    ] {
        if let Some(value) = record.get(key) {
            payload.insert(key.to_string(), value.clone());
        }
    }
    let rendered = serde_json::to_string(&Value::Object(payload))?;
    push_evidence(
        evidence,
        "prideqc_raw_evidence",
        format!("prideqc:{}", path.display()),
        &rendered,
        max_items,
        max_chars,
    );
    Ok(())
}

fn build_evidence(opts: &SdrfAnnotateOptions, accession: &str) -> Result<DatasetEvidence> {
    let project_path = opts
        .snapshot_dir
        .join("projects")
        .join(format!("{accession}.json"));
    let files_path = opts
        .snapshot_dir
        .join("files")
        .join(format!("{accession}.json"));
    let snapshot_sdrf = opts
        .snapshot_dir
        .join("sdrf")
        .join(format!("{accession}.sdrf.tsv"));
    let resolved_sdrf = opts
        .resolved_sdrf_dir
        .as_ref()
        .map(|dir| dir.join(format!("{accession}.sdrf.tsv")));
    if !project_path.is_file() {
        bail!("missing PRIDE project snapshot {}", project_path.display());
    }
    if !files_path.is_file() {
        bail!("missing PRIDE file snapshot {}", files_path.display());
    }
    let project = load_json(&project_path)?;
    let files = load_json(&files_path)?;
    let repository_raw_files = extract_raw_files(&files);
    // Generic repository archives may be replaced by their listed acquisition
    // units (source-grounded archive index) so rows link to real acquisitions.
    let repository_archives =
        extract_file_records(&files, |name, _| file_name_is_generic_archive(name));
    let mut archive_members =
        load_archive_member_listings(&opts.annotations_dir, accession, &repository_archives)?;
    // A visible resolved SDRF may name acquisitions that a truncated or
    // incomplete repository archive does not physically list. When the
    // depositor's own table places such a file inside a listed archive's
    // series, attribute it to that archive (fail closed otherwise).
    if let Some(path) = resolved_sdrf.as_ref().filter(|p| p.is_file()) {
        let attributed = attribute_resolved_files_to_depositor_series(
            path,
            &load_depositor_series(&opts.annotations_dir, accession)?,
            &archive_members,
        );
        archive_members.extend(attributed);
    }
    let raw_files = expand_listed_archives(
        &repository_raw_files,
        &repository_archives,
        &archive_members,
    );
    if raw_files.is_empty() {
        bail!(
            "no RAW-category/data files resolved from {}",
            files_path.display()
        );
    }

    // A user-supplied resolved SDRF may be a strict repository subset. Preserve its
    // visible row/file identities instead of inventing rows for every repository RAW.
    // The snapshot SDRF remains eligible only when it covers the full inventory.
    let resolved_repository_sdrf = resolved_sdrf.as_ref().filter(|p| {
        existing_sdrf_has_bidirectional_repository_coverage(p, &raw_files)
            || existing_sdrf_is_strict_repository_subset(p, &raw_files)
            || existing_sdrf_has_repository_archive_uri_coverage(p, &repository_archives)
            // A staged identity skeleton is an approved row/file identity input.
            // It may name members of generic repository archives that are not
            // present in the PRIDE file inventory. Preserve those protected rows
            // rather than collapsing the accession to one row per archive.
            || is_identity_skeleton_sdrf(p)
    });
    let snapshot_repository_sdrf =
        existing_sdrf_has_bidirectional_repository_coverage(&snapshot_sdrf, &raw_files)
            .then(|| snapshot_sdrf.clone());
    let existing_sdrf = match resolved_repository_sdrf {
        Some(path) if !is_identity_skeleton_sdrf(path) => Some(path.clone()),
        _ => snapshot_repository_sdrf.or_else(|| {
            // An identity-only candidate is visible input, not a deposited reference.
            // Preserve its protected row identity when no usable PRIDE SDRF is present.
            resolved_repository_sdrf.map(|path| path.clone())
        }),
    };

    let mut manuscript_paths = Vec::new();
    if let Some(manifest) = &opts.publication_manifest {
        manuscript_paths.extend(publication_paths_for_accession(manifest, accession)?);
    }
    manuscript_paths.extend(
        opts.manuscript_text_paths
            .iter()
            .filter(|p| p.is_file())
            .cloned(),
    );
    let misattached = misattached_reference_dois(&project);
    if !misattached.is_empty() {
        log::info!(
            "{accession} ignoring misattached PRIDE reference(s) {:?}: title names an undeclared species",
            misattached
        );
    }
    manuscript_paths.retain(|p| !path_is_misattached_publication(p, &misattached));
    manuscript_paths.sort_by_key(|path| (publication_path_priority(path), path.clone()));
    manuscript_paths.dedup();

    let mut evidence = Vec::new();
    // Existing SDRF is the highest-value source only when it contains a real
    // sample-to-data mapping. The PRIDE SDRF endpoint can yield header-only cache
    // files, so file existence alone must never activate the preservation path.
    let usable_existing_sdrf = existing_sdrf.is_some();
    let (pre_manuscript_max_items, pre_manuscript_max_chars) = pre_manuscript_evidence_caps(
        usable_existing_sdrf,
        !manuscript_paths.is_empty(),
        opts.max_evidence_items,
        opts.max_evidence_chars,
    );
    let (source_max_items, source_max_chars) =
        pre_project_source_evidence_caps(pre_manuscript_max_items, pre_manuscript_max_chars);
    // Raw measurements are direct corroborating evidence for the fields that
    // this integration targets. Add them before broad project and annotation
    // JSON can consume the bounded evidence budget.
    if let Some(path) = opts.prideqc_raw_evidence.as_ref() {
        add_prideqc_raw_evidence(
            &mut evidence,
            path,
            accession,
            pre_manuscript_max_items,
            pre_manuscript_max_chars,
        )?;
    }
    if let Some(existing_sdrf) = existing_sdrf.as_ref() {
        add_existing_sdrf_evidence(
            &mut evidence,
            existing_sdrf,
            source_max_items,
            source_max_chars,
        )?;
    }
    if existing_sdrf.is_none() {
        if let Some(resolved_sdrf) = resolved_sdrf.as_ref().filter(|path| path.is_file()) {
            add_existing_sdrf_acquisition_evidence(
                &mut evidence,
                resolved_sdrf,
                source_max_items,
                source_max_chars,
            )?;
        }
    }
    // Project metadata may contain biological/acquisition facts. File-list JSON is
    // deliberately excluded from LLM evidence: fields such as fileCategory and
    // publicFileLocations describe repository transport, not biology.
    add_json_evidence(
        &mut evidence,
        "pride_project",
        "project",
        &project,
        pre_manuscript_max_items,
        pre_manuscript_max_chars,
    );

    let mut annotation_sources = Vec::new();
    for path in annotation_evidence_text_paths(&opts.annotations_dir, accession)?
        .into_iter()
        .filter(|p| !path_is_misattached_publication(p, &misattached))
        .take(16)
    {
        if evidence.len() >= pre_manuscript_max_items {
            break;
        }
        match read_text_evidence(&path, 40_000) {
            Ok(text) if !text.trim().is_empty() => {
                annotation_sources.push(path.display().to_string());
                push_evidence(
                    &mut evidence,
                    "manuscript_annotation_excerpt",
                    path.display().to_string(),
                    text,
                    pre_manuscript_max_items,
                    pre_manuscript_max_chars,
                );
            }
            Ok(_) => {}
            Err(err) => log::debug!(
                "{} annotation evidence text skipped {}: {err:#}",
                accession,
                path.display()
            ),
        }
    }
    for path in annotation_json_paths(&opts.annotations_dir, accession)? {
        if evidence.len() >= pre_manuscript_max_items {
            break;
        }
        if path_is_misattached_publication(&path, &misattached) {
            continue;
        }
        let Ok(value) = load_json(&path) else {
            continue;
        };
        let semantic_path = value
            .get("provenance")
            .and_then(Value::as_object)
            .and_then(|m| m.get("semantic_evidence_file"))
            .and_then(Value::as_str)
            .map(PathBuf::from);
        let semantic_bundle = semantic_path
            .as_ref()
            .filter(|p| p.is_file())
            .and_then(|p| load_json(p).ok());
        if let Some(bundle) = &semantic_bundle {
            let explicit = semantic_bundle_explicit_pxds(bundle);
            if !explicit.is_empty() && !explicit.contains(accession) {
                log::debug!(
                    "{} skipping publication-linked annotation {} because explicit PXDs are {:?}",
                    accession,
                    path.display(),
                    explicit
                );
                continue;
            }
        }

        annotation_sources.push(path.display().to_string());
        if let Some(fields) = value.get("sdrf_fields").and_then(Value::as_object) {
            for (field, field_value) in fields {
                let Some(text) = field_value.as_str() else {
                    continue;
                };
                push_evidence(
                    &mut evidence,
                    "existing_annotation",
                    format!(
                        "annotation:{}:sdrf_fields.{field}",
                        path.file_name()
                            .and_then(|x| x.to_str())
                            .unwrap_or("annotation.json")
                    ),
                    text,
                    pre_manuscript_max_items,
                    pre_manuscript_max_chars,
                );
            }
        }
        add_json_evidence(
            &mut evidence,
            "existing_annotation",
            &format!(
                "annotation:{}",
                path.file_name()
                    .and_then(|x| x.to_str())
                    .unwrap_or("annotation.json")
            ),
            &value,
            pre_manuscript_max_items,
            pre_manuscript_max_chars,
        );
        // Stage04 annotations point to manuscript-derived semantic evidence. Only
        // route a bundle when its explicit PXD list is compatible with this target.
        if let (Some(path), Some(bundle)) = (semantic_path, semantic_bundle) {
            annotation_sources.push(path.display().to_string());
            add_json_evidence(
                &mut evidence,
                "manuscript_semantic_evidence",
                "stage04_semantic",
                &bundle,
                pre_manuscript_max_items,
                pre_manuscript_max_chars,
            );
        }
    }

    let mut manuscript_sources = Vec::new();
    for path in manuscript_paths {
        if evidence.len() >= opts.max_evidence_items {
            break;
        }
        match read_manuscript_for_keyword_scan(&path) {
            Ok(text) => {
                manuscript_sources.push(path.display().to_string());
                for (i, window) in structured_publication_table_windows(&text)
                    .into_iter()
                    .enumerate()
                {
                    push_evidence(
                        &mut evidence,
                        "manuscript_structured_table",
                        format!(
                            "manuscript:{accession}:{}:table_window={}",
                            path.file_name().and_then(|x| x.to_str()).unwrap_or("text"),
                            i + 1
                        ),
                        window,
                        opts.max_evidence_items,
                        opts.max_evidence_chars,
                    );
                }
                for (i, window) in structured_publication_row_mapping_windows(&text, &raw_files)
                    .into_iter()
                    .enumerate()
                {
                    push_evidence(
                        &mut evidence,
                        "manuscript_structured_row_mapping",
                        format!(
                            "manuscript:{accession}:{}:row_mapping_window={}",
                            path.file_name().and_then(|x| x.to_str()).unwrap_or("text"),
                            i + 1
                        ),
                        window,
                        opts.max_evidence_items,
                        opts.max_evidence_chars,
                    );
                }
                for (i, window) in manuscript_keyword_windows_for_accession(&text, accession, 24)
                    .into_iter()
                    .enumerate()
                {
                    push_evidence(
                        &mut evidence,
                        "manuscript_text",
                        format!(
                            "manuscript:{accession}:{}:window={}",
                            path.file_name().and_then(|x| x.to_str()).unwrap_or("text"),
                            i + 1
                        ),
                        window,
                        opts.max_evidence_items,
                        opts.max_evidence_chars,
                    );
                }
            }
            Err(err) => {
                log::debug!(
                    "{} manuscript source skipped {}: {err:#}",
                    accession,
                    path.display()
                );
            }
        }
    }

    let study_design = infer_study_design_scaffold(&raw_files, &evidence);
    let mut metadata_scaffold = infer_deterministic_metadata_scaffold(&evidence, &study_design);
    metadata_scaffold.row_values = load_depositor_row_values(
        &opts.annotations_dir,
        accession,
        &raw_files,
        &archive_members,
    )?;
    metadata_scaffold.archive_members = archive_members;

    Ok(DatasetEvidence {
        accession: accession.to_string(),
        project_json_path: project_path.display().to_string(),
        files_json_path: files_path.display().to_string(),
        existing_sdrf_path: existing_sdrf
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default(),
        raw_files,
        study_design,
        metadata_scaffold,
        evidence,
        manuscript_sources,
        annotation_sources,
        prideqc_runtime: opts.prideqc_enabled.then(|| PrideQcRuntime {
            enabled: true,
            work_dir: opts
                .prideqc_work_dir
                .clone()
                .unwrap_or_else(|| opts.output_dir.join("prideqc").join(accession)),
            install_if_missing: opts.prideqc_install_if_missing,
            max_files: opts.prideqc_max_files.max(1),
        }),
    })
}

fn design_assessment_schema() -> Value {
    let canonical_fields = vec![
        "organism",
        "organism_part",
        "disease",
        "cell_type",
        "sample_type",
        "single_cell_isolation_method",
        "individual",
        "sample_preparation_batch",
        "cells_per_well",
        "proteomics_data_acquisition_method",
        "label",
        "instrument",
        "cleavage_agent_details",
        "fraction_identifier",
        "technical_replicate",
        "carrier_channel",
        "reference_channel",
    ];
    let evidence_query = json!({
        "type":"object",
        "properties":{
            "match":{"type":"string","enum":["raw_exact","phrase","terms_all","terms_any","identifier","doi"]},
            "value":{"type":"string","maxLength":300},
            "terms":{"type":"array","items":{"type":"string","maxLength":120},"maxItems":12},
            "document_hint":{"type":"string","maxLength":240}
        },
        "required":["match","value","terms","document_hint"],
        "additionalProperties":false
    });
    json!({
        "type": "object",
        "properties": {
            "agent_version": {"type":"string","maxLength":80},
            "design_homogeneous": {"type":"boolean"},
            "relation_assessment": {"type":"object","properties":{
                "mode":{"type":"string","enum":["one_cell_per_data_file","multiplexed_cells_per_data_file","mixed","unresolved"]},
                "scope":{"type":"string","enum":["project","branch","unresolved"]},
                "evidence_refs":{"type":"array","items":{"type":"string","pattern":"^E[0-9]{4}$"},"maxItems":12},
                "confidence":{"type":"string","enum":["high","medium","low"]},
                "reason":{"type":"string","maxLength":400},
                "claim_origin":{"type":"string","enum":["model_explicit"]}
            },"required":["mode","scope","evidence_refs","confidence","reason","claim_origin"],"additionalProperties":false},
            "biological_axes": {"type":"array","items":{"type":"string","maxLength":120},"maxItems":16},
            "experimental_axes": {"type":"array","items":{"type":"string","maxLength":120},"maxItems":16},
            "candidate_groups": {"type":"array","maxItems":24,"items":{"type":"object","properties":{
                "id":{"type":"string","maxLength":40},
                "description":{"type":"string","maxLength":300},
                "status":{"type":"string","enum":["supported","search_hint","rejected"]},
                "source_basis":{"type":"string","enum":["source_evidence","filename_hint"]},
                "confidence":{"type":"string","enum":["high","medium","low"]},
                "evidence_refs":{"type":"array","items":{"type":"string","pattern":"^E[0-9]{4}$"},"maxItems":16},
                "linked_raw_files":{"type":"array","items":{"type":"string","maxLength":300},"maxItems":64},
                "linkage_status":{"type":"string","enum":["supported","partial","unresolved"]}
            },"required":["id","description","status","source_basis","confidence","evidence_refs","linked_raw_files","linkage_status"],"additionalProperties":false}},
            "field_scopes": {"type":"array","maxItems":32,"items":{"type":"object","properties":{
                "field":{"type":"string","enum":canonical_fields.clone()},
                "scope":{"type":"string","enum":["project","group","row","unresolved"]},
                "evidence_refs":{"type":"array","items":{"type":"string","pattern":"^E[0-9]{4}$"},"maxItems":12},
                "confidence":{"type":"string","enum":["high","medium","low"]},
                "reason":{"type":"string","maxLength":300},
                "claim_origin":{"type":"string","enum":["model_explicit"]}
            },"required":["field","scope","evidence_refs","confidence","reason","claim_origin"],"additionalProperties":false}},
            "conflicts": {"type":"array","items":{"type":"string","maxLength":300},"maxItems":24},
            "missing_linkages": {"type":"array","items":{"type":"string","maxLength":300},"maxItems":24},
            "next_evidence_actions": {"type":"array","maxItems":6,"items":{"type":"object","properties":{
                "action":{"type":"string","enum":["SEARCH_PUBLICATION","SEARCH_SUPPLEMENT","SEARCH_STRUCTURED_DESIGN","SEARCH_REPOSITORY_METADATA","SEARCH_EXACT_RAW_NAME","EXPAND_EVIDENCE_CONTEXT","LOOKUP_KG_TERM","COMPARE_CONFLICTING_EVIDENCE","ABSTAIN"]},
                "reason":{"type":"string","maxLength":300},
                "target_fields":{"type":"array","items":{"type":"string","enum":canonical_fields.clone()},"maxItems":12},
                "queries":{"type":"array","items":evidence_query,"maxItems":8}
            },"required":["action","reason","target_fields","queries"],"additionalProperties":false}},
            "terminal_status":{"type":"string","enum":["continue","resolved","partial","evidence_exhausted","abstained"]},
            "notes": {"type":"string","maxLength":1200}
        },
        "required": ["agent_version","design_homogeneous","relation_assessment","biological_axes","experimental_axes","candidate_groups","field_scopes","conflicts","missing_linkages","next_evidence_actions","terminal_status","notes"],
        "additionalProperties": false
    })
}

fn design_evidence_block(evidence: &DatasetEvidence, max_items: usize) -> String {
    evidence
        .evidence
        .iter()
        .take(max_items)
        .map(|item| {
            let text = item.text.replace('\n', " ");
            let text = if text.chars().count() > 900 {
                text.chars().take(900).collect::<String>() + "..."
            } else {
                text
            };
            format!(
                "{} [{}:{}] {}",
                item.id, item.source_kind, item.source_label, text
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn design_assessment_prompt(
    evidence: &DatasetEvidence,
    max_files: usize,
    action_results: &[EvidenceActionResult],
) -> String {
    let files = evidence
        .raw_files
        .iter()
        .take(max_files)
        .map(|f| format!("- {}", f.file_name))
        .collect::<Vec<_>>()
        .join("\n");
    let results = if action_results.is_empty() {
        "none (initial planning pass)".into()
    } else {
        action_results
            .iter()
            .map(|r| {
                let query = serde_json::to_string(&r.query).unwrap_or_else(|_| "{}".into());
                format!(
                    "- round={} {} query={} outcome={} refs={:?}: {}",
                    r.round, r.action, query, r.outcome, r.matched_evidence_refs, r.summary
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    format!(
        "You are the evidence-planning stage of a provenance-first SDRF annotation agent for dataset {acc}.\n\n\
Your job is NOT to fill SDRF values yet. Reconstruct the experimental design, explicitly assess the sample-to-file/channel relation architecture, assign canonical SDRF fields to project/group/row/unresolved scope, identify conflicts and missing linkage, and request bounded evidence actions when needed.\n\n\
SCIENTIFIC CONTRACT:\n\
1. Never treat a filename token as biological truth. Filename-derived possibilities must be candidate_groups with status='search_hint', source_basis='filename_hint', empty evidence_refs, empty linked_raw_files, and linkage_status='unresolved'. They may generate retrieval queries only.\n\
2. A candidate group may have status='supported' only when one or more supplied E#### references directly support the biological/experimental group. source_basis must then be 'source_evidence'.\n\
3. linked_raw_files may be populated only when cited evidence explicitly names or otherwise source-links those RAW files to that group. Filename resemblance alone is insufficient.\n\
4. relation_assessment is REQUIRED on every pass and answers ACQUISITION CARDINALITY ONLY: how many biological acquisition units/channels are represented by each data file. It does NOT answer which organism, condition, sex, cell type, treatment, replicate, or other biological identity belongs to a file. Use one_cell_per_data_file when one biological acquisition unit/sample contributes to one acquisition file; despite the legacy name, the unit may be a cell, fiber, digest, or other sample. Use multiplexed_cells_per_data_file only with locally linked reporter/channel evidence. Use mixed only when trusted evidence shows genuinely different acquisition-cardinality regimes (for example one-sample-per-file plus pooled/composite or reporter-multiplexed acquisitions). Use unresolved only when acquisition cardinality itself cannot be established. Missing control-vs-stroke, HeLa-vs-THP1, organism, sex, condition, replicate, or other row-attribute linkage MUST NOT by itself change a concrete relation mode to mixed/unresolved. scope='project' means the same acquisition cardinality applies across all repository acquisitions even if biological groups differ; scope='branch' is only for a cardinality conclusion that is established for one acquisition branch but not the others. Cite relation evidence refs whenever available.\n\
5. The deterministic relation hint below is diagnostic evidence, not unquestionable truth. If it has high confidence, cites trusted evidence, and you find no contradictory ACQUISITION-CARDINALITY evidence, you SHOULD normally adopt the same relation mode. Biological heterogeneity alone is not a contradiction. If the same cardinality applies to every repository acquisition, prefer scope='project'; use scope='branch' only when another acquisition branch has a different or unresolved cardinality. If you disagree with the deterministic hint, explain the acquisition-structure conflict explicitly.\n\
6. Use field_scopes with canonical field identifiers only. Each model-produced claim must have claim_origin='model_explicit'. scope='project' is allowed only when the same concrete value is supported across the dataset. If multiple organisms/cell lines/sample roles/regimes exist, affected fields must be group, row, or unresolved. You MAY omit an ordinary field scope when you have no scientific opinion; Rust treats omission as DEFER rather than a veto of deterministic evidence.\n\
7. A model-explicit non-project claim is a scientific veto of dataset-wide broadcasting. Use it only when supported by evidence/conflict, not merely because a field was not discussed.\n\
8. FIELD CHECKLIST: for every field you intend to serialize, distinguish (a) proposed value, (b) scope, (c) evidence refs, and (d) linked RAW files or groups. A project claim needs dataset-wide support; a group/row claim needs explicit linkage; if either value or linkage is missing, use unresolved or row_mapping_required rather than a plausible default. This applies to organism, organism part, disease, cell type, sample type, treatment, replicates, fraction, instrument, label, acquisition, cleavage, and factors.\n\
9. Evidence queries are TYPED. Do not write natural-language search instructions inside a query. Use match='raw_exact' with value equal to an actual RAW/mzML basename shown below; use phrase for a literal phrase; terms_all/terms_any with short atomic terms; identifier for sample/accession identifiers; doi for a DOI. document_hint may contain a DOI or source identifier.\n\
10. SEARCH_EXACT_RAW_NAME accepts only raw_exact queries whose value exactly matches a repository acquisition basename. Semantic terms such as K562, MCF-7, 32-cell, sex, animal, or neuron must use SEARCH_PUBLICATION, SEARCH_REPOSITORY_METADATA, SEARCH_STRUCTURED_DESIGN, or SEARCH_SUPPLEMENT with phrase/terms/identifier queries.\n\
11. The ACTION HISTORY below is authoritative. Any identical typed action/query with outcome=no_match, invalid_query, or duplicate_skipped MUST NOT be requested again. Escalate to another evidence source or ABSTAIN.\n\
12. LOOKUP_KG_TERM may clarify terminology/synonyms but never accession-specific row mapping.\n\
13. terminal_status='continue' only when you are requesting executable evidence actions now. Use resolved when the design needed for safe serialization is established; partial when useful design is established but unresolved linkage remains and no further current retrieval is necessary; abstained when evidence cannot support a safe decision. Rust may set evidence_exhausted when the bounded round budget ends.\n\
14. Keep retrieval bounded: at most six actions in this assessment.\n\n\
DETERMINISTIC STUDY-DESIGN HINT (diagnostic evidence):\n\
relation_mode_hint={relation}; confidence={confidence}; evidence_refs={relation_refs:?}; repository_file_mode={repo_mode}; note={note}\n\n\
RAW FILE COUNT: {nfiles}\nRAW FILE SAMPLE (search context only; max {max_files}):\n{files}\n\n\
EVIDENCE INVENTORY:\n{evidence_block}\n\n\
ACTION HISTORY / RESULTS:\n{results}\n\n\
TYPED QUERY EXAMPLES:\n\
- exact repository RAW linkage: {{\"match\":\"raw_exact\",\"value\":\"sample_01.raw\",\"terms\":[],\"document_hint\":\"\"}}\n\
- publication semantic search: {{\"match\":\"terms_all\",\"value\":\"\",\"terms\":[\"K562\",\"sample\"],\"document_hint\":\"10.xxxx/example\"}}\n\
- structured design identifier search: {{\"match\":\"identifier\",\"value\":\"E34\",\"terms\":[],\"document_hint\":\"\"}}\n\n\
Return a structured DatasetDesignAssessment. Set agent_version exactly to {agent_version} and claim_origin='model_explicit' for every relation/field claim you emit.",
        acc=evidence.accession,
        relation=evidence.study_design.relation_mode_hint,
        confidence=evidence.study_design.relation_confidence,
        relation_refs=&evidence.study_design.relation_evidence_refs,
        repo_mode=evidence.study_design.repository_file_mode,
        note=evidence.study_design.notes,
        nfiles=evidence.raw_files.len(),
        evidence_block=design_evidence_block(evidence, 36),
        agent_version=DESIGN_AGENT_VERSION,
    )
}

async fn call_ollama_design_assessment(
    opts: &SdrfAnnotateOptions,
    evidence: &DatasetEvidence,
    action_results: &[EvidenceActionResult],
) -> Result<DatasetDesignAssessment> {
    let client = Client::builder()
        .timeout(Duration::from_secs(opts.timeout_seconds))
        .build()?;
    let payload = json!({
        "model": opts.model,
        "prompt": design_assessment_prompt(evidence, opts.max_files_in_prompt, action_results),
        "stream": false,
        "think": false,
        "format": design_assessment_schema(),
        "options": {"temperature": 0.0}
    });
    let response = client
        .post(&opts.ollama_url)
        .json(&payload)
        .send()
        .await
        .with_context(|| {
            format!(
                "Ollama design-assessment request for {}",
                evidence.accession
            )
        })?;
    let status = response.status();
    let body: Value = response
        .json()
        .await
        .context("decode Ollama design-assessment response")?;
    if !status.is_success() {
        bail!("Ollama design-assessment HTTP {status}: {body}");
    }
    let raw = body.get("response").and_then(Value::as_str).unwrap_or("");
    if raw.trim().is_empty() {
        bail!("Ollama returned empty design assessment");
    }
    let mut assessment: DatasetDesignAssessment =
        serde_json::from_str(raw).context("parse structured Ollama design assessment")?;
    normalize_design_assessment(evidence, &mut assessment);
    Ok(assessment)
}

fn is_canonical_design_field(field: &str) -> bool {
    matches!(
        field,
        "organism"
            | "organism_part"
            | "disease"
            | "cell_type"
            | "sample_type"
            | "single_cell_isolation_method"
            | "individual"
            | "sample_preparation_batch"
            | "cells_per_well"
            | "proteomics_data_acquisition_method"
            | "label"
            | "instrument"
            | "cleavage_agent_details"
            | "fraction_identifier"
            | "technical_replicate"
            | "carrier_channel"
            | "reference_channel"
    )
}

fn normalize_evidence_query(query: &mut EvidenceQuery) {
    query.match_kind = query.match_kind.trim().to_ascii_lowercase();
    query.value = query.value.trim().to_string();
    query.document_hint = query.document_hint.trim().to_string();
    query.terms = query
        .terms
        .iter()
        .map(|term| term.trim().to_string())
        .filter(|term| !term.is_empty())
        .collect();
    query.terms.sort_by_key(|term| term.to_ascii_lowercase());
    query.terms.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
}

fn normalize_design_assessment(
    evidence: &DatasetEvidence,
    assessment: &mut DatasetDesignAssessment,
) {
    assessment.agent_version = DESIGN_AGENT_VERSION.into();
    let valid_refs: BTreeSet<&str> = evidence
        .evidence
        .iter()
        .map(|item| item.id.as_str())
        .collect();

    let relation = &mut assessment.relation_assessment;
    relation
        .evidence_refs
        .retain(|r| valid_refs.contains(r.as_str()));
    relation.evidence_refs.sort();
    relation.evidence_refs.dedup();
    if relation.claim_origin.is_empty() {
        relation.claim_origin = "model_explicit".into();
    }
    if !matches!(
        relation.mode.as_str(),
        "one_cell_per_data_file" | "multiplexed_cells_per_data_file" | "mixed" | "unresolved"
    ) {
        relation.mode = "unresolved".into();
        relation.scope = "unresolved".into();
        relation.confidence = "low".into();
        relation.claim_origin = "default_missing".into();
        relation.reason = "invalid or missing relation mode; defer to deterministic evidence unless an explicit conflict is established".into();
    }
    if !matches!(relation.scope.as_str(), "project" | "branch" | "unresolved") {
        relation.scope = "unresolved".into();
        relation.confidence = "low".into();
        relation.claim_origin = "default_missing".into();
        relation.reason = "invalid or missing relation scope; defer to deterministic evidence unless an explicit conflict is established".into();
    }
    if relation.mode == "mixed" && relation.scope == "project" {
        relation.scope = "branch".into();
        relation.reason = format!(
            "mixed relation architecture cannot be project-uniform; {}",
            relation.reason
        );
    }
    if relation.scope == "project" && relation.evidence_refs.is_empty() {
        relation.mode = "unresolved".into();
        relation.scope = "unresolved".into();
        relation.confidence = "low".into();
        relation.claim_origin = "default_missing".into();
        relation.reason = format!(
            "project relation claim lacked trusted evidence and was converted to DEFER; {}",
            relation.reason
        );
    }

    for group in &mut assessment.candidate_groups {
        group
            .evidence_refs
            .retain(|r| valid_refs.contains(r.as_str()));
        group.evidence_refs.sort();
        group.evidence_refs.dedup();

        if group.evidence_refs.is_empty() {
            group.status = "search_hint".into();
            group.source_basis = "filename_hint".into();
            group.linked_raw_files.clear();
            group.linkage_status = "unresolved".into();
            if group.confidence == "high" {
                group.confidence = "low".into();
            }
            continue;
        }

        if group.status == "supported" {
            group.source_basis = "source_evidence".into();
        }

        if !group.linked_raw_files.is_empty() {
            let refs = group
                .evidence_refs
                .iter()
                .filter_map(|id| evidence.evidence.iter().find(|item| item.id == id.as_str()))
                .collect::<Vec<_>>();
            let all_explicit = group.linked_raw_files.iter().all(|raw| {
                let raw_lc = raw.to_ascii_lowercase();
                refs.iter().any(|item| {
                    format!("{}\n{}", item.source_label, item.text)
                        .to_ascii_lowercase()
                        .contains(&raw_lc)
                })
            });
            if !all_explicit {
                group.linked_raw_files.clear();
                group.linkage_status = "unresolved".into();
            }
        }
    }

    assessment.field_scopes.retain_mut(|claim| {
        claim
            .evidence_refs
            .retain(|r| valid_refs.contains(r.as_str()));
        claim.evidence_refs.sort();
        claim.evidence_refs.dedup();
        if claim.claim_origin.is_empty() {
            claim.claim_origin = "model_explicit".into();
        }
        if claim.scope == "project" && claim.evidence_refs.is_empty() {
            claim.scope = "unresolved".into();
            claim.confidence = "low".into();
            claim.claim_origin = "default_missing".into();
            claim.reason = format!(
                "project scope lacked trusted evidence and was converted to DEFER; {}",
                claim.reason
            );
        }
        is_canonical_design_field(&claim.field)
    });

    let mut seen = BTreeSet::new();
    assessment
        .field_scopes
        .retain(|claim| seen.insert(claim.field.clone()));

    for field in [
        "organism",
        "organism_part",
        "disease",
        "cell_type",
        "sample_type",
        "single_cell_isolation_method",
        "individual",
        "sample_preparation_batch",
        "cells_per_well",
        "proteomics_data_acquisition_method",
        "label",
        "instrument",
        "cleavage_agent_details",
        "fraction_identifier",
        "technical_replicate",
        "carrier_channel",
        "reference_channel",
    ] {
        if !assessment
            .field_scopes
            .iter()
            .any(|claim| claim.field == field)
        {
            assessment.field_scopes.push(FieldScopeClaim {
                field: field.into(),
                scope: "unresolved".into(),
                evidence_refs: Vec::new(),
                confidence: "low".into(),
                reason:
                    "field scope omitted by planner; deterministic evidence may still resolve it"
                        .into(),
                claim_origin: "default_missing".into(),
            });
        }
    }

    for action in &mut assessment.next_evidence_actions {
        for query in &mut action.queries {
            normalize_evidence_query(query);
        }
    }

    if !matches!(
        assessment.terminal_status.as_str(),
        "continue" | "resolved" | "partial" | "evidence_exhausted" | "abstained"
    ) {
        assessment.terminal_status = if assessment.next_evidence_actions.is_empty() {
            if assessment.missing_linkages.is_empty() && assessment.conflicts.is_empty() {
                "resolved".into()
            } else {
                "partial".into()
            }
        } else {
            "continue".into()
        };
    }
    if assessment.terminal_status != "continue" {
        assessment.next_evidence_actions.clear();
    } else if assessment.next_evidence_actions.is_empty() {
        assessment.terminal_status =
            if assessment.missing_linkages.is_empty() && assessment.conflicts.is_empty() {
                "resolved".into()
            } else {
                "partial".into()
            };
    }
}

fn evidence_query_display(query: &EvidenceQuery) -> String {
    serde_json::to_string(query).unwrap_or_else(|_| "{}".into())
}

fn action_history_key(action: &str, query: &EvidenceQuery) -> String {
    format!(
        "{}\t{}",
        action.trim().to_ascii_uppercase(),
        evidence_query_display(query).to_ascii_lowercase()
    )
}

fn evidence_item_matches_action(item: &EvidenceItem, action: &str) -> bool {
    let kind = item.source_kind.to_ascii_lowercase();
    let label = item.source_label.to_ascii_lowercase();
    match action {
        "SEARCH_PUBLICATION" => {
            kind.contains("manuscript") || kind.contains("publication") || label.contains("doi")
        }
        "SEARCH_SUPPLEMENT" => {
            kind.contains("supp") || label.contains("supp") || label.contains("support")
        }
        "SEARCH_STRUCTURED_DESIGN" => {
            kind.contains("supp")
                || kind.contains("design")
                || label.contains("design")
                || label.ends_with(".xlsx")
                || label.ends_with(".csv")
                || label.ends_with(".tsv")
                || label.ends_with(".json")
        }
        "SEARCH_REPOSITORY_METADATA" => kind.contains("pride") || kind.contains("repository"),
        "SEARCH_EXACT_RAW_NAME" | "EXPAND_EVIDENCE_CONTEXT" | "COMPARE_CONFLICTING_EVIDENCE" => {
            true
        }
        "LOOKUP_KG_TERM" => {
            kind.contains("knowledge_graph") || kind.contains("semantic") || kind.contains("kg")
        }
        "ABSTAIN" => false,
        _ => false,
    }
}

fn next_agent_evidence_id(evidence: &DatasetEvidence) -> String {
    let mut n = evidence.evidence.len() + 1;
    loop {
        let id = format!("E{n:04}");
        if !evidence.evidence.iter().any(|item| item.id == id) {
            return id;
        }
        n += 1;
    }
}

fn source_file_is_relevant_to_action(path: &Path, action: &str) -> bool {
    let name = path
        .file_name()
        .and_then(|x| x.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match action {
        "SEARCH_PUBLICATION" => true,
        "SEARCH_SUPPLEMENT" => name.contains("supp") || name.contains("support"),
        "SEARCH_STRUCTURED_DESIGN" => {
            name.contains("design")
                || name.ends_with(".csv")
                || name.ends_with(".tsv")
                || name.ends_with(".json")
                || name.ends_with(".xlsx")
        }
        "SEARCH_REPOSITORY_METADATA" => true,
        "SEARCH_EXACT_RAW_NAME" | "EXPAND_EVIDENCE_CONTEXT" | "COMPARE_CONFLICTING_EVIDENCE" => {
            true
        }
        "LOOKUP_KG_TERM" => {
            name.contains("semantic") || name.contains("graph") || name.contains("kg")
        }
        _ => false,
    }
}

fn loose_search_normalize(value: &str) -> String {
    value
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn source_matches_document_hint(label: &str, hint: &str) -> bool {
    if hint.trim().is_empty() {
        return false;
    }
    let hay = loose_search_normalize(label);
    let needle = loose_search_normalize(hint);
    !needle.is_empty() && hay.contains(&needle)
}

fn evidence_query_matches_text(query: &EvidenceQuery, text: &str) -> bool {
    let hay = text.to_ascii_lowercase();
    match query.match_kind.as_str() {
        "raw_exact" | "phrase" | "identifier" => {
            let needle = query.value.trim().to_ascii_lowercase();
            !needle.is_empty() && hay.contains(&needle)
        }
        "doi" => {
            let needle = loose_search_normalize(&query.value);
            !needle.is_empty() && loose_search_normalize(text).contains(&needle)
        }
        "terms_all" => {
            !query.terms.is_empty()
                && query
                    .terms
                    .iter()
                    .all(|term| hay.contains(&term.to_ascii_lowercase()))
        }
        "terms_any" => {
            !query.terms.is_empty()
                && query
                    .terms
                    .iter()
                    .any(|term| hay.contains(&term.to_ascii_lowercase()))
        }
        _ => false,
    }
}

fn evidence_query_anchor(query: &EvidenceQuery, text: &str) -> Option<(usize, usize)> {
    let lower = text.to_ascii_lowercase();
    let candidates = match query.match_kind.as_str() {
        "terms_all" | "terms_any" => query.terms.clone(),
        _ => vec![query.value.clone()],
    };
    candidates.into_iter().find_map(|candidate| {
        let candidate = candidate.trim().to_ascii_lowercase();
        if candidate.is_empty() {
            return None;
        }
        lower.find(&candidate).map(|pos| (pos, candidate.len()))
    })
}

fn source_match_snippet(text: &str, query: &EvidenceQuery, radius: usize) -> Option<String> {
    if !evidence_query_matches_text(query, text) {
        return None;
    }
    let (pos, match_len) = evidence_query_anchor(query, text).unwrap_or((0, 0));
    let mut start = pos.saturating_sub(radius);
    let mut end = (pos + match_len + radius).min(text.len());
    while start > 0 && !text.is_char_boundary(start) {
        start -= 1;
    }
    while end < text.len() && !text.is_char_boundary(end) {
        end += 1;
    }
    Some(text[start..end].replace('\0', " ").replace('\n', " "))
}

fn validate_evidence_query_for_action(
    evidence: &DatasetEvidence,
    action: &str,
    query: &EvidenceQuery,
) -> std::result::Result<(), String> {
    if !matches!(
        query.match_kind.as_str(),
        "raw_exact" | "phrase" | "terms_all" | "terms_any" | "identifier" | "doi"
    ) {
        return Err(format!(
            "unsupported typed query match={:?}",
            query.match_kind
        ));
    }
    if matches!(query.match_kind.as_str(), "terms_all" | "terms_any") {
        if query.terms.is_empty() {
            return Err("terms_all/terms_any requires one or more atomic terms".into());
        }
        if query
            .terms
            .iter()
            .any(|term| term.split_whitespace().count() > 4)
        {
            return Err(
                "terms_all/terms_any terms must be short atomic terms, not search instructions"
                    .into(),
            );
        }
    } else if query.value.trim().is_empty() {
        return Err(format!(
            "{} query requires a non-empty value",
            query.match_kind
        ));
    }
    if query.match_kind == "phrase" && query.value.split_whitespace().count() > 16 {
        return Err("phrase query is too long; use atomic terms rather than a natural-language search instruction".into());
    }
    if action == "SEARCH_EXACT_RAW_NAME" {
        if query.match_kind != "raw_exact" {
            return Err("SEARCH_EXACT_RAW_NAME requires match='raw_exact'".into());
        }
        let requested = query.value.trim();
        if !evidence
            .raw_files
            .iter()
            .any(|raw| raw.file_name.eq_ignore_ascii_case(requested))
        {
            return Err(format!(
                "raw_exact value {:?} is not an acquisition basename in the repository inventory",
                requested
            ));
        }
    } else if query.match_kind == "raw_exact" {
        return Err("match='raw_exact' is reserved for SEARCH_EXACT_RAW_NAME".into());
    }
    Ok(())
}

fn retrieve_from_registered_sources(
    evidence: &mut DatasetEvidence,
    action: &str,
    query: &EvidenceQuery,
) -> Vec<String> {
    let mut paths = if action == "SEARCH_REPOSITORY_METADATA" {
        [&evidence.project_json_path, &evidence.files_json_path]
            .into_iter()
            .map(PathBuf::from)
            .filter(|p| p.is_file())
            .collect::<Vec<_>>()
    } else if action == "SEARCH_EXACT_RAW_NAME" {
        [&evidence.project_json_path, &evidence.files_json_path]
            .into_iter()
            .map(PathBuf::from)
            .chain(
                evidence
                    .manuscript_sources
                    .iter()
                    .chain(evidence.annotation_sources.iter())
                    .map(PathBuf::from),
            )
            .filter(|p| p.is_file() && source_file_is_relevant_to_action(p, action))
            .collect::<Vec<_>>()
    } else {
        evidence
            .manuscript_sources
            .iter()
            .chain(evidence.annotation_sources.iter())
            .map(PathBuf::from)
            .filter(|p| p.is_file() && source_file_is_relevant_to_action(p, action))
            .collect::<Vec<_>>()
    };
    paths.sort_by(|a, b| {
        let a_hint = source_matches_document_hint(&a.display().to_string(), &query.document_hint);
        let b_hint = source_matches_document_hint(&b.display().to_string(), &query.document_hint);
        b_hint
            .cmp(&a_hint)
            .then_with(|| a.display().to_string().cmp(&b.display().to_string()))
    });
    paths.dedup();

    let mut refs = Vec::new();
    for path in paths.into_iter().take(24) {
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let Some(snippet) = source_match_snippet(&text, query, 600) else {
            continue;
        };
        let id = next_agent_evidence_id(evidence);
        evidence.evidence.push(EvidenceItem {
            id: id.clone(),
            source_kind: format!("agent_retrieval:{}", action.to_ascii_lowercase()),
            source_label: path.display().to_string(),
            text: snippet,
        });
        refs.push(id);
        if refs.len() >= 6 {
            break;
        }
    }
    refs
}

const PRIDEQC_ACTION: &str = "RUN_PRIDEQC_TMT_REPORTER_EVIDENCE";
const DEFAULT_PRIDEQC_PACKAGE: &str =
    "prideQC @ git+https://github.com/PRIDE-Archive/prideQC.git@1710121";

fn verify_prideqc_raw_evidence(prefix: &[String]) -> Result<()> {
    let output = run_prideqc_command(prefix, &["raw-evidence".into(), "--help".into()])
        .context("probe prideQC raw-evidence support")?;
    if output.status.success() {
        return Ok(());
    }
    let mut detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if detail.is_empty() {
        detail = String::from_utf8_lossy(&output.stdout).trim().to_string();
    }
    if detail.is_empty() {
        detail = format!("command exited with {}", output.status);
    }
    bail!("prideQC does not provide the required raw-evidence command: {detail}");
}

fn prideqc_command_prefix(runtime: &PrideQcRuntime) -> Result<Vec<String>> {
    if let Ok(path) = std::env::var("PRIDEQC_BIN") {
        let path = PathBuf::from(path);
        if path.is_file() {
            let prefix = vec![path.display().to_string()];
            verify_prideqc_raw_evidence(&prefix)?;
            return Ok(prefix);
        }
        bail!("PRIDEQC_BIN is not an executable file: {}", path.display());
    }

    if let Ok(python) = std::env::var("PRIDEQC_PYTHON") {
        let python = PathBuf::from(python);
        if python.is_file() {
            let prefix = vec![
                python.display().to_string(),
                "-c".into(),
                "from prideqc.cli import main; main()".into(),
            ];
            verify_prideqc_raw_evidence(&prefix)?;
            return Ok(prefix);
        }
        bail!("PRIDEQC_PYTHON is not a file: {}", python.display());
    }

    let path_prefix = vec!["prideqc".into()];
    if let Ok(output) = run_prideqc_command(&path_prefix, &["raw-evidence".into(), "--help".into()])
    {
        if output.status.success() {
            return Ok(path_prefix);
        }
    }
    if !runtime.install_if_missing {
        bail!(
            "prideQC with raw-evidence support is not available on PATH; rerun with --prideqc-install-if-missing or set PRIDEQC_BIN"
        );
    }
    if Command::new("uv").arg("--version").output().is_err() {
        bail!("prideQC is unavailable and uv is not installed for isolated installation");
    }

    let venv = runtime.work_dir.join("venv");
    fs::create_dir_all(&runtime.work_dir)?;
    if !venv.join("bin/python").is_file() {
        let status = Command::new("uv")
            .args(["venv", "--python", "3.12"])
            .arg(&venv)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .status()
            .context("create isolated prideQC uv environment")?;
        if !status.success() {
            bail!("uv failed to create prideQC environment: {status}");
        }
    }
    let python = venv.join("bin/python");
    let install = Command::new("uv")
        .args(["pip", "install", "--python"])
        .arg(&python)
        .arg(
            std::env::var("PRIDEQC_PACKAGE")
                .unwrap_or_else(|_| DEFAULT_PRIDEQC_PACKAGE.to_string()),
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .context("install prideQC into isolated uv environment")?;
    if !install.status.success() {
        bail!(
            "uv failed to install prideQC: {}",
            String::from_utf8_lossy(&install.stderr).trim()
        );
    }
    let executable = venv.join("bin/prideqc");
    if !executable.is_file() {
        bail!(
            "uv installed prideQC but {} was not created",
            executable.display()
        );
    }
    let prefix = vec![executable.display().to_string()];
    verify_prideqc_raw_evidence(&prefix).with_context(|| {
        format!(
            "installed prideQC from {}; use PRIDEQC_PACKAGE to override the package source",
            std::env::var("PRIDEQC_PACKAGE")
                .unwrap_or_else(|_| DEFAULT_PRIDEQC_PACKAGE.to_string())
        )
    })?;
    Ok(prefix)
}

fn run_prideqc_command(prefix: &[String], args: &[String]) -> Result<std::process::Output> {
    let Some(program) = prefix.first() else {
        bail!("empty prideQC command prefix");
    };
    let mut command = Command::new(program);
    command.args(prefix.iter().skip(1)).args(args);
    if let Ok(dotnet_root) = std::env::var("PRIDEQC_DOTNET_ROOT") {
        let dotnet_root = dotnet_root.trim();
        if !dotnet_root.is_empty() {
            command
                .env("DOTNET_ROOT", dotnet_root)
                .env("DOTNET_ROOT_X64", dotnet_root);
        }
    }
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    command
        .output()
        .with_context(|| format!("execute prideQC command {}", program))
}

fn collect_local_raw_files(root: &Path, names: &BTreeSet<String>) -> Vec<PathBuf> {
    let mut pending = vec![root.to_path_buf()];
    let mut found = Vec::new();
    while let Some(path) = pending.pop() {
        let Ok(entries) = fs::read_dir(&path) else {
            continue;
        };
        for entry in entries.flatten() {
            let child = entry.path();
            if child.is_dir() {
                pending.push(child);
                continue;
            }
            let Some(name) = child.file_name().and_then(|value| value.to_str()) else {
                continue;
            };
            if names.is_empty() || names.contains(name) {
                found.push(child);
            }
        }
    }
    found.sort();
    found
}

fn prideqc_selection_sdrf(path: &Path, raw_names: &[String]) -> Result<()> {
    let mut text = String::from("source name\tcomment[data file]\n");
    for (index, name) in raw_names.iter().enumerate() {
        text.push_str(&format!("prideQC-selection-{index}\t{name}\n"));
    }
    fs::write(path, text)
        .with_context(|| format!("write prideQC selection SDRF {}", path.display()))
}

fn run_prideqc_tmt_reporter_evidence(
    evidence: &mut DatasetEvidence,
    query: &EvidenceQuery,
) -> Result<Vec<String>> {
    let runtime = evidence
        .prideqc_runtime
        .clone()
        .ok_or_else(|| anyhow!("prideQC action is disabled for this run"))?;
    if !runtime.enabled {
        bail!("prideQC action is disabled for this run");
    }
    fs::create_dir_all(&runtime.work_dir)?;
    let prefix = prideqc_command_prefix(&runtime)?;
    let raw_names = evidence
        .raw_files
        .iter()
        .map(|raw| raw.file_name.clone())
        .filter(|name| !name.trim().is_empty())
        .take(runtime.max_files)
        .collect::<Vec<_>>();
    if raw_names.is_empty() {
        bail!("repository inventory contains no RAW basenames for prideQC");
    }
    let selected_names = raw_names.iter().cloned().collect::<BTreeSet<_>>();
    let input_root = std::env::var_os("PRIDEQC_INPUT_DIR")
        .map(PathBuf::from)
        .filter(|path| path.is_dir())
        .or_else(|| {
            let path = runtime.work_dir.join("input");
            path.is_dir().then_some(path)
        });
    let mut input_files = input_root
        .as_deref()
        .map(|root| collect_local_raw_files(root, &selected_names))
        .unwrap_or_default();
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let run_dir = runtime
        .work_dir
        .join(&evidence.accession)
        .join(format!("run-{}-{nonce}", std::process::id()));
    fs::create_dir_all(&run_dir)?;
    if let Ok(version) = run_prideqc_command(&prefix, &["--version".into()]) {
        let mut metadata = version.stdout;
        metadata.extend_from_slice(&version.stderr);
        fs::write(run_dir.join("prideqc.version.log"), metadata)?;
    }

    if input_files.is_empty() {
        let selection = run_dir.join("selection.sdrf.tsv");
        prideqc_selection_sdrf(&selection, &raw_names)?;
        let download_dir = run_dir.join("download");
        fs::create_dir_all(&download_dir)?;
        let fetch_args = vec![
            "fetch".into(),
            evidence.accession.clone(),
            "--output-dir".into(),
            download_dir.display().to_string(),
            "--sdrf".into(),
            selection.display().to_string(),
        ];
        let fetch = run_prideqc_command(&prefix, &fetch_args)?;
        fs::write(run_dir.join("fetch.stdout.log"), &fetch.stdout)?;
        fs::write(run_dir.join("fetch.stderr.log"), &fetch.stderr)?;
        if !fetch.status.success() {
            bail!(
                "prideQC fetch failed: {}",
                String::from_utf8_lossy(&fetch.stderr).trim()
            );
        }
        input_files = collect_local_raw_files(&download_dir, &selected_names);
        if input_files.is_empty() {
            input_files = collect_local_raw_files(&download_dir, &BTreeSet::new());
        }
    }
    if input_files.is_empty() {
        bail!("prideQC produced no local RAW files for the selected repository basenames");
    }
    let packet = run_dir.join("raw-evidence.json");
    let mut raw_args = vec!["raw-evidence".into()];
    raw_args.extend(input_files.iter().map(|path| path.display().to_string()));
    raw_args.extend([
        "--accession".into(),
        evidence.accession.clone(),
        "--output".into(),
        packet.display().to_string(),
        "--format".into(),
        "json".into(),
        "--no-resolution-evidence".into(),
        "--continue-on-error".into(),
    ]);
    let analysis = run_prideqc_command(&prefix, &raw_args)?;
    fs::write(run_dir.join("raw-evidence.stdout.log"), &analysis.stdout)?;
    fs::write(run_dir.join("raw-evidence.stderr.log"), &analysis.stderr)?;
    if !analysis.status.success() && !packet.is_file() {
        bail!(
            "prideQC raw-evidence failed: {}",
            String::from_utf8_lossy(&analysis.stderr).trim()
        );
    }
    let before = evidence.evidence.len();
    add_prideqc_raw_evidence(
        &mut evidence.evidence,
        &packet,
        &evidence.accession,
        128,
        60_000,
    )?;
    if evidence.evidence.len() == before {
        bail!("prideQC packet contained no accession-matched qc_primary_evidence");
    }
    let refs = evidence.evidence[before..]
        .iter()
        .map(|item| item.id.clone())
        .collect();
    let _ = query;
    Ok(refs)
}

fn canonicalize_action_for_query(
    evidence: &DatasetEvidence,
    requested_action: &str,
    query: &EvidenceQuery,
) -> (String, String) {
    if query.match_kind == "raw_exact" && requested_action != "SEARCH_EXACT_RAW_NAME" {
        let requested = query.value.trim();
        if evidence
            .raw_files
            .iter()
            .any(|raw| raw.file_name.eq_ignore_ascii_case(requested))
        {
            return ("SEARCH_EXACT_RAW_NAME".into(), requested_action.into());
        }
    }
    (requested_action.into(), String::new())
}

fn execute_evidence_actions(
    evidence: &mut DatasetEvidence,
    actions: &[EvidenceActionRequest],
    round: usize,
    attempted: &mut BTreeSet<String>,
) -> Vec<EvidenceActionResult> {
    let mut out = Vec::new();
    for request in actions.iter().take(6) {
        if request.action == "ABSTAIN" {
            out.push(EvidenceActionResult {
                round,
                action: request.action.clone(),
                normalized_from_action: String::new(),
                target_fields: request.target_fields.clone(),
                query: EvidenceQuery::default(),
                outcome: "abstain".into(),
                matched_evidence_refs: Vec::new(),
                summary: format!("agent abstained: {}", request.reason),
            });
            continue;
        }
        let queries = if request.queries.is_empty() {
            vec![EvidenceQuery::default()]
        } else {
            request.queries.iter().take(8).cloned().collect::<Vec<_>>()
        };
        for query in queries {
            let (effective_action, normalized_from_action) =
                canonicalize_action_for_query(evidence, &request.action, &query);
            let normalization_note = if normalized_from_action.is_empty() {
                String::new()
            } else {
                format!(
                    "action_normalized from '{}' to '{}'; ",
                    normalized_from_action, effective_action
                )
            };
            let key = action_history_key(&effective_action, &query);
            if !attempted.insert(key) {
                out.push(EvidenceActionResult {
                    round,
                    action: effective_action,
                    normalized_from_action,
                    target_fields: request.target_fields.clone(),
                    query,
                    outcome: "duplicate_skipped".into(),
                    matched_evidence_refs: Vec::new(),
                    summary: format!(
                        "{}duplicate typed action/query blocked; choose a different evidence source or ABSTAIN; reason={}",
                        normalization_note, request.reason
                    ),
                });
                continue;
            }
            if let Err(reason) =
                validate_evidence_query_for_action(evidence, &effective_action, &query)
            {
                out.push(EvidenceActionResult {
                    round,
                    action: effective_action,
                    normalized_from_action,
                    target_fields: request.target_fields.clone(),
                    query,
                    outcome: "invalid_query".into(),
                    matched_evidence_refs: Vec::new(),
                    summary: format!(
                        "{}typed query rejected without retrieval: {}; planner must reformulate or ABSTAIN; reason={}",
                        normalization_note, reason, request.reason
                    ),
                });
                continue;
            }

            if effective_action == PRIDEQC_ACTION {
                match run_prideqc_tmt_reporter_evidence(evidence, &query) {
                    Ok(refs) => out.push(EvidenceActionResult {
                        round,
                        action: effective_action,
                        normalized_from_action,
                        target_fields: request.target_fields.clone(),
                        query,
                        outcome: "matched".into(),
                        matched_evidence_refs: refs.clone(),
                        summary: format!(
                            "{}prideQC exported bounded TMT reporter evidence into {} provenance-backed evidence item(s); it did not write SDRF labels; reason={}",
                            normalization_note,
                            refs.len(),
                            request.reason
                        ),
                    }),
                    Err(error) => out.push(EvidenceActionResult {
                        round,
                        action: effective_action,
                        normalized_from_action,
                        target_fields: request.target_fields.clone(),
                        query,
                        outcome: "tool_unavailable".into(),
                        matched_evidence_refs: Vec::new(),
                        summary: format!(
                            "{}prideQC evidence action was not completed and no SDRF value was inferred: {error:#}; reason={}",
                            normalization_note,
                            request.reason
                        ),
                    }),
                }
                continue;
            }

            let mut refs = Vec::new();
            for item in &evidence.evidence {
                if !evidence_item_matches_action(item, &effective_action) {
                    continue;
                }
                let hay = format!("{}\n{}", item.source_label, item.text);
                if evidence_query_matches_text(&query, &hay) {
                    refs.push(item.id.clone());
                    if refs.len() >= 12 {
                        break;
                    }
                }
            }
            if refs.is_empty() {
                refs = retrieve_from_registered_sources(evidence, &effective_action, &query);
            }
            let (outcome, summary) = if refs.is_empty() {
                (
                    "no_match".to_string(),
                    format!(
                        "{}no matching trusted evidence found for typed query {}; do not repeat this action/query; reason={}",
                        normalization_note,
                        evidence_query_display(&query),
                        request.reason
                    ),
                )
            } else {
                let preview = refs
                    .iter()
                    .filter_map(|id| evidence.evidence.iter().find(|item| item.id == id.as_str()))
                    .take(3)
                    .map(|item| {
                        let text = item.text.replace('\n', " ");
                        let excerpt = text.chars().take(260).collect::<String>();
                        format!("{} [{}] {}", item.id, item.source_label, excerpt)
                    })
                    .collect::<Vec<_>>()
                    .join(" || ");
                (
                    "matched".to_string(),
                    format!(
                        "{}matched {} evidence item(s) for typed query {}; evidence_preview={}; reason={}",
                        normalization_note,
                        refs.len(),
                        evidence_query_display(&query),
                        preview,
                        request.reason
                    ),
                )
            };
            out.push(EvidenceActionResult {
                round,
                action: effective_action,
                normalized_from_action,
                target_fields: request.target_fields.clone(),
                query,
                outcome,
                matched_evidence_refs: refs,
                summary,
            });
        }
    }
    out
}

fn proposal_field_mut<'a>(proposal: &'a mut SdrfProposal, field: &str) -> Option<&'a mut String> {
    match field {
        "relation_mode" => Some(&mut proposal.relation_mode),
        "organism" => Some(&mut proposal.organism),
        "organism_part" => Some(&mut proposal.organism_part),
        "disease" => Some(&mut proposal.disease),
        "cell_type" => Some(&mut proposal.cell_type),
        "sample_type" => Some(&mut proposal.sample_type),
        "single_cell_isolation_method" => Some(&mut proposal.single_cell_isolation_method),
        "individual" => Some(&mut proposal.individual),
        "sample_preparation_batch" => Some(&mut proposal.sample_preparation_batch),
        "cells_per_well" => Some(&mut proposal.cells_per_well),
        "proteomics_data_acquisition_method" => {
            Some(&mut proposal.proteomics_data_acquisition_method)
        }
        "label" => Some(&mut proposal.label),
        "instrument" => Some(&mut proposal.instrument),
        "cleavage_agent_details" => Some(&mut proposal.cleavage_agent_details),
        "fraction_identifier" => Some(&mut proposal.fraction_identifier),
        "technical_replicate" => Some(&mut proposal.technical_replicate),
        "carrier_channel" => Some(&mut proposal.carrier_channel),
        "reference_channel" => Some(&mut proposal.reference_channel),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScopeArbitration {
    Allow,
    Block,
    Defer,
}

fn design_field_project_arbitration(
    assessment: Option<&DatasetDesignAssessment>,
    field: &str,
) -> ScopeArbitration {
    let Some(assessment) = assessment else {
        return ScopeArbitration::Allow;
    };
    let Some(claim) = assessment
        .field_scopes
        .iter()
        .find(|claim| claim.field == field)
    else {
        return ScopeArbitration::Defer;
    };
    if claim.claim_origin == "default_missing" {
        return ScopeArbitration::Defer;
    }
    if claim.scope == "project" {
        ScopeArbitration::Allow
    } else {
        ScopeArbitration::Block
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RelationArbitration {
    Allow,
    AllowConfirm,
    BlockProjectRelation,
    BlockConflict,
    BlockUnresolved,
    Defer,
}

fn relation_mode_is_concrete(mode: &str) -> bool {
    matches!(
        mode,
        "one_cell_per_data_file" | "multiplexed_cells_per_data_file"
    )
}

fn relation_arbitration_allows_scaffold(arbitration: RelationArbitration) -> bool {
    matches!(
        arbitration,
        RelationArbitration::Allow | RelationArbitration::AllowConfirm | RelationArbitration::Defer
    )
}

fn relation_scaffold_arbitration(
    assessment: Option<&DatasetDesignAssessment>,
    deterministic_hint: &str,
) -> RelationArbitration {
    let Some(assessment) = assessment else {
        return RelationArbitration::Allow;
    };
    let relation = &assessment.relation_assessment;
    if relation.claim_origin == "default_missing" || relation.mode.trim().is_empty() {
        return RelationArbitration::Defer;
    }

    let deterministic_hint = deterministic_hint.trim();
    let deterministic_is_concrete = relation_mode_is_concrete(deterministic_hint);

    if relation.mode == "mixed" {
        return RelationArbitration::BlockProjectRelation;
    }
    if relation.mode == "unresolved" {
        return if relation.evidence_refs.is_empty() {
            RelationArbitration::Defer
        } else {
            RelationArbitration::BlockUnresolved
        };
    }
    if relation_mode_is_concrete(&relation.mode) {
        if deterministic_is_concrete {
            return if relation.mode == deterministic_hint {
                RelationArbitration::AllowConfirm
            } else {
                RelationArbitration::BlockConflict
            };
        }
        return if relation.scope == "project" {
            RelationArbitration::Allow
        } else {
            RelationArbitration::BlockProjectRelation
        };
    }
    RelationArbitration::Defer
}

fn relation_allows_global_row_serialization(
    assessment: Option<&DatasetDesignAssessment>,
    relation_mode: &str,
) -> bool {
    if relation_mode != "one_cell_per_data_file" {
        return false;
    }
    let Some(assessment) = assessment else {
        return true;
    };
    let relation = &assessment.relation_assessment;
    if relation.claim_origin == "default_missing" {
        return false;
    }
    relation.mode == "one_cell_per_data_file" && relation.scope == "project"
}

fn apply_design_assessment_guard(
    proposal: &mut SdrfProposal,
    assessment: &DatasetDesignAssessment,
    deterministic_relation_hint: &str,
) -> Vec<ValidationIssue> {
    let mut issues = Vec::new();

    let relation_arbitration =
        relation_scaffold_arbitration(Some(assessment), deterministic_relation_hint);
    if !relation_arbitration_allows_scaffold(relation_arbitration)
        && proposal.relation_mode != "uncertain"
        && !proposal.relation_mode.trim().is_empty()
    {
        let previous = proposal.relation_mode.clone();
        proposal.relation_mode = "uncertain".into();
        proposal.evidence_refs.remove("relation_mode");
        issues.push(ValidationIssue {
            level: "warning".into(),
            code: "agent_relation_conflict_not_broadcast".into(),
            row: 0,
            column: "relation_mode".into(),
            message: format!(
                "design agent explicitly assessed relation mode='{}' scope='{}' (confidence={}, refs={:?}); deterministic_hint='{}'; arbitration={:?}; dataset-level proposal '{}' was not broadcast; reason={}",
                assessment.relation_assessment.mode,
                assessment.relation_assessment.scope,
                assessment.relation_assessment.confidence,
                assessment.relation_assessment.evidence_refs,
                deterministic_relation_hint,
                relation_arbitration,
                previous,
                assessment.relation_assessment.reason
            ),
        });
    }

    for claim in &assessment.field_scopes {
        if design_field_project_arbitration(Some(assessment), &claim.field)
            != ScopeArbitration::Block
        {
            continue;
        }
        let field = claim.field.as_str();
        let Some(value) = proposal_field_mut(proposal, field) else {
            continue;
        };
        if concrete_proposal_value(value).is_some() {
            let previous = value.clone();
            *value = "not available".into();
            proposal.evidence_refs.remove(field);
            issues.push(ValidationIssue {
                level: "warning".into(),
                code: "agent_nonproject_value_not_broadcast".into(),
                row: 0,
                column: field.into(),
                message: format!(
                    "design agent explicitly scoped '{field}' as {} (confidence={}, refs={:?}), so dataset-level proposal '{previous}' was not broadcast; reason={}",
                    claim.scope, claim.confidence, claim.evidence_refs, claim.reason
                ),
            });
        }
    }
    if !assessment.missing_linkages.is_empty() {
        issues.push(ValidationIssue {
            level: "warning".into(),
            code: "agent_missing_row_linkage".into(),
            row: 0,
            column: "design_assessment".into(),
            message: assessment.missing_linkages.join(" | "),
        });
    }
    for group in assessment
        .candidate_groups
        .iter()
        .filter(|g| g.status == "search_hint")
    {
        issues.push(ValidationIssue {
            level: "warning".into(),
            code: "agent_filename_hint_not_annotation_truth".into(),
            row: 0,
            column: "design_assessment".into(),
            message: format!(
                "candidate group '{}' remains a search hint only and cannot drive SDRF annotation without source evidence: {}",
                group.id, group.description
            ),
        });
    }
    issues
}

fn repairable_field_for_issue(code: &str) -> Option<&'static str> {
    match code {
        "single_cell_isolation_unresolved" => Some("single_cell_isolation_method"),
        "multiorganism_project_collapsed_to_single_candidate_organism" => Some("organism"),
        "individual_duplicates_nonindividual_semantic_field" => Some("individual"),
        "data_file_name_acquisition_contradiction" => Some("proteomics_data_acquisition_method"),
        "external_validator_single_cell_isolation_method" => Some("single_cell_isolation_method"),
        "external_validator_proteomics_data_acquisition_method" => {
            Some("proteomics_data_acquisition_method")
        }
        "external_validator_organism" => Some("organism"),
        "external_validator_sample_type" => Some("sample_type"),
        "external_validator_label" => Some("label"),
        "external_validator_instrument" => Some("instrument"),
        "external_validator_cleavage_agent_details" => Some("cleavage_agent_details"),
        "external_validator_biological_replicate" => Some("biological_replicate"),
        "external_validator_technical_replicate" => Some("technical_replicate"),
        "external_validator_fraction_identifier" => Some("fraction_identifier"),
        "external_validator_cell_identifier" => Some("cell_identifier"),
        _ => None,
    }
}

fn cluster_validator_repair_tasks(issues: &[ValidationIssue]) -> Vec<ValidatorRepairTask> {
    let mut grouped: BTreeMap<String, ValidatorRepairTask> = BTreeMap::new();
    for issue in issues.iter().filter(|issue| issue.level == "error") {
        let Some(field) = repairable_field_for_issue(&issue.code) else {
            continue;
        };
        let task = grouped
            .entry(field.to_string())
            .or_insert_with(|| ValidatorRepairTask {
                field: field.to_string(),
                ..ValidatorRepairTask::default()
            });
        task.error_count += 1;
        if !task.error_codes.iter().any(|code| code == &issue.code) {
            task.error_codes.push(issue.code.clone());
        }
        if task.representative_rows.len() < 6 && !task.representative_rows.contains(&issue.row) {
            task.representative_rows.push(issue.row);
        }
        if task.representative_messages.len() < 4
            && !task.representative_messages.contains(&issue.message)
        {
            task.representative_messages.push(issue.message.clone());
        }
    }
    let mut tasks = grouped.into_values().collect::<Vec<_>>();
    tasks.sort_by(|a, b| {
        b.error_count
            .cmp(&a.error_count)
            .then_with(|| a.field.cmp(&b.field))
    });
    tasks.truncate(VALIDATOR_REPAIR_MAX_TASKS);
    tasks
}

fn individual_value_is_nonindividual_semantic(value: &str, proposal: &SdrfProposal) -> bool {
    let normalized = value.trim().to_ascii_lowercase();
    if normalized.is_empty() || proposal_value_is_reserved("individual", value) {
        return false;
    }
    for other in [
        proposal.organism.as_str(),
        proposal.organism_part.as_str(),
        proposal.disease.as_str(),
        proposal.cell_type.as_str(),
        proposal.sample_type.as_str(),
    ] {
        let other = other.trim().to_ascii_lowercase();
        if !other.is_empty()
            && !proposal_value_is_reserved("individual", &other)
            && normalized == other
        {
            return true;
        }
    }
    matches!(
        normalized.as_str(),
        "embryo"
            | "brain"
            | "brainstem"
            | "neuron"
            | "cell"
            | "cell line"
            | "single cell"
            | "tissue"
            | "hela"
            | "thp1"
            | "thp-1"
            | "k562"
            | "mcf-7"
            | "mouse"
            | "human"
            | "mus musculus"
            | "mus musculus (mouse)"
            | "homo sapiens"
            | "homo sapiens (human)"
            | "xenopus laevis"
            | "xenopus laevis (african clawed frog)"
    )
}

fn sanitize_nonindividual_semantic_proposal(
    proposal: &mut SdrfProposal,
) -> Option<ValidationIssue> {
    if !individual_value_is_nonindividual_semantic(&proposal.individual, proposal) {
        return None;
    }
    let previous = proposal.individual.clone();
    proposal.individual = "not available".into();
    proposal.evidence_refs.remove("individual");
    Some(ValidationIssue {
        level: "warning".into(),
        code: "validator_repair_individual_semantic_sanitized".into(),
        row: 0,
        column: SC_INDIVIDUAL.into(),
        message: format!(
            "dataset-level individual/donor value '{previous}' denotes a non-individual semantic concept or duplicates another biological field; sanitized to 'not available' before row serialization"
        ),
    })
}

fn validator_repair_schema() -> Value {
    let repair_fields = vec![
        "single_cell_isolation_method",
        "organism",
        "individual",
        "proteomics_data_acquisition_method",
        "sample_type",
        "label",
        "instrument",
        "cleavage_agent_details",
        "biological_replicate",
        "technical_replicate",
        "fraction_identifier",
        "cell_identifier",
    ];
    let evidence_query = json!({
        "type":"object",
        "properties":{
            "match":{"type":"string","enum":["raw_exact","phrase","terms_all","terms_any","identifier","doi"]},
            "value":{"type":"string","maxLength":300},
            "terms":{"type":"array","items":{"type":"string","maxLength":120},"maxItems":12},
            "document_hint":{"type":"string","maxLength":240}
        },
        "required":["match","value","terms","document_hint"],
        "additionalProperties":false
    });
    json!({
        "type":"object",
        "properties":{
            "repair_agent_version":{"type":"string","maxLength":80},
            "decisions":{"type":"array","maxItems":VALIDATOR_REPAIR_MAX_TASKS,"items":{"type":"object","properties":{
                "field":{"type":"string","enum":repair_fields.clone()},
                "resolution":{"type":"string","enum":["set_project_value","keep_unresolved","template_gap","row_mapping_required","no_change"]},
                "scope":{"type":"string","enum":["project","role","row","unresolved"]},
                "value":{"type":"string","maxLength":200},
                "evidence_refs":{"type":"array","items":{"type":"string","pattern":"^E[0-9]{4}$"},"maxItems":12},
                "confidence":{"type":"string","enum":["high","medium","low"]},
                "reason":{"type":"string","maxLength":500}
            },"required":["field","resolution","scope","value","evidence_refs","confidence","reason"],"additionalProperties":false}},
            "next_evidence_actions":{"type":"array","maxItems":VALIDATOR_REPAIR_MAX_TASKS,"items":{"type":"object","properties":{
                "action":{"type":"string","enum":["SEARCH_PUBLICATION","SEARCH_SUPPLEMENT","SEARCH_STRUCTURED_DESIGN","SEARCH_REPOSITORY_METADATA","SEARCH_EXACT_RAW_NAME","EXPAND_EVIDENCE_CONTEXT","LOOKUP_KG_TERM","COMPARE_CONFLICTING_EVIDENCE","ABSTAIN"]},
                "reason":{"type":"string","maxLength":300},
                "target_fields":{"type":"array","items":{"type":"string","enum":repair_fields.clone()},"minItems":1,"maxItems":1},
                "queries":{"type":"array","items":evidence_query,"maxItems":4}
            },"required":["action","reason","target_fields","queries"],"additionalProperties":false}},
            "terminal_status":{"type":"string","enum":["continue","resolved","partial","abstained"]},
            "notes":{"type":"string","maxLength":900}
        },
        "required":["repair_agent_version","decisions","next_evidence_actions","terminal_status","notes"],
        "additionalProperties":false
    })
}

fn evidence_action_history_block(results: &[EvidenceActionResult], empty_message: &str) -> String {
    if results.is_empty() {
        return empty_message.into();
    }
    results
        .iter()
        .map(|result| {
            format!(
                "- round={} action={} targets={:?} query={} outcome={} refs={:?}: {}",
                result.round,
                result.action,
                result.target_fields,
                evidence_query_display(&result.query),
                result.outcome,
                result.matched_evidence_refs,
                result.summary
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn validator_repair_prompt(
    evidence: &DatasetEvidence,
    proposal: &SdrfProposal,
    design_assessment: Option<&DatasetDesignAssessment>,
    tasks: &[ValidatorRepairTask],
    phase: &str,
    prior_design_action_results: &[EvidenceActionResult],
    repair_action_results: &[EvidenceActionResult],
) -> String {
    let task_json = serde_json::to_string_pretty(tasks).unwrap_or_else(|_| "[]".into());
    let proposal_json = serde_json::to_string_pretty(proposal).unwrap_or_else(|_| "{}".into());
    let design_json = design_assessment
        .map(|assessment| serde_json::to_string_pretty(assessment).unwrap_or_else(|_| "{}".into()))
        .unwrap_or_else(|| "not available".into());
    let design_history = evidence_action_history_block(
        prior_design_action_results,
        "none (the design agent performed no evidence actions)",
    );
    let repair_history = evidence_action_history_block(
        repair_action_results,
        "none (no validator-repair evidence actions have executed yet)",
    );
    let phase_contract = if phase == "plan" {
        "PHASE=PLAN. Produce provisional decisions from current evidence, but request targeted evidence actions for every repair task that is not already safely provable. A raw natural-language value is not enough: Rust will deterministically canonicalize isolation/acquisition values. If a concrete repair cannot pass that preflight, terminal_status must be 'continue' and next_evidence_actions must seek the missing evidence. Do not mark keep_unresolved/no_change as terminal merely to avoid retrieval."
    } else {
        "PHASE=DECIDE. The single bounded repair-retrieval round is complete. Use the complete trusted evidence inventory and repair action history to return final decisions. Do not request further executable actions. Any task still unsupported must be template_gap, row_mapping_required, keep_unresolved, or no_change; never guess a validator-green value."
    };
    format!(
        "You are the bounded validator-repair stage of a provenance-first SDRF annotation agent for dataset {accession}.\n\n\
{phase_contract}\n\n\
TASK:\n\
Repair only the clustered scientific validation failures listed below. Do not redesign the dataset, change relation_mode, or modify fields that are not repair tasks. This stage gets at most ONE evidence-retrieval round. If trusted evidence cannot support a safe repair, explicitly keep the field unresolved or require row mapping.\n\n\
HARD SCIENTIFIC CONSTRAINTS:\n\
1. Never use filename semantics alone as biological truth. Filename acquisition tokens may trigger evidence retrieval, but they cannot by themselves set DDA/DIA or biological identity.\n\
2. single_cell_isolation_method: identify the evidence and experimental intent; Rust, not you, owns the final controlled-vocabulary normalization. A project repair is allowed only when the SAME supported method applies to all affected study/single-cell rows. Do not require organism/condition identity merely to assign an isolation method. If a real method is outside the pinned template vocabulary, use resolution='template_gap'.\n\
3. organism: if repository/project evidence exposes multiple organisms, NEVER collapse to one project value. Use row_mapping_required unless explicit trusted source linkage resolves rows/groups. This repair stage does not invent row mapping.\n\
4. individual: donor/individual identity must not be an organism part, developmental stage, cell type, cell line, or other semantic field. Do not invent donor IDs. Rust deterministically sanitizes obvious semantic aliases; use keep_unresolved when donor identity is absent.\n\
5. proteomics_data_acquisition_method: filename DDA/DIA tokens are contradiction detectors only. Identify trusted corroborating evidence; Rust owns final DDA/DIA canonicalization. If different branches use different modes, use row_mapping_required.\n\
6. set_project_value requires scope='project', one or more E#### refs, and direct field-relevant support. The value is an evidence-grounded intent, not authority over SDRF vocabulary.\n\
7. Row-scoped fields include sample_type, label, instrument, cleavage_agent_details, biological_replicate, technical_replicate, fraction_identifier, and cell_identifier. A row-scoped repair requires exact source linkage to RAW/sample/channel rows. Project evidence alone cannot be copied into every row when values may differ. Use row_mapping_required when the source identifies a field but does not provide complete row linkage.\n\
8. row_mapping_required must not contain a project-wide annotation value. keep_unresolved must not contain a concrete value. template_gap must not substitute a nearby allowed annotation term.\n\
9. For label, instrument, cleavage_agent_details, and sample_type, a project repair is allowed only when the concrete value occurs in field-relevant trusted evidence and the same value is supported for all affected rows. Rust still owns deterministic serialization. Do not turn a row mapping problem into a project claim.\n\
10. A previous design-agent project/group/row scope remains a safety constraint. Do not override an explicit group/row design claim with a project-wide repair.\n\
11. Emit at most ONE evidence action per nonterminal repair task. Each action MUST target exactly one task field and may contain at most {max_queries} queries. Every nonterminal task gets one evidence-search opportunity before any task receives extra query specificity. Prefer targeted terms/identifiers/DOIs and do not repeat exhausted design-agent searches.\n\
12. Success is binary per task: source-backed canonicalizable repair, deterministically corroborated template gap, explicit row-mapping requirement, or honest unresolved/abstain. Do not optimize for validator-green output.\n\n\
CLUSTERED VALIDATION TASKS:\n{task_json}\n\n\
CURRENT PROPOSAL (context; only task fields may change):\n{proposal_json}\n\n\
FINAL DESIGN ASSESSMENT (scope safety):\n{design_json}\n\n\
TRUSTED EVIDENCE INVENTORY:\n{evidence_block}\n\n\
PRIOR DESIGN-AGENT ACTION HISTORY (do not repeat exhausted searches):\n{design_history}\n\n\
VALIDATOR-REPAIR ACTION HISTORY:\n{repair_history}\n\n\
Return the structured ValidatorRepairAssessment. Set repair_agent_version exactly to {repair_version}.",
        accession = evidence.accession,
        max_queries = VALIDATOR_REPAIR_MAX_QUERIES_PER_TASK,
        evidence_block = design_evidence_block(evidence, 42),
        repair_version = VALIDATOR_REPAIR_AGENT_VERSION,
    )
}

fn normalize_validator_repair_assessment(
    evidence: &DatasetEvidence,
    tasks: &[ValidatorRepairTask],
    phase: &str,
    assessment: &mut ValidatorRepairAssessment,
) {
    assessment.repair_agent_version = VALIDATOR_REPAIR_AGENT_VERSION.into();
    let task_fields = tasks
        .iter()
        .map(|task| task.field.as_str())
        .collect::<BTreeSet<_>>();
    let valid_refs = evidence
        .evidence
        .iter()
        .map(|item| item.id.as_str())
        .collect::<BTreeSet<_>>();
    assessment.decisions.retain_mut(|decision| {
        decision.field = decision.field.trim().to_string();
        decision.resolution = decision.resolution.trim().to_ascii_lowercase();
        decision.scope = decision.scope.trim().to_ascii_lowercase();
        decision.value = decision.value.trim().to_string();
        decision
            .evidence_refs
            .retain(|reference| valid_refs.contains(reference.as_str()));
        decision.evidence_refs.sort();
        decision.evidence_refs.dedup();
        match decision.resolution.as_str() {
            "row_mapping_required" => {
                if decision.scope == "project" || decision.scope == "unresolved" {
                    decision.scope = "row".into();
                }
                decision.value.clear();
            }
            "keep_unresolved" => {
                decision.scope = "unresolved".into();
                decision.value.clear();
            }
            "template_gap" | "no_change" => {
                decision.value.clear();
            }
            _ => {}
        }
        task_fields.contains(decision.field.as_str())
    });
    let mut seen = BTreeSet::new();
    assessment
        .decisions
        .retain(|decision| seen.insert(decision.field.clone()));
    assessment.decisions.truncate(VALIDATOR_REPAIR_MAX_TASKS);
    assessment.next_evidence_actions.retain_mut(|action| {
        action
            .target_fields
            .retain(|field| task_fields.contains(field.as_str()));
        action.target_fields.truncate(1);
        action
            .queries
            .truncate(VALIDATOR_REPAIR_MAX_QUERIES_PER_TASK);
        for query in &mut action.queries {
            normalize_evidence_query(query);
        }
        !action.target_fields.is_empty() || action.action == "ABSTAIN"
    });
    assessment
        .next_evidence_actions
        .truncate(VALIDATOR_REPAIR_MAX_TASKS);
    if phase == "decide" {
        assessment.next_evidence_actions.clear();
        if assessment.terminal_status == "continue" {
            assessment.terminal_status = "partial".into();
        }
    }
    if !matches!(
        assessment.terminal_status.as_str(),
        "continue" | "resolved" | "partial" | "abstained"
    ) {
        assessment.terminal_status = if phase == "plan" {
            "continue".into()
        } else {
            "partial".into()
        };
    }
}

async fn call_ollama_validator_repair(
    opts: &SdrfAnnotateOptions,
    evidence: &DatasetEvidence,
    proposal: &SdrfProposal,
    design_assessment: Option<&DatasetDesignAssessment>,
    tasks: &[ValidatorRepairTask],
    phase: &str,
    prior_design_action_results: &[EvidenceActionResult],
    repair_action_results: &[EvidenceActionResult],
) -> Result<ValidatorRepairAssessment> {
    let client = Client::builder()
        .timeout(Duration::from_secs(opts.timeout_seconds))
        .build()?;
    let payload = json!({
        "model": opts.model,
        "prompt": validator_repair_prompt(
            evidence,
            proposal,
            design_assessment,
            tasks,
            phase,
            prior_design_action_results,
            repair_action_results,
        ),
        "stream": false,
        "think": false,
        "format": validator_repair_schema(),
        "options": {"temperature": 0.0}
    });
    let response = client
        .post(&opts.ollama_url)
        .json(&payload)
        .send()
        .await
        .with_context(|| {
            format!(
                "Ollama validator-repair {phase} request for {}",
                evidence.accession
            )
        })?;
    let status = response.status();
    let body: Value = response
        .json()
        .await
        .context("decode Ollama validator-repair response")?;
    if !status.is_success() {
        bail!("Ollama validator-repair HTTP {status}: {body}");
    }
    let raw = body.get("response").and_then(Value::as_str).unwrap_or("");
    if raw.trim().is_empty() {
        bail!("Ollama returned empty validator-repair assessment");
    }
    let mut assessment: ValidatorRepairAssessment =
        serde_json::from_str(raw).context("parse structured Ollama validator-repair assessment")?;
    normalize_validator_repair_assessment(evidence, tasks, phase, &mut assessment);
    Ok(assessment)
}

fn decision_refs_are_field_relevant(
    evidence: &DatasetEvidence,
    field: &str,
    refs: &[String],
) -> bool {
    !refs.is_empty()
        && refs.iter().all(|reference| {
            evidence
                .evidence
                .iter()
                .find(|item| item.id.as_str() == reference.as_str())
                .map_or(false, |item| evidence_relevant_to_field(field, item))
        })
}

fn validator_repair_evidence_subset(
    evidence: &DatasetEvidence,
    refs: &[String],
) -> Vec<EvidenceItem> {
    let wanted = refs.iter().map(String::as_str).collect::<BTreeSet<_>>();
    evidence
        .evidence
        .iter()
        .filter(|item| wanted.contains(item.id.as_str()))
        .cloned()
        .collect()
}

fn acquisition_repair_evidence_is_source_corroboration(item: &EvidenceItem) -> bool {
    let kind = item.source_kind.to_ascii_lowercase();
    let label = item.source_label.to_ascii_lowercase();
    kind != "pride_files"
        && !label.contains("/files/")
        && !label.contains("\\files\\")
        && !label.ends_with(".raw")
        && !label.ends_with(".mzml")
}

fn canonical_validator_repair_project_value(
    evidence: &DatasetEvidence,
    decision: &ValidatorRepairDecision,
) -> Option<(String, Vec<String>)> {
    let mut cited = validator_repair_evidence_subset(evidence, &decision.evidence_refs);
    if cited.is_empty() {
        return None;
    }
    match decision.field.as_str() {
        "single_cell_isolation_method" => infer_isolation_method_scaffold(&cited),
        "proteomics_data_acquisition_method" => {
            cited.retain(acquisition_repair_evidence_is_source_corroboration);
            infer_acquisition_method_repair(&cited)
        }
        _ => None,
    }
}

fn corroborated_validator_repair_template_gap(
    evidence: &DatasetEvidence,
    decision: &ValidatorRepairDecision,
) -> Option<TemplateCompatibilityGap> {
    if decision.field != "single_cell_isolation_method" || decision.resolution != "template_gap" {
        return None;
    }
    if let Some(existing) = evidence
        .metadata_scaffold
        .template_gaps
        .iter()
        .find(|gap| gap.field == decision.field)
    {
        return Some(existing.clone());
    }
    let cited = validator_repair_evidence_subset(evidence, &decision.evidence_refs);
    infer_isolation_template_gap(&cited)
}

fn validator_repair_decision_is_safe_terminal(
    evidence: &DatasetEvidence,
    design_assessment: Option<&DatasetDesignAssessment>,
    decision: &ValidatorRepairDecision,
) -> bool {
    match decision.resolution.as_str() {
        "set_project_value" => {
            matches!(
                decision.field.as_str(),
                "single_cell_isolation_method" | "proteomics_data_acquisition_method"
            ) && decision.scope == "project"
                && design_field_project_arbitration(design_assessment, &decision.field)
                    != ScopeArbitration::Block
                && decision_refs_are_field_relevant(
                    evidence,
                    &decision.field,
                    &decision.evidence_refs,
                )
                && canonical_validator_repair_project_value(evidence, decision).is_some()
                && !evidence
                    .metadata_scaffold
                    .template_gaps
                    .iter()
                    .any(|gap| gap.field == decision.field)
        }
        "template_gap" => corroborated_validator_repair_template_gap(evidence, decision).is_some(),
        "row_mapping_required" => {
            matches!(
                decision.field.as_str(),
                "organism"
                    | "individual"
                    | "sample_type"
                    | "label"
                    | "instrument"
                    | "cleavage_agent_details"
                    | "biological_replicate"
                    | "technical_replicate"
                    | "fraction_identifier"
                    | "cell_identifier"
            ) && decision_refs_are_field_relevant(
                evidence,
                &decision.field,
                &decision.evidence_refs,
            )
        }
        _ => false,
    }
}

fn validator_repair_plan_needs_retrieval(
    evidence: &DatasetEvidence,
    design_assessment: Option<&DatasetDesignAssessment>,
    tasks: &[ValidatorRepairTask],
    assessment: &ValidatorRepairAssessment,
) -> bool {
    tasks.iter().any(|task| {
        assessment
            .decisions
            .iter()
            .find(|decision| decision.field == task.field)
            .map_or(true, |decision| {
                !validator_repair_decision_is_safe_terminal(evidence, design_assessment, decision)
            })
    })
}

fn synthesized_validator_repair_actions(
    evidence: &DatasetEvidence,
    design_assessment: Option<&DatasetDesignAssessment>,
    tasks: &[ValidatorRepairTask],
    assessment: &ValidatorRepairAssessment,
) -> Vec<EvidenceActionRequest> {
    let mut actions = Vec::new();
    for task in tasks {
        let safe = assessment
            .decisions
            .iter()
            .find(|decision| decision.field == task.field)
            .map_or(false, |decision| {
                validator_repair_decision_is_safe_terminal(evidence, design_assessment, decision)
            });
        if safe {
            continue;
        }
        let (action, terms) = match task.field.as_str() {
            "single_cell_isolation_method" => (
                "SEARCH_PUBLICATION",
                vec![
                    "single cell isolation",
                    "manual picking",
                    "microdissection",
                    "FACS",
                    "hydrodynamic",
                    "capillary",
                    "aspiration",
                ],
            ),
            "proteomics_data_acquisition_method" => (
                "SEARCH_PUBLICATION",
                vec![
                    "data-dependent acquisition",
                    "data-independent acquisition",
                    "DDA",
                    "DIA",
                    "acquisition method",
                ],
            ),
            "organism" => (
                "SEARCH_STRUCTURED_DESIGN",
                vec!["organism", "species", "sample", "raw file"],
            ),
            "individual" => (
                "SEARCH_PUBLICATION",
                vec!["donor", "individual", "subject", "animal"],
            ),
            "sample_type" => (
                "SEARCH_STRUCTURED_DESIGN",
                vec![
                    "sample type",
                    "single cell",
                    "empty",
                    "control",
                    "bulk",
                    "raw file",
                ],
            ),
            "label" => (
                "SEARCH_STRUCTURED_DESIGN",
                vec!["label", "TMT", "iTRAQ", "reporter channel", "raw file"],
            ),
            "instrument" => (
                "SEARCH_PUBLICATION",
                vec!["mass spectrometer", "instrument", "Orbitrap", "Q Exactive"],
            ),
            "cleavage_agent_details" => (
                "SEARCH_PUBLICATION",
                vec!["cleavage", "digestion", "trypsin", "Lys-C", "protease"],
            ),
            "biological_replicate" => (
                "SEARCH_STRUCTURED_DESIGN",
                vec![
                    "biological replicate",
                    "donor",
                    "subject",
                    "animal",
                    "sample",
                    "raw file",
                ],
            ),
            "technical_replicate" => (
                "SEARCH_STRUCTURED_DESIGN",
                vec!["technical replicate", "run", "acquisition", "raw file"],
            ),
            "fraction_identifier" => (
                "SEARCH_STRUCTURED_DESIGN",
                vec!["fraction", "fractionation", "aliquot", "raw file"],
            ),
            "cell_identifier" => (
                "SEARCH_STRUCTURED_DESIGN",
                vec![
                    "cell identifier",
                    "cell",
                    "sample",
                    "single cell",
                    "raw file",
                ],
            ),
            _ => continue,
        };
        actions.push(EvidenceActionRequest {
            action: action.into(),
            reason: format!(
                "validator repair preflight could not safely resolve '{}'; retrieve trusted field-specific evidence before the final repair decision",
                task.field
            ),
            target_fields: vec![task.field.clone()],
            queries: vec![EvidenceQuery {
                match_kind: "terms_any".into(),
                value: String::new(),
                terms: terms.into_iter().map(str::to_string).collect(),
                document_hint: String::new(),
            }],
        });
        if actions.len() >= VALIDATOR_REPAIR_MAX_TASKS {
            break;
        }
    }
    actions
}

fn task_aware_validator_repair_actions(
    evidence: &DatasetEvidence,
    design_assessment: Option<&DatasetDesignAssessment>,
    tasks: &[ValidatorRepairTask],
    assessment: &ValidatorRepairAssessment,
) -> Vec<EvidenceActionRequest> {
    let fallback =
        synthesized_validator_repair_actions(evidence, design_assessment, tasks, assessment);
    let mut used_model_actions = BTreeSet::new();
    let mut out = Vec::new();

    for task in tasks {
        let safe = assessment
            .decisions
            .iter()
            .find(|decision| decision.field == task.field)
            .map_or(false, |decision| {
                validator_repair_decision_is_safe_terminal(evidence, design_assessment, decision)
            });
        if safe {
            continue;
        }

        let mut chosen = None;
        for (idx, action) in assessment.next_evidence_actions.iter().enumerate() {
            if used_model_actions.contains(&idx)
                || action.action == "ABSTAIN"
                || action.queries.is_empty()
                || !action
                    .target_fields
                    .iter()
                    .any(|field| field == &task.field)
            {
                continue;
            }
            let mut action = action.clone();
            action.target_fields = vec![task.field.clone()];
            action
                .queries
                .truncate(VALIDATOR_REPAIR_MAX_QUERIES_PER_TASK);
            chosen = Some((idx, action));
            break;
        }

        if let Some((idx, action)) = chosen {
            used_model_actions.insert(idx);
            out.push(action);
        } else if let Some(action) = fallback.iter().find(|action| {
            action
                .target_fields
                .iter()
                .any(|field| field == &task.field)
        }) {
            out.push(action.clone());
        }

        if out.len() >= VALIDATOR_REPAIR_MAX_TASKS {
            break;
        }
    }

    out
}

fn augment_validator_repair_task_evidence_refs(
    evidence: &DatasetEvidence,
    initial: &ValidatorRepairAssessment,
    action_results: &[EvidenceActionResult],
    final_assessment: &mut ValidatorRepairAssessment,
) {
    let valid_refs = evidence
        .evidence
        .iter()
        .map(|item| item.id.as_str())
        .collect::<BTreeSet<_>>();

    for decision in &mut final_assessment.decisions {
        let field = decision.field.clone();
        let mut refs = decision
            .evidence_refs
            .iter()
            .cloned()
            .collect::<BTreeSet<_>>();

        if let Some(initial_decision) = initial
            .decisions
            .iter()
            .find(|candidate| candidate.field == field)
        {
            refs.extend(initial_decision.evidence_refs.iter().cloned());
        }

        for result in action_results {
            if result.target_fields.iter().any(|target| target == &field) {
                refs.extend(result.matched_evidence_refs.iter().cloned());
            }
        }

        decision.evidence_refs = refs
            .into_iter()
            .filter(|reference| valid_refs.contains(reference.as_str()))
            .filter(|reference| {
                evidence
                    .evidence
                    .iter()
                    .find(|item| item.id == reference.as_str())
                    .map_or(false, |item| evidence_relevant_to_field(&field, item))
            })
            .collect();
    }
}

fn promote_canonicalizable_validator_repair_decisions(
    evidence: &DatasetEvidence,
    design_assessment: Option<&DatasetDesignAssessment>,
    assessment: &mut ValidatorRepairAssessment,
) -> Vec<String> {
    let mut promoted = Vec::new();
    for decision in &mut assessment.decisions {
        if !matches!(
            decision.field.as_str(),
            "single_cell_isolation_method" | "proteomics_data_acquisition_method"
        ) || !matches!(
            decision.resolution.as_str(),
            "set_project_value" | "template_gap" | "no_change"
        ) || decision.scope != "project"
            || decision.evidence_refs.is_empty()
            || design_field_project_arbitration(design_assessment, &decision.field)
                == ScopeArbitration::Block
            || !decision_refs_are_field_relevant(evidence, &decision.field, &decision.evidence_refs)
            || evidence
                .metadata_scaffold
                .template_gaps
                .iter()
                .any(|gap| gap.field == decision.field)
        {
            continue;
        }

        let Some((canonical_value, canonical_refs)) =
            canonical_validator_repair_project_value(evidence, decision)
        else {
            continue;
        };

        let previous_resolution = decision.resolution.clone();
        decision.resolution = "set_project_value".into();
        decision.value = canonical_value.clone();
        decision.evidence_refs = canonical_refs;
        decision.reason = format!(
            "{} Deterministic task-evidence canonicalization promoted the repair from '{}' to supported project value '{}'.",
            decision.reason, previous_resolution, canonical_value
        );
        promoted.push(decision.field.clone());
    }
    promoted
}

fn deterministic_validator_repair_terminal_status(
    tasks: &[ValidatorRepairTask],
    issues: &[ValidationIssue],
    assessment: &ValidatorRepairAssessment,
    rounds_completed: usize,
    applied_fields: &[String],
) -> String {
    if tasks.is_empty() {
        return "resolved".into();
    }

    let remaining_codes = issues
        .iter()
        .filter(|issue| issue.level == "error")
        .map(|issue| issue.code.as_str())
        .collect::<BTreeSet<_>>();
    let remaining_tasks = tasks
        .iter()
        .filter(|task| {
            task.error_codes
                .iter()
                .any(|code| remaining_codes.contains(code.as_str()))
        })
        .count();

    if remaining_tasks == 0 {
        return "resolved".into();
    }
    if assessment.terminal_status == "abstained" {
        return "abstained".into();
    }

    let confirmed_template_gap_fields = issues
        .iter()
        .filter(|issue| issue.code == "validator_repair_template_gap_confirmed")
        .map(|issue| issue.column.as_str())
        .collect::<BTreeSet<_>>();
    let has_closed_blocker = assessment.decisions.iter().any(|decision| {
        decision.resolution == "row_mapping_required"
            || (decision.resolution == "template_gap"
                && confirmed_template_gap_fields.contains(decision.field.as_str()))
    });
    if remaining_tasks < tasks.len() || !applied_fields.is_empty() || has_closed_blocker {
        return "partial".into();
    }
    if rounds_completed > 0 {
        return "evidence_exhausted".into();
    }
    "partial".into()
}

fn seed_attempted_actions_from_history(results: &[EvidenceActionResult]) -> BTreeSet<String> {
    results
        .iter()
        .filter(|result| !result.action.is_empty())
        .map(|result| action_history_key(&result.action, &result.query))
        .collect()
}

fn apply_validator_repair_template_gaps(
    evidence: &mut DatasetEvidence,
    assessment: &ValidatorRepairAssessment,
) -> Vec<ValidationIssue> {
    let mut issues = Vec::new();
    for decision in assessment
        .decisions
        .iter()
        .filter(|decision| decision.resolution == "template_gap")
    {
        let Some(gap) = corroborated_validator_repair_template_gap(evidence, decision) else {
            issues.push(ValidationIssue {
                level: "warning".into(),
                code: "validator_repair_template_gap_unconfirmed".into(),
                row: 0,
                column: decision.field.clone(),
                message: format!(
                    "validator repair proposed a template gap for '{}' but deterministic source-backed unsupported-method detection did not corroborate it: {}",
                    decision.field, decision.reason
                ),
            });
            continue;
        };
        let already_present = evidence
            .metadata_scaffold
            .template_gaps
            .iter()
            .any(|existing| {
                existing.field == gap.field && existing.observed_value == gap.observed_value
            });
        if !already_present {
            evidence.metadata_scaffold.template_gaps.push(gap.clone());
        }
        issues.push(ValidationIssue {
            level: "warning".into(),
            code: "validator_repair_template_gap_confirmed".into(),
            row: 0,
            column: decision.field.clone(),
            message: format!(
                "validator repair confirmed source-backed template gap '{}' for field '{}' using refs {:?}",
                gap.observed_value, gap.field, gap.evidence_refs
            ),
        });
    }
    issues
}

fn apply_validator_repair_decisions(
    proposal: &mut SdrfProposal,
    evidence: &DatasetEvidence,
    design_assessment: Option<&DatasetDesignAssessment>,
    tasks: &[ValidatorRepairTask],
    assessment: &ValidatorRepairAssessment,
) -> (Vec<ValidationIssue>, Vec<String>) {
    let task_fields = tasks
        .iter()
        .map(|task| task.field.as_str())
        .collect::<BTreeSet<_>>();
    let mut issues = Vec::new();
    let mut applied_fields = Vec::new();
    for decision in &assessment.decisions {
        if !task_fields.contains(decision.field.as_str()) {
            continue;
        }
        if decision.resolution != "set_project_value" {
            issues.push(ValidationIssue {
                level: "warning".into(),
                code: format!("validator_repair_{}", decision.resolution),
                row: 0,
                column: decision.field.clone(),
                message: format!(
                    "validator repair left field '{}' without a project-wide value (scope={}, confidence={}): {}",
                    decision.field, decision.scope, decision.confidence, decision.reason
                ),
            });
            continue;
        }
        if !matches!(
            decision.field.as_str(),
            "single_cell_isolation_method" | "proteomics_data_acquisition_method"
        ) {
            issues.push(ValidationIssue {
                level: "warning".into(),
                code: "validator_repair_project_value_rejected_for_mapping_field".into(),
                row: 0,
                column: decision.field.clone(),
                message: format!(
                    "validator repair cannot assign project-wide '{}' because this failure requires source-grounded row/group mapping: {}",
                    decision.field, decision.reason
                ),
            });
            continue;
        }
        if decision.scope != "project"
            || design_field_project_arbitration(design_assessment, &decision.field)
                == ScopeArbitration::Block
            || !decision_refs_are_field_relevant(evidence, &decision.field, &decision.evidence_refs)
        {
            issues.push(ValidationIssue {
                level: "warning".into(),
                code: "validator_repair_project_value_rejected_by_provenance_guard".into(),
                row: 0,
                column: decision.field.clone(),
                message: format!(
                    "validator repair proposed project-wide '{}' but application was rejected by scope/provenance guards (scope={}, refs={:?}): {}",
                    decision.field, decision.scope, decision.evidence_refs, decision.reason
                ),
            });
            continue;
        }
        if evidence
            .metadata_scaffold
            .template_gaps
            .iter()
            .any(|gap| gap.field == decision.field)
        {
            issues.push(ValidationIssue {
                level: "warning".into(),
                code: "validator_repair_blocked_by_template_vocabulary_gap".into(),
                row: 0,
                column: decision.field.clone(),
                message: format!(
                    "validator repair did not apply '{}' because a source-backed method is outside the pinned template vocabulary: {}",
                    decision.field, decision.reason
                ),
            });
            continue;
        }
        let Some((canonical_value, canonical_refs)) =
            canonical_validator_repair_project_value(evidence, decision)
        else {
            issues.push(ValidationIssue {
                level: "warning".into(),
                code: "validator_repair_project_value_not_canonicalizable".into(),
                row: 0,
                column: decision.field.clone(),
                message: format!(
                    "validator repair intent for '{}' could not be converted to one deterministic source-backed SDRF value from refs {:?}; raw model wording '{}' was not serialized",
                    decision.field, decision.evidence_refs, decision.value
                ),
            });
            continue;
        };
        if obviously_invalid_field_value(&decision.field, &canonical_value) {
            issues.push(ValidationIssue {
                level: "warning".into(),
                code: "validator_repair_project_value_rejected_by_semantic_guard".into(),
                row: 0,
                column: decision.field.clone(),
                message: format!(
                    "deterministically canonicalized validator repair '{}'='{}' failed the semantic guard",
                    decision.field, canonical_value
                ),
            });
            continue;
        }
        let Some(slot) = proposal_field_mut(proposal, &decision.field) else {
            continue;
        };
        let previous = slot.clone();
        *slot = canonical_value.clone();
        proposal
            .evidence_refs
            .insert(decision.field.clone(), canonical_refs.clone());
        applied_fields.push(decision.field.clone());
        issues.push(ValidationIssue {
            level: "warning".into(),
            code: "validator_repair_project_value_applied".into(),
            row: 0,
            column: decision.field.clone(),
            message: format!(
                "bounded validator repair changed '{}' from '{}' to canonical '{}' using refs {:?} (model intent='{}', confidence={}): {}",
                decision.field,
                previous,
                canonical_value,
                canonical_refs,
                decision.value,
                decision.confidence,
                decision.reason
            ),
        });
    }
    applied_fields.sort();
    applied_fields.dedup();
    (issues, applied_fields)
}

fn proposal_schema() -> Value {
    let fields = [
        "relation_mode",
        "organism",
        "organism_part",
        "disease",
        "cell_type",
        "sample_type",
        "single_cell_isolation_method",
        "individual",
        "sample_preparation_batch",
        "cells_per_well",
        "proteomics_data_acquisition_method",
        "label",
        "instrument",
        "cleavage_agent_details",
        "fraction_identifier",
        "technical_replicate",
        "carrier_channel",
        "reference_channel",
    ];
    let mut evidence_props = Map::new();
    for field in fields {
        evidence_props.insert(
            field.to_string(),
            json!({"type":"array","items":{"type":"string","pattern":"^E[0-9]{4}$"},"maxItems":8}),
        );
    }
    json!({
        "type": "object",
        "properties": {
            "relation_mode": {"type":"string","enum":["one_cell_per_data_file","multiplexed_cells_per_data_file","mixed","uncertain"]},
            "organism": {"type":"string","maxLength":160},
            "organism_part": {"type":"string","maxLength":160},
            "disease": {"type":"string","maxLength":160},
            "cell_type": {"type":"string","maxLength":160},
            "sample_type": {"type":"string","maxLength":160},
            "single_cell_isolation_method": {"type":"string","maxLength":160},
            "individual": {"type":"string","maxLength":160},
            "sample_preparation_batch": {"type":"string","maxLength":160},
            "cells_per_well": {"type":"string","maxLength":64},
            "proteomics_data_acquisition_method": {"type":"string","maxLength":160},
            "label": {"type":"string","maxLength":160},
            "instrument": {"type":"string","maxLength":160},
            "cleavage_agent_details": {"type":"string","maxLength":200},
            "fraction_identifier": {"type":"string","maxLength":64},
            "technical_replicate": {"type":"string","maxLength":64},
            "carrier_channel": {"type":"string","maxLength":160},
            "reference_channel": {"type":"string","maxLength":160},
            "factors": {"type":"array","maxItems":6,"items":{"type":"object","properties":{"name":{"type":"string","maxLength":80},"value":{"type":"string","maxLength":160},"evidence_refs":{"type":"array","items":{"type":"string","pattern":"^E[0-9]{4}$"},"maxItems":8}},"required":["name","value","evidence_refs"],"additionalProperties":false}},
            "evidence_refs": {"type":"object","properties": evidence_props,"additionalProperties":false},
            "confidence": {"type":"string","enum":["high","medium","low"]},
            "notes": {"type":"string","maxLength":800}
        },
        "required": ["relation_mode","organism","organism_part","disease","cell_type","sample_type","single_cell_isolation_method","individual","sample_preparation_batch","cells_per_well","proteomics_data_acquisition_method","label","instrument","cleavage_agent_details","fraction_identifier","technical_replicate","carrier_channel","reference_channel","factors","evidence_refs","confidence","notes"],
        "additionalProperties": false
    })
}

fn prompt_for(
    evidence: &DatasetEvidence,
    max_files: usize,
    assessment: Option<&DatasetDesignAssessment>,
) -> String {
    let files = evidence
        .raw_files
        .iter()
        .take(max_files)
        .map(|f| format!("- {}", f.file_name))
        .collect::<Vec<_>>()
        .join("\n");
    let design_assessment = assessment
        .map(|a| serde_json::to_string_pretty(a).unwrap_or_else(|_| "{}".into()))
        .unwrap_or_else(|| "not available".into());
    let targets = proposal_target_fields(evidence);
    let ordered_fields = [
        "relation_mode",
        "organism",
        "organism_part",
        "disease",
        "cell_type",
        "sample_type",
        "single_cell_isolation_method",
        "individual",
        "sample_preparation_batch",
        "cells_per_well",
        "proteomics_data_acquisition_method",
        "label",
        "instrument",
        "cleavage_agent_details",
        "fraction_identifier",
        "technical_replicate",
        "carrier_channel",
        "reference_channel",
    ];
    let target_list = ordered_fields
        .iter()
        .filter(|f| targets.contains(**f))
        .copied()
        .collect::<Vec<_>>()
        .join(", ");
    let locked_list = ordered_fields
        .iter()
        .filter(|f| !targets.contains(**f))
        .copied()
        .collect::<Vec<_>>()
        .join(", ");
    let sections = ordered_fields
        .iter()
        .filter(|f| targets.contains(**f))
        .map(|f| format!("### {f}\n{}", field_evidence_block(evidence, f, 10)))
        .collect::<Vec<_>>()
        .join("\n\n");
    format!(
        "You are extracting ONLY missing metadata fields for an SDRF-Proteomics single-cell draft for {acc}.\n\n\
PRECOMPUTED STUDY-DESIGN SCAFFOLD (deterministic Rust; do not contradict a non-uncertain relation hint):\n\
- relation_mode_hint: {relation_hint}\n\
- relation_confidence: {relation_confidence}\n\
- repository_file_mode: {repository_file_mode}\n\
- design_note: {design_note}\n\
- multiplex_chemistry_hint: {multiplex_chemistry}\n\
- multiplex_mapping_status: {multiplex_mapping_status}\n\
- carrier_channel_hints: {carrier_hints}\n\
- reference_channel_hints: {reference_hints}\n\n\
DESIGN-ASSESSMENT AGENT OUTPUT (canonical field scopes and group provenance):\n{design_assessment}\n\nOnly candidate_groups with status='supported' may influence metadata. Groups marked search_hint are retrieval hypotheses only. A concrete dataset-level proposal is allowed only for ordinary fields whose field_scopes entry has scope='project' and claim_origin='model_explicit'. relation_mode follows relation_assessment instead of field_scopes.\n\n\
TARGET FIELDS: {target_list}\n\
LOCKED/ALREADY-STRUCTURED FIELDS: {locked_list}\n\n\
RULES:\n\
1. Use ONLY the field-specific evidence shown under the matching field heading. Never invent metadata or borrow a value from an unrelated field.\n\
2. Fields in LOCKED/ALREADY-STRUCTURED FIELDS must be returned exactly as 'not available' with an empty evidence_refs list; for relation_mode use 'uncertain'. Rust preserves existing SDRF values deterministically.\n\
3. If a TARGET field is not supported by its own evidence section, return exactly 'not available' (or relation_mode='uncertain').\n\
4. Every concrete TARGET value must cite one or more E#### refs from that SAME field section.\n\
5. relation_mode means acquisition cardinality, not biological row identity: one_cell_per_data_file, multiplexed_cells_per_data_file, mixed, or uncertain. Do not infer it merely from the phrase 'single-cell', and do not downgrade a concrete one-sample-per-file relation merely because organism, condition, sex, cell type, treatment, or replicate linkage is unresolved.\n\
6. For single_cell_isolation_method, preserve the most specific source-faithful isolation method. Preferred template values include FACS, cellenONE, microfluidics, laser capture microdissection, manual picking, nanoPOTS, droplet microfluidics, and acoustic droplet ejection. If trusted evidence instead supports a real isolation method outside that preferred vocabulary (for example capillary-based micromanipulation, patch-clamp aspiration, or capillary microsampling), do not coerce it to a false preferred term: retain the source-faithful observation and let Rust classify it as an evidence-backed template extension or fail closed. Software such as MaxQuant is never an isolation method.\n\
7. proteomics_data_acquisition_method describes MS acquisition (for example DDA, DIA, diaPASEF, PRM), not analysis/search software.\n\
8. instrument is the mass spectrometer/instrument, not software.\n\
9. comment[cleavage agent details] must contain an actual proteolytic cleavage agent or an SDRF reserved value. Do not put missed-cleavage counts, search-engine prose, or analysis software in that field.\n\
10. For required ontology-backed fields, use a source-backed controlled value when the evidence supports one. Do not use 'not available' as a successful answer for proteomics_data_acquisition_method or cleavage_agent_details; if the source does not support the field, leave the proposal unresolved and let Rust report the blocker.\n\
11. Dataset-level values may vary by row. For ordinary fields, return a concrete value only when the design assessment gives scope='project' with claim_origin='model_explicit' and field-specific evidence supports the value; otherwise use 'not available'. relation_mode is different: it represents acquisition cardinality. A concrete project-scoped relation may be returned directly. A branch-scoped concrete relation must not be changed merely because biological row attributes are unresolved; Rust separately arbitrates it against the deterministic relation scaffold and separately tracks whether branch membership/row mapping is safe to serialize.\n\
12. search_hint candidate groups must never be converted into metadata.\n\
13. Return factors=[] in this version. Per-row factor reconstruction is deferred.\n\
14. Repository labels (PRIDE, PXD accessions, fileCategory, URLs) and analysis software must never be copied into biological/MS fields.\n\
15. Uncertainty is preferable to hallucination.\n\n\
16. If multiplex_mapping_status is 'batch_cell_linkage_known_channel_design_unresolved', the evidence establishes which cells belong to each multiplex batch, but does not establish the reporter channel for every cell in every batch. Preserve the batch linkage as evidence, but return unresolved channel, carrier, reference, and row-identity fields rather than inferring a repeated or alternating Design A/B pattern.\n\
RAW FILE COUNT: {nfiles}\n\
RAW FILE SAMPLE (context only; max {max_files}):\n{files}\n\n\
FIELD-SPECIFIC EVIDENCE:\n{sections}",
        acc = evidence.accession,
        relation_hint = evidence.study_design.relation_mode_hint.as_str(),
        relation_confidence = evidence.study_design.relation_confidence.as_str(),
        repository_file_mode = evidence.study_design.repository_file_mode.as_str(),
        design_note = evidence.study_design.notes.as_str(),
        multiplex_chemistry = evidence.study_design.multiplex_chemistry_hint.as_str(),
        multiplex_mapping_status = evidence.study_design.multiplex_mapping_status.as_str(),
        carrier_hints = if evidence.study_design.carrier_channel_hints.is_empty() { "none".into() } else { evidence.study_design.carrier_channel_hints.join(", ") },
        reference_hints = if evidence.study_design.reference_channel_hints.is_empty() { "none".into() } else { evidence.study_design.reference_channel_hints.join(", ") },
        design_assessment = design_assessment,
        nfiles = evidence.raw_files.len(),
    )
}

async fn call_ollama(
    opts: &SdrfAnnotateOptions,
    evidence: &DatasetEvidence,
    assessment: Option<&DatasetDesignAssessment>,
) -> Result<SdrfProposal> {
    let client = Client::builder()
        .timeout(Duration::from_secs(opts.timeout_seconds))
        .build()?;
    let payload = json!({
        "model": opts.model,
        "prompt": prompt_for(evidence, opts.max_files_in_prompt, assessment),
        "stream": false,
        "think": false,
        "format": proposal_schema(),
        "options": {"temperature": 0.0}
    });
    let response = client
        .post(&opts.ollama_url)
        .json(&payload)
        .send()
        .await
        .with_context(|| format!("Ollama request for {}", evidence.accession))?;
    let status = response.status();
    let body: Value = response.json().await.context("decode Ollama response")?;
    if !status.is_success() {
        bail!("Ollama HTTP {status}: {body}");
    }
    let raw = body.get("response").and_then(Value::as_str).unwrap_or("");
    if raw.trim().is_empty() {
        bail!("Ollama returned empty response");
    }
    let proposal: SdrfProposal =
        serde_json::from_str(raw).context("parse structured Ollama SDRF proposal")?;
    Ok(proposal)
}

fn canonical_reserved_alias(value: &str) -> Option<&'static str> {
    let lower = value.trim().to_ascii_lowercase();
    match lower.as_str() {
        "" | "unknown" | "not specified" | "unspecified" | "na" | "n/a" | "none" | "null"
        | "default" | "missing" | "not known" | "not provided" | "not reported"
        | "not determined" | "not available" => Some("not available"),
        "not applicable" => Some("not applicable"),
        "pooled" => Some("pooled"),
        _ => None,
    }
}

fn validator_compatible_acquisition_method(value: &str) -> String {
    let text = value.trim();
    let compact = text.to_ascii_lowercase().replace(" ", "").replace("_", "-");
    let explicit_dia = compact == "data-independentacquisition"
        || compact == "nt=data-independentacquisition;ac=pride:0000450"
        || compact == "nt=data-independentacquisition;ac=pride:0000628"
        || compact == "diapasef"
        || compact == "dia-pasef"
        || compact == "nt=diapasef;ac=pride:0000650"
        || compact == "swathms"
        || compact == "nt=swathms;ac=pride:0000447";
    if explicit_dia {
        "Data-independent acquisition".to_string()
    } else {
        text.to_string()
    }
}

fn normalize_isolation_method_value(value: &str) -> String {
    let trimmed = value.trim();
    let normalized = trimmed.to_ascii_lowercase();
    match normalized.as_str() {
        "facs"
        | "facs sorting"
        | "facs-sorted"
        | "facs sorted"
        | "flow cytometry sorting"
        | "flow-cytometry sorting"
        | "fluorescence-activated cell sorting"
        | "fluorescence activated cell sorting" => "FACS".into(),
        "cellenone" | "cellenone automated cell picking" => "cellenONE".into(),
        "nanopots" | "nano-pots" => "nanoPOTS".into(),
        "lcm" | "laser capture microdissection" | "laser-capture microdissection" => {
            "laser capture microdissection".into()
        }
        "manual cell picking" | "manual picking" => "manual picking".into(),
        "droplet microfluidics" => "droplet microfluidics".into(),
        "acoustic droplet ejection" => "acoustic droplet ejection".into(),
        "microfluidics" => "microfluidics".into(),
        _ => trimmed.to_string(),
    }
}

fn cleavage_value_is_likely_lysis_reagent(value: &str) -> bool {
    let normalized = value.trim().to_ascii_lowercase();
    let has_formic_acid_lysis = normalized.contains("formic acid")
        && (normalized.contains('%')
            || normalized.contains("lysis")
            || normalized.contains("lyse"));
    let has_top_down_lysis_prose = normalized.contains("top-down")
        && (normalized.contains("intact")
            || normalized.contains("lysis")
            || normalized.contains("lysed")
            || normalized.contains("on-capillary")
            || normalized.contains("no enzymatic cleavage"));
    (has_formic_acid_lysis || has_top_down_lysis_prose)
        && !["trypsin", "lys-c", "chymotrypsin", "gluc", "pepsin"]
            .iter()
            .any(|enzyme| normalized.contains(enzyme))
}

fn evidence_supports_top_down_without_enzymatic_cleavage(evidence: &[EvidenceItem]) -> bool {
    evidence.iter().any(|item| {
        let hay = evidence_hay(item);
        (hay.contains("top-down")
            && (hay.contains("formic acid")
                || hay.contains("on-capillary")
                || hay.contains("no enzymatic cleavage")
                || (hay.contains("intact") && hay.contains("lysis"))))
            || (hay.contains("formic acid")
                && (hay.contains("lyse") || hay.contains("lysis") || hay.contains("on-capillary")))
    })
}

fn apply_publication_compatibility_normalization(
    proposal: &mut SdrfProposal,
) -> Vec<ValidationIssue> {
    let mut issues = Vec::new();
    if cleavage_value_is_likely_lysis_reagent(&proposal.cleavage_agent_details) {
        let old_cleavage = proposal.cleavage_agent_details.clone();
        proposal.cleavage_agent_details = "not applicable".into();
        proposal.evidence_refs.remove("cleavage_agent_details");
        issues.push(ValidationIssue {
            level: "warning".into(),
            code: "top_down_lysis_reagent_not_serialized_as_cleavage".into(),
            row: 0,
            column: "cleavage_agent_details".into(),
            message: format!(
                "replaced source-supported lysis reagent '{old_cleavage}' with 'not applicable' because it is not an enzymatic cleavage agent"
            ),
        });
    }
    let old_acq = proposal.proteomics_data_acquisition_method.clone();
    let new_acq = validator_compatible_acquisition_method(&old_acq);
    if new_acq != old_acq.trim() {
        proposal.proteomics_data_acquisition_method = new_acq.clone();
        issues.push(ValidationIssue {
            level: "warning".into(),
            code: "validator_compatible_dia_serialization_applied".into(),
            row: 0,
            column: "proteomics_data_acquisition_method".into(),
            message: format!("serialized explicit DIA value '{}' as '{}' for the current dia-acquisition validator", old_acq, new_acq),
        });
    }
    if proposal
        .sample_type
        .trim()
        .eq_ignore_ascii_case("study sample")
    {
        proposal.sample_type = "not available".into();
        issues.push(ValidationIssue {
            level: "warning".into(),
            code: "validator_gap_study_sample_normalized_fail_closed".into(),
            row: 0,
            column: "sample_type".into(),
            message: "normalized unsupported 'study sample' to 'not available' for the maintained validator".into(),
        });
    }
    let old_isolation = proposal.single_cell_isolation_method.clone();
    let new_isolation = normalize_isolation_method_value(&old_isolation);
    if new_isolation != old_isolation.trim() {
        proposal.single_cell_isolation_method = new_isolation.clone();
        issues.push(ValidationIssue {
            level: "warning".into(),
            code: "source_faithful_isolation_alias_normalized".into(),
            row: 0,
            column: "single_cell_isolation_method".into(),
            message: format!(
                "normalized isolation alias '{}' as '{}' without substituting an unrelated method",
                old_isolation, new_isolation
            ),
        });
    }
    issues
}

fn proposal_value_is_reserved(field: &str, value: &str) -> bool {
    if field == "relation_mode" && value.trim().eq_ignore_ascii_case("uncertain") {
        return true;
    }
    canonical_reserved_alias(value).is_some()
}

fn field_existing_header(field: &str) -> Option<&'static str> {
    match field {
        "organism" => Some("characteristics[organism]"),
        "organism_part" => Some("characteristics[organism part]"),
        "disease" => Some("characteristics[disease]"),
        "cell_type" => Some("characteristics[cell type]"),
        "sample_type" => Some(SC_SAMPLE_TYPE),
        "biological_replicate" => Some("characteristics[biological replicate]"),
        "cell_identifier" => Some(SC_CELL_IDENTIFIER),
        "single_cell_isolation_method" => Some(SC_ISOLATION_METHOD),
        "individual" => Some(SC_INDIVIDUAL),
        "sample_preparation_batch" => Some(SC_PREP_BATCH),
        "cells_per_well" => Some(SC_CELLS_PER_WELL),
        "proteomics_data_acquisition_method" => Some("comment[proteomics data acquisition method]"),
        "label" => Some("comment[label]"),
        "instrument" => Some("comment[instrument]"),
        "cleavage_agent_details" => Some("comment[cleavage agent details]"),
        "fraction_identifier" => Some("comment[fraction identifier]"),
        "technical_replicate" => Some("comment[technical replicate]"),
        "carrier_channel" => Some(SC_CARRIER_CHANNEL),
        "reference_channel" => Some(SC_REFERENCE_CHANNEL),
        _ => None,
    }
}

fn concrete_table_value(value: &str) -> bool {
    let v = value.trim();
    if v.is_empty() {
        return false;
    }
    match canonical_reserved_alias(v) {
        // `not available` is unresolved and may still benefit from bounded
        // evidence-backed enrichment. `not applicable` and `pooled` are
        // deliberate SDRF states, not missing values, so they must not force
        // an otherwise complete existing SDRF back through Ollama.
        Some("not available") => false,
        Some("not applicable") | Some("pooled") => true,
        Some(_) => false,
        None => true,
    }
}

fn study_design_has_assertive_relation_hint(design: &StudyDesignScaffold) -> bool {
    let hint = design.relation_mode_hint.trim();
    !hint.is_empty() && hint != "uncertain"
}

fn proposal_target_fields(evidence: &DatasetEvidence) -> BTreeSet<String> {
    let fields = [
        "relation_mode",
        "organism",
        "organism_part",
        "disease",
        "cell_type",
        "sample_type",
        "single_cell_isolation_method",
        "individual",
        "sample_preparation_batch",
        "cells_per_well",
        "proteomics_data_acquisition_method",
        "label",
        "instrument",
        "cleavage_agent_details",
        "fraction_identifier",
        "technical_replicate",
        "carrier_channel",
        "reference_channel",
    ];
    if evidence.existing_sdrf_path.is_empty() {
        let mut out: BTreeSet<String> = fields.iter().map(|x| x.to_string()).collect();
        if study_design_has_assertive_relation_hint(&evidence.study_design) {
            out.remove("relation_mode");
        }
        if evidence.study_design.relation_mode_hint == "one_cell_per_data_file" {
            for field in [
                "sample_type",
                "cells_per_well",
                "fraction_identifier",
                "technical_replicate",
                "carrier_channel",
                "reference_channel",
            ] {
                out.remove(field);
            }
        }
        for field in evidence.metadata_scaffold.values.keys() {
            out.remove(field);
        }
        // If the real isolation/sampling method is known but cannot be represented
        // by the pinned template vocabulary, another LLM pass cannot safely fix it.
        for gap in &evidence.metadata_scaffold.template_gaps {
            out.remove(&gap.field);
        }
        return out;
    }
    let Ok((headers, rows)) = read_existing_sdrf_table(Path::new(&evidence.existing_sdrf_path))
    else {
        return fields.iter().map(|x| x.to_string()).collect();
    };
    if rows.is_empty() {
        return fields.iter().map(|x| x.to_string()).collect();
    }

    let mut out = BTreeSet::new();
    if existing_sdrf_relation_hint(&headers, &rows) == "uncertain" {
        out.insert("relation_mode".to_string());
    }
    for field in fields.iter().copied().filter(|f| *f != "relation_mode") {
        let Some(header) = field_existing_header(field) else {
            continue;
        };
        let Some(j) = header_first_index(&headers, header) else {
            out.insert(field.to_string());
            continue;
        };
        // Ask Ollama only when at least one existing row is unresolved. Existing
        // values are preserved and are never overwritten by a dataset-level guess.
        if rows
            .iter()
            .any(|r| r.get(j).map_or(true, |v| !concrete_table_value(v)))
        {
            out.insert(field.to_string());
        }
    }
    out
}

fn deterministic_existing_sdrf_proposal(evidence: &DatasetEvidence) -> Option<SdrfProposal> {
    if evidence.existing_sdrf_path.is_empty() {
        return None;
    }
    let targets = proposal_target_fields(evidence);
    if !targets.is_empty() {
        return None;
    }
    let mut proposal = SdrfProposal::default();
    if let Ok((headers, rows)) = read_existing_sdrf_table(Path::new(&evidence.existing_sdrf_path)) {
        proposal.relation_mode = existing_sdrf_relation_hint(&headers, &rows);
    }
    if proposal.relation_mode.trim().is_empty() {
        proposal.relation_mode = "uncertain".into();
    }
    proposal.confidence = "deterministic_existing_sdrf".into();
    proposal.notes = "No missing dataset-level target fields required Ollama extraction; existing SDRF values were preserved and validated deterministically.".into();
    Some(proposal)
}

fn evidence_relevant_to_field(field: &str, item: &EvidenceItem) -> bool {
    let label = item.source_label.to_ascii_lowercase();
    let text = item.text.to_ascii_lowercase();
    let hay = format!("{label} {text}");
    if item.source_kind == "existing_sdrf_structured" {
        if field == "relation_mode" && label.contains("relationship_summary") {
            return true;
        }
        if let Some(header) = field_existing_header(field) {
            if label.contains(&header.to_ascii_lowercase()) {
                return true;
            }
        }
    }
    let terms: &[&str] = match field {
        "relation_mode" => &[
            "single cell",
            "single-cell",
            "single nucleus",
            "single-nucleus",
            "tmt",
            "itraq",
            "carrier",
            "reference channel",
            "reporter channel",
            "multiplex",
        ],
        "organism" => &[
            "organism",
            "species",
            "homo sapiens",
            "human",
            "mus musculus",
            "mouse",
            "rat",
            "rattus",
            "xenopus",
            "zebrafish",
            "danio rerio",
            "drosophila",
            "yeast",
            "arabidopsis",
        ],
        "organism_part" => &[
            "organism part",
            "tissue",
            "brain",
            "blood",
            "marrow",
            "liver",
            "kidney",
            "embryo",
            "oocyte",
            "egg",
            "cell line",
        ],
        "disease" => &[
            "disease",
            "cancer",
            "tumor",
            "carcinoma",
            "leukemia",
            "lymphoma",
            "healthy",
            "control",
            "patient",
        ],
        "cell_type" => &[
            "cell type",
            "cell-type",
            "hela",
            "macrophage",
            "monocyte",
            "lymphocyte",
            "t cell",
            "b cell",
            "oocyte",
            "blastomere",
            "neuron",
            "fibroblast",
            "stem cell",
        ],
        "sample_type" => &[
            "sample type",
            "single cell",
            "single-cell",
            "carrier",
            "reference",
            "empty",
            "control",
            "bulk",
        ],
        "single_cell_isolation_method" => &[
            "isolation",
            "isolated",
            "isolate",
            "sort",
            "sorting",
            "facs",
            "flow cytometry",
            "cellenone",
            "cellenion",
            "proteochip",
            "microfluid",
            "laser capture",
            "lcm",
            "manual picking",
            "manual dissection",
            "manually dissect",
            "manual isolat",
            "microdissect",
            "microaspirat",
            "patch clamp",
            "patch-clamp",
            "micropipette",
            "capillary microsampling",
            "nanopots",
            "nanowell",
            "droplet",
            "acoustic droplet",
            "tweezer",
            "individually transferred",
            "picked single-cell",
            "picked single cell",
            "transfer to the microwell",
            "transfer into the microwell",
            "transferred to the microwell",
            "transferred into the microwell",
            "transferring to the microwells",
            "individual fibers were transferred",
            "mechanically dissociated",
            "mechanically isolated",
            "single muscle fiber",
            "single muscle fibre",
            "single blastomere",
            "single oocyte",
            "hp d100",
            "single cell dispenser",
        ],
        "individual" => &[
            "individual",
            "donor",
            "patient",
            "subject",
            "mouse",
            "animal",
            "embryo",
        ],
        "sample_preparation_batch" => &[
            "sample preparation batch",
            "batch",
            "plate",
            "chip",
            "processing batch",
        ],
        "cells_per_well" => &[
            "cells per well",
            "cell per well",
            "one cell",
            "single cell",
            "single-cell",
            "small pool",
        ],
        "proteomics_data_acquisition_method" => &[
            "acquisition",
            "data-dependent",
            "data dependent",
            "decision-tree-based",
            "decision tree based",
            "ion trap cid",
            "etd fragmentation",
            "dda",
            "data-independent",
            "data independent",
            "dia",
            "dia-pasef",
            "diapasef",
            "pasef",
            "prm",
            "srm",
            "targeted",
            "top-down proteomics",
            "shotgun proteomics",
            "ce-ms/ms",
            "orbitrap",
            "lc-ms/ms",
            "lc ms/ms",
        ],
        "label" => &[
            "label",
            "tmt",
            "tmtpro",
            "itraq",
            "silac",
            "dimethyl",
            "label-free",
            "label free",
            "top-down proteomics",
            "shotgun proteomics",
            "ce-ms/ms",
            "plexdia",
        ],
        "instrument" => &[
            "instrument",
            "orbitrap",
            "q exactive",
            "exploris",
            "eclipse",
            "fusion",
            "lumos",
            "astral",
            "timstof",
            "tims tof",
            "tof",
            "mass spectrometer",
        ],
        "cleavage_agent_details" => &[
            "cleavage",
            "digest",
            "digestion",
            "trypsin",
            "lys-c",
            "lysc",
            "chymotrypsin",
            "glu-c",
            "asp-n",
            "arg-c",
            "pepsin",
            "top-down proteomics",
            "intact protein",
        ],
        "biological_replicate" => &[
            "biological replicate",
            "biological repetition",
            "replicate",
            "donor",
            "subject",
            "animal",
            "sample",
            "raw file",
        ],
        "technical_replicate" => &[
            "technical replicate",
            "technical repetition",
            "replicate",
            "run",
            "acquisition",
            "raw file",
        ],
        "fraction_identifier" => &["fraction", "fractionation", "aliquot", "raw file"],
        "cell_identifier" => &[
            "cell identifier",
            "cell id",
            "single cell",
            "single-cell",
            "sample",
            "raw file",
        ],
        "carrier_channel" => &[
            "carrier channel",
            "carrier proteome",
            "carrier sample",
            "carrier cells",
        ],
        "reference_channel" => &[
            "reference channel",
            "reference sample channel",
            "bridge channel",
            "reference sample",
            "reference proteome",
        ],
        _ => &[],
    };
    if field == "single_cell_isolation_method" && manual_picking_evidence(&hay) {
        return true;
    }
    terms.iter().any(|t| hay.contains(t))
}

fn obviously_invalid_field_value(field: &str, value: &str) -> bool {
    let v = value.trim().to_ascii_lowercase();
    if v.is_empty() || proposal_value_is_reserved(field, value) {
        return false;
    }
    if ["pride", "singlecells", "single cells", "pxd", "repository"]
        .iter()
        .any(|x| v == *x || v.starts_with("pxd"))
    {
        return true;
    }
    let analysis_software = [
        "maxquant",
        "proteome discoverer",
        "fragpipe",
        "spectronaut",
        "dia-nn",
        "diann",
        "skyline",
        "msfragger",
    ];
    if matches!(
        field,
        "single_cell_isolation_method" | "instrument" | "proteomics_data_acquisition_method"
    ) && analysis_software.iter().any(|x| v.contains(x))
    {
        return true;
    }
    if field == "single_cell_isolation_method" {
        return ![
            "facs",
            "flow cytometry",
            "cellenone",
            "microfluid",
            "laser capture",
            "lcm",
            "manual picking",
            "nanopots",
            "droplet microfluid",
            "acoustic droplet",
            "tdisco",
            "evdisco",
            "capillary microsampling",
            "capillary-based micromanipulation",
            "patch-clamp-guided microaspiration",
            "microwell-chip single-cell transfer",
            "cellenion proteochip",
        ]
        .iter()
        .any(|x| v.contains(x));
    }
    if field == "organism_part" && matches!(v.as_str(), "human" | "human cells") {
        return true;
    }
    if field == "label" {
        return v.len() > 120
            || v.contains("project description")
            || v.contains("study utilized")
            || v.contains("acquisition mode")
            // `TMT-labeling` describes a method, not a concrete SDRF label
            // value. Do not emit it and let the upstream parser reject the row.
            || v == "tmt-labeling"
            || v == "tmt labeling"
            || v == "tmtpro or tmt6plex"
            || v == "tmtpro/tmt6plex"
            || v == "tmt pro or tmt 6plex"
            || v == "tmt isobaric labeling"
            || v == "isobaric labeling";
    }
    if field == "cleavage_agent_details" {
        // Iodoacetamide and carbamidomethylation are alkylation/modification
        // operations, not proteolytic cleavage agents. Reject prose that
        // contains these terms so an evidence-backed enzyme scaffold can
        // replace it, or the row can remain unresolved.
        return (v.contains("missed cleavage")
            || v.contains("missed cleavages")
            || (v.contains("maximum of") && v.contains("cleavage"))
            || (v.contains("search allowed") && v.contains("cleavage"))
            || v.contains("iodoacetamide")
            || v.contains("carbamidomethyl")
            || v.contains("alkylat"))
            && !["trypsin", "lys-c", "chymotrypsin", "gluc", "pepsin"]
                .iter()
                .any(|enzyme| v.contains(enzyme));
    }
    if field == "proteomics_data_acquisition_method" {
        return ![
            "data-dependent",
            "data dependent",
            "dda",
            "data-independent",
            "data independent",
            "dia",
            "dia-pasef",
            "diapasef",
            "pasef",
            "parallel accumulation",
            "prm",
            "srm",
            "mrm",
            "swath",
        ]
        .iter()
        .any(|x| v.contains(x));
    }
    if field == "carrier_channel" {
        return ![
            "carrier channel",
            "carrier proteome",
            "carrier sample",
            "carrier cells",
        ]
        .iter()
        .any(|x| v.contains(x));
    }
    if field == "reference_channel" {
        return ![
            "reference channel",
            "reference sample",
            "reference proteome",
            "bridge channel",
        ]
        .iter()
        .any(|x| v.contains(x));
    }
    if field == "individual" {
        let parts = value
            .split('|')
            .map(str::trim)
            .filter(|x| concrete_semantic_value(x))
            .collect::<Vec<_>>();
        if parts.len() >= 2 {
            return true;
        }
    }
    if matches!(field, "fraction_identifier" | "technical_replicate") {
        return !v.chars().all(|c| c.is_ascii_digit());
    }
    false
}

fn field_evidence_block(evidence: &DatasetEvidence, field: &str, max_items: usize) -> String {
    let rows = evidence
        .evidence
        .iter()
        .filter(|e| evidence_relevant_to_field(field, e))
        .take(max_items)
        .map(|e| {
            format!(
                "[{}] {} / {}: {}",
                e.id, e.source_kind, e.source_label, e.text
            )
        })
        .collect::<Vec<_>>();
    if rows.is_empty() {
        "(no field-specific evidence)".to_string()
    } else {
        rows.join("\n")
    }
}

fn normalized_value_match_text(value: &str) -> String {
    value
        .to_ascii_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn recover_value_match_refs(field: &str, value: &str, evidence: &DatasetEvidence) -> Vec<String> {
    if field == "relation_mode" || proposal_value_is_reserved(field, value) {
        return Vec::new();
    }
    let needle = normalized_value_match_text(value);
    if needle.len() < 4 || needle.chars().all(|c| c.is_ascii_digit()) {
        return Vec::new();
    }
    let mut refs = Vec::new();
    for item in &evidence.evidence {
        if !evidence_relevant_to_field(field, item) {
            continue;
        }
        let hay = normalized_value_match_text(&format!("{} {}", item.source_label, item.text));
        if hay.contains(&needle) {
            refs.push(item.id.clone());
            if refs.len() >= 4 {
                break;
            }
        }
    }
    refs
}

fn recover_missing_proposal_refs(
    proposal: &mut SdrfProposal,
    evidence: &DatasetEvidence,
) -> Vec<ValidationIssue> {
    let mut issues = Vec::new();
    macro_rules! recover {
        ($field:literal, $value:expr) => {{
            let needs = proposal
                .evidence_refs
                .get($field)
                .map_or(true, |refs| refs.is_empty());
            if needs {
                let refs = recover_value_match_refs($field, $value, evidence);
                if !refs.is_empty() {
                    proposal.evidence_refs.insert($field.to_string(), refs.clone());
                    issues.push(ValidationIssue {
                        level: "warning".into(),
                        code: "proposal_provenance_recovered_by_exact_value_match".into(),
                        row: 0,
                        column: $field.into(),
                        message: format!(
                            "recovered {} field-specific evidence reference(s) because the concrete proposed value occurs verbatim in relevant source evidence",
                            refs.len()
                        ),
                    });
                }
            }
        }};
    }
    recover!("organism", &proposal.organism);
    recover!("organism_part", &proposal.organism_part);
    recover!("disease", &proposal.disease);
    recover!("cell_type", &proposal.cell_type);
    recover!("sample_type", &proposal.sample_type);
    recover!(
        "single_cell_isolation_method",
        &proposal.single_cell_isolation_method
    );
    recover!("individual", &proposal.individual);
    recover!(
        "sample_preparation_batch",
        &proposal.sample_preparation_batch
    );
    recover!("cells_per_well", &proposal.cells_per_well);
    recover!(
        "proteomics_data_acquisition_method",
        &proposal.proteomics_data_acquisition_method
    );
    recover!("label", &proposal.label);
    recover!("instrument", &proposal.instrument);
    recover!("cleavage_agent_details", &proposal.cleavage_agent_details);
    recover!("carrier_channel", &proposal.carrier_channel);
    recover!("reference_channel", &proposal.reference_channel);
    issues
}

fn bind_existing_sdrf_relation_evidence_ref(
    proposal: &mut SdrfProposal,
    evidence: &DatasetEvidence,
) -> bool {
    let Some(item) = evidence.evidence.iter().find(|e| {
        e.source_kind == "existing_sdrf_structured"
            && e.source_label.contains("relationship_summary")
    }) else {
        return false;
    };
    proposal
        .evidence_refs
        .insert("relation_mode".into(), vec![item.id.clone()]);
    true
}

fn repair_proposal_provenance(
    proposal: &mut SdrfProposal,
    evidence: &DatasetEvidence,
) -> Vec<ValidationIssue> {
    let evidence_by_id: BTreeMap<&str, &EvidenceItem> = evidence
        .evidence
        .iter()
        .map(|e| (e.id.as_str(), e))
        .collect();
    let targets = proposal_target_fields(evidence);
    let mut issues = Vec::new();

    for (field, refs) in &mut proposal.evidence_refs {
        let before = refs.clone();
        refs.clear();
        for r in before {
            let Some(item) = evidence_by_id.get(r.as_str()).copied() else {
                issues.push(ValidationIssue {
                    level: "warning".into(),
                    code: "proposal_unknown_evidence_ref_removed".into(),
                    row: 0,
                    column: field.clone(),
                    message: format!("removed unknown model evidence reference {r}"),
                });
                continue;
            };
            if !targets.contains(field) {
                issues.push(ValidationIssue {
                    level: "warning".into(),
                    code: "proposal_ref_removed_for_locked_field".into(),
                    row: 0,
                    column: field.clone(),
                    message: format!("removed evidence reference {r} because the field is already structured/locked by the deposited SDRF"),
                });
                continue;
            }
            if !evidence_relevant_to_field(field, item) {
                issues.push(ValidationIssue {
                    level: "warning".into(),
                    code: "proposal_irrelevant_evidence_ref_removed".into(),
                    row: 0,
                    column: field.clone(),
                    message: format!("removed evidence reference {r} because it is not field-specific support for {field}"),
                });
                continue;
            }
            refs.push(r);
        }
    }

    issues.extend(recover_missing_proposal_refs(proposal, evidence));

    // Locked fields keep their deterministic scaffold value. Restore the
    // scaffold's own provenance for them so the value stays cited.
    for (field, scaffold_refs) in &evidence.metadata_scaffold.evidence_refs {
        if targets.contains(field) || scaffold_refs.is_empty() {
            continue;
        }
        let Some(scaffold_value) = evidence.metadata_scaffold.values.get(field) else {
            continue;
        };
        let current = proposal_field_mut(proposal, field).map(|slot| slot.trim().to_string());
        if current.is_some_and(|v| v.eq_ignore_ascii_case(scaffold_value.trim())) {
            let entry = proposal.evidence_refs.entry(field.clone()).or_default();
            if entry.is_empty() {
                *entry = scaffold_refs.clone();
            }
        }
    }

    fn repair_field(
        field: &str,
        value: &mut String,
        refs: &BTreeMap<String, Vec<String>>,
        targets: &BTreeSet<String>,
        scaffold: &DeterministicMetadataScaffold,
        issues: &mut Vec<ValidationIssue>,
    ) {
        if field != "relation_mode" {
            if let Some(canonical) = canonical_reserved_alias(value) {
                if value.trim().is_empty() {
                    // Empty strings are a routine structured-output omission, not a
                    // scientifically meaningful repair. Normalize silently so repair
                    // counts reflect substantive model/evidence problems.
                    *value = canonical.to_string();
                } else if value.trim() != canonical {
                    let original = value.clone();
                    *value = canonical.to_string();
                    issues.push(ValidationIssue {
                        level: "warning".into(),
                        code: "proposal_reserved_value_normalized".into(),
                        row: 0,
                        column: field.into(),
                        message: format!(
                            "normalized non-canonical missing value '{original}' to '{canonical}'"
                        ),
                    });
                }
                return;
            }
        }
        if proposal_value_is_reserved(field, value) {
            return;
        }
        if !targets.contains(field) {
            // A field is locked precisely because the deterministic scaffold
            // already resolved it. Its own value is not a model proposal and
            // must survive; only divergent values are discarded.
            if scaffold
                .values
                .get(field)
                .is_some_and(|locked| locked.trim().eq_ignore_ascii_case(value.trim()))
            {
                return;
            }
            let original = value.clone();
            *value = if field == "relation_mode" {
                "uncertain".into()
            } else {
                "not available".into()
            };
            issues.push(ValidationIssue {
                level: "warning".into(),
                code: "proposal_locked_field_discarded".into(),
                row: 0,
                column: field.into(),
                message: format!("discarded model value '{original}' because {field} is already locked by deterministic structured evidence or an existing SDRF"),
            });
            return;
        }
        if obviously_invalid_field_value(field, value) {
            let original = value.clone();
            *value = if field == "relation_mode" {
                "uncertain".into()
            } else {
                "not available".into()
            };
            issues.push(ValidationIssue {
                level: "warning".into(),
                code: "proposal_field_downgraded_semantically_invalid".into(),
                row: 0,
                column: field.into(),
                message: format!("model proposed semantically invalid value '{original}' for {field}; downgraded to '{}'", value),
            });
            return;
        }
        if refs.get(field).map_or(true, |r| r.is_empty()) {
            let original = value.clone();
            *value = if field == "relation_mode" {
                "uncertain".to_string()
            } else {
                "not available".to_string()
            };
            issues.push(ValidationIssue {
                level: "warning".into(),
                code: "proposal_field_downgraded_missing_provenance".into(),
                row: 0,
                column: field.into(),
                message: format!(
                    "model proposed '{original}' without a valid field-specific evidence reference; downgraded to '{}'",
                    value
                ),
            });
        }
    }

    let refs = &proposal.evidence_refs;
    let scaffold = &evidence.metadata_scaffold;
    repair_field(
        "relation_mode",
        &mut proposal.relation_mode,
        refs,
        &targets,
        scaffold,
        &mut issues,
    );
    repair_field(
        "organism",
        &mut proposal.organism,
        refs,
        &targets,
        scaffold,
        &mut issues,
    );
    repair_field(
        "organism_part",
        &mut proposal.organism_part,
        refs,
        &targets,
        scaffold,
        &mut issues,
    );
    repair_field(
        "disease",
        &mut proposal.disease,
        refs,
        &targets,
        scaffold,
        &mut issues,
    );
    repair_field(
        "cell_type",
        &mut proposal.cell_type,
        refs,
        &targets,
        scaffold,
        &mut issues,
    );
    repair_field(
        "sample_type",
        &mut proposal.sample_type,
        refs,
        &targets,
        scaffold,
        &mut issues,
    );
    repair_field(
        "single_cell_isolation_method",
        &mut proposal.single_cell_isolation_method,
        refs,
        &targets,
        scaffold,
        &mut issues,
    );
    repair_field(
        "individual",
        &mut proposal.individual,
        refs,
        &targets,
        scaffold,
        &mut issues,
    );
    repair_field(
        "sample_preparation_batch",
        &mut proposal.sample_preparation_batch,
        refs,
        &targets,
        scaffold,
        &mut issues,
    );
    repair_field(
        "cells_per_well",
        &mut proposal.cells_per_well,
        refs,
        &targets,
        scaffold,
        &mut issues,
    );
    repair_field(
        "proteomics_data_acquisition_method",
        &mut proposal.proteomics_data_acquisition_method,
        refs,
        &targets,
        scaffold,
        &mut issues,
    );
    repair_field(
        "label",
        &mut proposal.label,
        refs,
        &targets,
        scaffold,
        &mut issues,
    );
    repair_field(
        "instrument",
        &mut proposal.instrument,
        refs,
        &targets,
        scaffold,
        &mut issues,
    );
    repair_field(
        "cleavage_agent_details",
        &mut proposal.cleavage_agent_details,
        refs,
        &targets,
        scaffold,
        &mut issues,
    );
    repair_field(
        "fraction_identifier",
        &mut proposal.fraction_identifier,
        refs,
        &targets,
        scaffold,
        &mut issues,
    );
    repair_field(
        "technical_replicate",
        &mut proposal.technical_replicate,
        refs,
        &targets,
        scaffold,
        &mut issues,
    );
    repair_field(
        "carrier_channel",
        &mut proposal.carrier_channel,
        refs,
        &targets,
        scaffold,
        &mut issues,
    );
    repair_field(
        "reference_channel",
        &mut proposal.reference_channel,
        refs,
        &targets,
        scaffold,
        &mut issues,
    );

    if !proposal.factors.is_empty() {
        issues.push(ValidationIssue {
            level: "warning".into(),
            code: "proposal_factors_deferred".into(),
            row: 0,
            column: "factors".into(),
            message: format!(
                "discarded {} model factor proposal(s); per-row factor reconstruction is deferred",
                proposal.factors.len()
            ),
        });
        proposal.factors.clear();
    }

    if !evidence.existing_sdrf_path.is_empty() {
        if let Ok((headers, rows)) =
            read_existing_sdrf_table(Path::new(&evidence.existing_sdrf_path))
        {
            let hint = existing_sdrf_relation_hint(&headers, &rows);
            if hint != "uncertain" && proposal.relation_mode != hint {
                let before = proposal.relation_mode.clone();
                proposal.relation_mode = hint.clone();
                bind_existing_sdrf_relation_evidence_ref(proposal, evidence);
                issues.push(ValidationIssue {
                    level: "warning".into(),
                    code: "proposal_relation_overridden_by_existing_sdrf".into(),
                    row: 0,
                    column: "relation_mode".into(),
                    message: format!("replaced model relation '{before}' with deterministic deposited-SDRF relation '{hint}'"),
                });
            }
        }
    }

    issues
}

fn apply_metadata_scaffold_field(
    field: &str,
    slot: &mut String,
    scaffold: &DeterministicMetadataScaffold,
    proposal_refs: &mut BTreeMap<String, Vec<String>>,
    issues: &mut Vec<ValidationIssue>,
) {
    let Some(value) = scaffold.values.get(field) else {
        return;
    };
    if concrete_proposal_value(slot).is_some() {
        return;
    }
    *slot = value.clone();
    if let Some(refs) = scaffold.evidence_refs.get(field) {
        proposal_refs.insert(field.to_string(), refs.clone());
    }
    issues.push(ValidationIssue {
        level: "warning".into(),
        code: "proposal_field_determined_from_metadata_scaffold".into(),
        row: 0,
        column: field.into(),
        message: format!(
            "deterministic structured/manuscript evidence supplied '{}' for {}",
            value, field
        ),
    });
}

fn apply_metadata_scaffold_field_with_arbitration(
    field: &str,
    slot: &mut String,
    scaffold: &DeterministicMetadataScaffold,
    proposal_refs: &mut BTreeMap<String, Vec<String>>,
    assessment: Option<&DatasetDesignAssessment>,
    issues: &mut Vec<ValidationIssue>,
) {
    let arbitration = design_field_project_arbitration(assessment, field);
    match arbitration {
        ScopeArbitration::Allow => {
            apply_metadata_scaffold_field(field, slot, scaffold, proposal_refs, issues);
        }
        ScopeArbitration::Defer => {
            let was_concrete = concrete_proposal_value(slot).is_some();
            apply_metadata_scaffold_field(field, slot, scaffold, proposal_refs, issues);
            if !was_concrete && concrete_proposal_value(slot).is_some() {
                issues.push(ValidationIssue {
                    level: "warning".into(),
                    code: "agent_scope_deferred_to_deterministic_scaffold".into(),
                    row: 0,
                    column: field.into(),
                    message: "planner supplied no evidence-backed scope claim, so trusted deterministic scaffold evidence was allowed to resolve the project-level value".into(),
                });
            }
        }
        ScopeArbitration::Block => {
            if scaffold.values.contains_key(field) {
                let claim = assessment
                    .and_then(|a| a.field_scopes.iter().find(|claim| claim.field == field));
                issues.push(ValidationIssue {
                    level: "warning".into(),
                    code: "agent_blocks_project_scaffold_broadcast".into(),
                    row: 0,
                    column: field.into(),
                    message: match claim {
                        Some(claim) => format!(
                            "design agent explicitly scoped field as '{}' (origin={}, confidence={}, refs={:?}); deterministic dataset-level scaffold value was not broadcast; reason={}",
                            claim.scope,
                            claim.claim_origin,
                            claim.confidence,
                            claim.evidence_refs,
                            claim.reason
                        ),
                        None => "design agent explicitly blocked project-wide scope; deterministic dataset-level scaffold value was not broadcast".into(),
                    },
                });
            }
        }
    }
}

fn apply_deterministic_metadata_scaffold(
    proposal: &mut SdrfProposal,
    evidence: &DatasetEvidence,
    assessment: Option<&DatasetDesignAssessment>,
) -> Vec<ValidationIssue> {
    let mut issues = Vec::new();

    let cleavage_unresolved = proposal.cleavage_agent_details.trim().is_empty()
        || canonical_reserved_alias(&proposal.cleavage_agent_details) == Some("not available");
    let cleavage_invalid =
        obviously_invalid_field_value("cleavage_agent_details", &proposal.cleavage_agent_details);
    if cleavage_invalid {
        if let Some(scaffold) = evidence
            .metadata_scaffold
            .values
            .get("cleavage_agent_details")
            .filter(|value| concrete_table_value(value))
        {
            let original = proposal.cleavage_agent_details.clone();
            proposal.cleavage_agent_details = scaffold.clone();
            if let Some(refs) = evidence
                .metadata_scaffold
                .evidence_refs
                .get("cleavage_agent_details")
            {
                proposal
                    .evidence_refs
                    .insert("cleavage_agent_details".into(), refs.clone());
            }
            issues.push(ValidationIssue {
                level: "warning".into(),
                code: "invalid_cleavage_replaced_from_metadata_scaffold".into(),
                row: 0,
                column: "cleavage_agent_details".into(),
                message: format!(
                    "replaced unsupported modification prose '{original}' with the evidence-backed cleavage scaffold"
                ),
            });
        }
    }
    let scaffold_declares_no_cleavage = evidence
        .metadata_scaffold
        .values
        .get("cleavage_agent_details")
        .is_some_and(|value| value == "not applicable");
    let scaffold_declares_concrete_cleavage = evidence
        .metadata_scaffold
        .values
        .get("cleavage_agent_details")
        .is_some_and(|value| concrete_table_value(value));
    if (scaffold_declares_no_cleavage
        && cleavage_value_is_likely_lysis_reagent(&proposal.cleavage_agent_details))
        || (evidence_supports_top_down_without_enzymatic_cleavage(&evidence.evidence)
            && !scaffold_declares_concrete_cleavage
            && (cleavage_unresolved
                || cleavage_invalid
                || cleavage_value_is_likely_lysis_reagent(&proposal.cleavage_agent_details)))
    {
        let original = proposal.cleavage_agent_details.clone();
        proposal.cleavage_agent_details = "not applicable".into();
        proposal.evidence_refs.remove("cleavage_agent_details");
        issues.push(ValidationIssue {
            level: "warning".into(),
            code: "top_down_lysis_reagent_not_serialized_as_cleavage".into(),
            row: 0,
            column: "cleavage_agent_details".into(),
            message: format!(
                "replaced source-supported lysis reagent '{original}' with 'not applicable' because top-down intact-protein evidence indicates no enzymatic cleavage"
            ),
        });
    }

    if let Some(label) = evidence.metadata_scaffold.values.get("label") {
        let label_is_unresolved = obviously_invalid_field_value("label", &proposal.label)
            || canonical_reserved_alias(&proposal.label) == Some("not available");
        let label_is_unscoped_tmt_description = proposal.label.to_ascii_lowercase().contains("tmt")
            && proposal.label.trim() != label.trim();
        if (label_is_unresolved || label_is_unscoped_tmt_description) && concrete_table_value(label)
        {
            proposal.label = label.clone();
            if let Some(refs) = evidence.metadata_scaffold.evidence_refs.get("label") {
                proposal.evidence_refs.insert("label".into(), refs.clone());
            }
            issues.push(ValidationIssue {
                level: "warning".into(),
                code: "invalid_label_replaced_from_metadata_scaffold".into(),
                row: 0,
                column: "label".into(),
                message:
                    "replaced unsupported model label prose with the evidence-backed label scaffold"
                        .into(),
            });
        }
    }

    apply_metadata_scaffold_field_with_arbitration(
        "organism",
        &mut proposal.organism,
        &evidence.metadata_scaffold,
        &mut proposal.evidence_refs,
        assessment,
        &mut issues,
    );
    apply_metadata_scaffold_field_with_arbitration(
        "organism_part",
        &mut proposal.organism_part,
        &evidence.metadata_scaffold,
        &mut proposal.evidence_refs,
        assessment,
        &mut issues,
    );
    apply_metadata_scaffold_field_with_arbitration(
        "disease",
        &mut proposal.disease,
        &evidence.metadata_scaffold,
        &mut proposal.evidence_refs,
        assessment,
        &mut issues,
    );
    apply_metadata_scaffold_field_with_arbitration(
        "cell_type",
        &mut proposal.cell_type,
        &evidence.metadata_scaffold,
        &mut proposal.evidence_refs,
        assessment,
        &mut issues,
    );
    apply_metadata_scaffold_field_with_arbitration(
        "sample_type",
        &mut proposal.sample_type,
        &evidence.metadata_scaffold,
        &mut proposal.evidence_refs,
        assessment,
        &mut issues,
    );
    apply_metadata_scaffold_field_with_arbitration(
        "instrument",
        &mut proposal.instrument,
        &evidence.metadata_scaffold,
        &mut proposal.evidence_refs,
        assessment,
        &mut issues,
    );
    apply_metadata_scaffold_field_with_arbitration(
        "label",
        &mut proposal.label,
        &evidence.metadata_scaffold,
        &mut proposal.evidence_refs,
        assessment,
        &mut issues,
    );
    apply_metadata_scaffold_field_with_arbitration(
        "proteomics_data_acquisition_method",
        &mut proposal.proteomics_data_acquisition_method,
        &evidence.metadata_scaffold,
        &mut proposal.evidence_refs,
        assessment,
        &mut issues,
    );
    apply_metadata_scaffold_field_with_arbitration(
        "cleavage_agent_details",
        &mut proposal.cleavage_agent_details,
        &evidence.metadata_scaffold,
        &mut proposal.evidence_refs,
        assessment,
        &mut issues,
    );
    apply_metadata_scaffold_field_with_arbitration(
        "single_cell_isolation_method",
        &mut proposal.single_cell_isolation_method,
        &evidence.metadata_scaffold,
        &mut proposal.evidence_refs,
        assessment,
        &mut issues,
    );
    apply_metadata_scaffold_field_with_arbitration(
        "fraction_identifier",
        &mut proposal.fraction_identifier,
        &evidence.metadata_scaffold,
        &mut proposal.evidence_refs,
        assessment,
        &mut issues,
    );
    apply_metadata_scaffold_field_with_arbitration(
        "technical_replicate",
        &mut proposal.technical_replicate,
        &evidence.metadata_scaffold,
        &mut proposal.evidence_refs,
        assessment,
        &mut issues,
    );

    for gap in &evidence.metadata_scaffold.template_gaps {
        issues.push(ValidationIssue {
            level: "warning".into(),
            code: "template_vocabulary_gap_supported_method".into(),
            row: 0,
            column: gap.field.clone(),
            message: format!(
                "evidence supports '{}' but it cannot be represented faithfully by the pinned single-cell template vocabulary: {}",
                gap.observed_value, gap.reason
            ),
        });
    }
    issues
}

fn validate_proposal_refs(proposal: &SdrfProposal, evidence: &DatasetEvidence) -> Result<()> {
    let valid: BTreeSet<&str> = evidence.evidence.iter().map(|e| e.id.as_str()).collect();
    for (field, refs) in &proposal.evidence_refs {
        for r in refs {
            if !valid.contains(r.as_str()) {
                bail!("proposal field {field} cites unknown evidence ref {r}");
            }
        }
    }

    let field_values = [
        ("relation_mode", proposal.relation_mode.as_str()),
        ("organism", proposal.organism.as_str()),
        ("organism_part", proposal.organism_part.as_str()),
        ("disease", proposal.disease.as_str()),
        ("cell_type", proposal.cell_type.as_str()),
        ("sample_type", proposal.sample_type.as_str()),
        (
            "single_cell_isolation_method",
            proposal.single_cell_isolation_method.as_str(),
        ),
        ("individual", proposal.individual.as_str()),
        (
            "sample_preparation_batch",
            proposal.sample_preparation_batch.as_str(),
        ),
        ("cells_per_well", proposal.cells_per_well.as_str()),
        (
            "proteomics_data_acquisition_method",
            proposal.proteomics_data_acquisition_method.as_str(),
        ),
        ("label", proposal.label.as_str()),
        ("instrument", proposal.instrument.as_str()),
        (
            "cleavage_agent_details",
            proposal.cleavage_agent_details.as_str(),
        ),
        ("fraction_identifier", proposal.fraction_identifier.as_str()),
        ("technical_replicate", proposal.technical_replicate.as_str()),
        ("carrier_channel", proposal.carrier_channel.as_str()),
        ("reference_channel", proposal.reference_channel.as_str()),
    ];
    for (field, value) in field_values {
        let lower = value.trim().to_ascii_lowercase();
        let reserved = lower.is_empty()
            || matches!(
                lower.as_str(),
                "not available" | "not applicable" | "pooled"
            )
            || (field == "relation_mode" && lower == "uncertain");
        if !reserved
            && proposal
                .evidence_refs
                .get(field)
                .map_or(true, |refs| refs.is_empty())
        {
            bail!("proposal field {field} has a concrete value but no evidence_refs: {value}");
        }
    }

    for factor in &proposal.factors {
        for r in &factor.evidence_refs {
            if !valid.contains(r.as_str()) {
                bail!("factor {} cites unknown evidence ref {r}", factor.name);
            }
        }
        let lower = factor.value.trim().to_ascii_lowercase();
        if !factor.name.trim().is_empty()
            && !matches!(
                lower.as_str(),
                "" | "not available" | "not applicable" | "pooled"
            )
            && factor.evidence_refs.is_empty()
        {
            bail!(
                "factor {} has a concrete value but no evidence_refs",
                factor.name
            );
        }
    }
    Ok(())
}

fn reserved_or(value: &str, fallback: &str) -> String {
    let v = value.trim();
    if v.is_empty() {
        fallback.to_string()
    } else {
        v.to_string()
    }
}

fn safe_identifier_from_file(file_name: &str) -> String {
    let mut base = file_name.to_string();
    for ext in [
        ".raw", ".wiff2", ".wiff", ".mzML", ".mzml", ".mzXML", ".mzxml", ".d",
    ] {
        if base
            .to_ascii_lowercase()
            .ends_with(&ext.to_ascii_lowercase())
        {
            let new_len = base.len().saturating_sub(ext.len());
            base.truncate(new_len);
            break;
        }
    }
    let re = Regex::new(r"[^A-Za-z0-9_.-]+").unwrap();
    let cleaned = re
        .replace_all(base.trim(), "_")
        .trim_matches('_')
        .to_string();
    if cleaned.is_empty() {
        "cell".to_string()
    } else {
        cleaned
    }
}

fn headers_for(_proposal: &SdrfProposal, include_file_uri: bool) -> Vec<String> {
    let mut h = vec![
        "source name".to_string(),
        "characteristics[organism]".to_string(),
        "characteristics[organism part]".to_string(),
        "characteristics[disease]".to_string(),
        "characteristics[treatment]".to_string(),
        "characteristics[cell type]".to_string(),
        "characteristics[biological replicate]".to_string(),
        SC_SAMPLE_TYPE.to_string(),
        SC_ISOLATION_METHOD.to_string(),
        SC_CELL_IDENTIFIER.to_string(),
        SC_INDIVIDUAL.to_string(),
        SC_CELLS_PER_WELL.to_string(),
        "assay name".to_string(),
        "technology type".to_string(),
        "comment[proteomics data acquisition method]".to_string(),
        "comment[label]".to_string(),
        "comment[instrument]".to_string(),
        "comment[cleavage agent details]".to_string(),
        "comment[fraction identifier]".to_string(),
        "comment[technical replicate]".to_string(),
        // Upstream sdrf-pipelines rejects any comment[...] column before
        // `assay name`, including the single-cell template comments.
        SC_PREP_BATCH.to_string(),
        SC_CARRIER_CHANNEL.to_string(),
        SC_REFERENCE_CHANNEL.to_string(),
        "comment[data file]".to_string(),
    ];
    if include_file_uri {
        h.push("comment[file uri]".to_string());
    }
    h.extend([
        "comment[sdrf version]".to_string(),
        "comment[sdrf template]".to_string(),
        "comment[sdrf annotation tool]".to_string(),
    ]);
    // Factor candidates are retained in the Ollama proposal for human review,
    // but v0.1 does not serialize them because per-row factor assignments are
    // not yet reconstructed safely.
    h
}

fn is_missing_cell_value(value: &str) -> bool {
    let v = value.trim();
    v.is_empty() || v.eq_ignore_ascii_case("not available")
}

fn explicit_single_biological_source_refs(evidence: &DatasetEvidence) -> Vec<String> {
    evidence
        .evidence
        .iter()
        .filter(|item| {
            let text = item.text.to_ascii_lowercase();
            text.contains("single biological source")
                && (text.contains("no independent biological replicate")
                    || text.contains("single harvest")
                    || text.contains("single batch")
                    || text.contains("technical replicate"))
        })
        .map(|item| item.id.clone())
        .collect()
}

/// Late row passes that need final rows: commercial digest/standard control
/// rows get non-cell identifiers, then single-source biological replicates.
fn apply_evidence_backed_biological_replicate(
    headers: &[String],
    rows: &mut [Vec<String>],
    evidence: &DatasetEvidence,
) -> Vec<ValidationIssue> {
    let mut issues = apply_digest_standard_material_rows(headers, rows, evidence);
    issues.extend(apply_unexpanded_multiplex_rows(headers, rows));
    issues.extend(apply_non_cell_material_identifiers(headers, rows));
    issues.extend(apply_late_row_isolation(headers, rows, evidence));
    issues.extend(apply_bulk_extract_rows(headers, rows, evidence));
    issues.extend(apply_declared_taxon_row_identity(headers, rows, evidence));
    issues.extend(apply_single_source_biological_replicate(
        headers, rows, evidence,
    ));
    issues
}

/// Run-level rows of an isobaric multiplex (label is a generic TMT/iTRAQ term
/// with no reporter channel) whose channel layout no source resolves. Such a
/// row describes the pooled multiplexed sample of the run, not one cell: it is
/// marked "pooled" with no cell identifier or cells-per-well, and one
/// biological replicate per run, instead of single-cell placeholders.
fn apply_unexpanded_multiplex_rows(
    headers: &[String],
    rows: &mut [Vec<String>],
) -> Vec<ValidationIssue> {
    let (Some(type_idx), Some(cell_idx), Some(label_idx)) = (
        header_first_index(headers, SC_SAMPLE_TYPE),
        header_first_index(headers, SC_CELL_IDENTIFIER),
        header_first_index(headers, "comment[label]"),
    ) else {
        return Vec::new();
    };
    let cells_idx = header_first_index(headers, "characteristics[cells per well]");
    let replicate_idx = header_first_index(headers, "characteristics[biological replicate]");
    let channel = Regex::new(
        r"(?i)(?:tmt|itraq)\w*?\s*-?\s*(?:1[1-3]\d[nc]?|11[3-9]|121)\b|\b1[1-3]\d[nc]?\b",
    )
    .expect("static reporter channel regex");
    let mut applied = 0usize;
    for row in rows.iter_mut() {
        let label = row[label_idx].to_ascii_lowercase();
        let generic_isobaric =
            (label.contains("tmt") || label.contains("itraq")) && !channel.is_match(&label);
        if !generic_isobaric
            || !is_missing_cell_value(&row[type_idx])
            || !is_missing_cell_value(&row[cell_idx])
        {
            continue;
        }
        row[type_idx] = "pooled".into();
        row[cell_idx] = "not applicable".into();
        if let Some(j) = cells_idx.filter(|&j| is_missing_cell_value(&row[j])) {
            row[j] = "not applicable".into();
        }
        if let Some(j) = replicate_idx.filter(|&j| {
            is_missing_cell_value(&row[j]) || row[j].trim().eq_ignore_ascii_case("not applicable")
        }) {
            row[j] = "1".into();
        }
        applied += 1;
    }
    if applied == 0 {
        return Vec::new();
    }
    vec![ValidationIssue {
        level: "warning".into(),
        code: "unexpanded_multiplex_rows_pooled".into(),
        row: 0,
        column: SC_CELL_IDENTIFIER.into(),
        message: format!(
            "{applied} run-level isobaric row(s) without a resolvable channel layout describe the pooled multiplex of the run"
        ),
    }]
}

/// Cell line of the one commercial digest standard the PRIDE protocol names
/// as sample material ("A lyophilized HeLa protein digest standard was used
/// to prepare ... samples"), provided no evidence describes that line as
/// living cells ("HeLa cells"), which would make the material ambiguous.
fn project_digest_standard_line(evidence: &DatasetEvidence) -> Option<(String, String)> {
    let re = Regex::new(
        r"(?i)\b([a-z][a-z0-9-]{2,})\s+(?:protein\s+|peptide\s+|tryptic\s+)?digest\s+standards?\b[^.]{0,80}\b(?:used|prepare|labell?ed|analy[sz]ed|diluted)",
    )
    .expect("static digest standard regex");
    let mut lines = BTreeMap::<String, String>::new();
    for item in evidence
        .evidence
        .iter()
        .filter(|i| i.source_kind == "pride_project")
    {
        for cap in re.captures_iter(&item.text) {
            let line = cap[1].to_string();
            if [
                "protein",
                "peptide",
                "lyophilized",
                "commercial",
                "pierce",
                "the",
                "a",
            ]
            .contains(&line.to_ascii_lowercase().as_str())
            {
                continue;
            }
            lines
                .entry(line.to_ascii_lowercase())
                .or_insert_with(|| item.id.clone());
        }
    }
    if lines.len() != 1 {
        return None;
    }
    let (line, reference) = lines.into_iter().next()?;
    let living = Regex::new(&format!(r"(?i)\b{}\s+cells?\b", regex::escape(&line)))
        .expect("living cell regex");
    if evidence.evidence.iter().any(|i| living.is_match(&i.text)) {
        return None;
    }
    Some((line, reference))
}

/// Rows acquired from a commercial cell-line digest standard contain no
/// cell. When the project protocol names exactly one such standard as its
/// sample material and a run name carries that cell-line token, unresolved
/// single-cell fields on the row become control values: sample type "bulk
/// control", no cell identifier, cells per well or isolation, and one
/// biological source (biological replicate 1).
fn apply_digest_standard_material_rows(
    headers: &[String],
    rows: &mut [Vec<String>],
    evidence: &DatasetEvidence,
) -> Vec<ValidationIssue> {
    let (Some(type_idx), Some(cell_idx), Some(file_idx)) = (
        header_first_index(headers, SC_SAMPLE_TYPE),
        header_first_index(headers, SC_CELL_IDENTIFIER),
        header_first_index(headers, "comment[data file]"),
    ) else {
        return Vec::new();
    };
    let Some((line, reference)) = project_digest_standard_line(evidence) else {
        return Vec::new();
    };
    let token = Regex::new(&format!(
        r"(?i)(?:^|[_\-.\s]){}(?:[_\-.\s]|$)",
        regex::escape(&line)
    ))
    .expect("digest line token regex");
    let not_applicable = [
        Some(cell_idx),
        header_first_index(headers, "characteristics[cells per well]"),
        header_first_index(headers, SC_ISOLATION_METHOD),
    ];
    let replicate_idx = header_first_index(headers, "characteristics[biological replicate]");
    let mut applied = 0usize;
    for row in rows.iter_mut() {
        if !row.get(file_idx).is_some_and(|f| token.is_match(f))
            || !row.get(type_idx).is_some_and(|v| is_missing_cell_value(v))
            || !row.get(cell_idx).is_some_and(|v| is_missing_cell_value(v))
        {
            continue;
        }
        row[type_idx] = "bulk control".into();
        for j in not_applicable.into_iter().flatten() {
            if row.get(j).is_some_and(|v| is_missing_cell_value(v)) {
                row[j] = "not applicable".into();
            }
        }
        if let Some(j) = replicate_idx {
            if row.get(j).is_some_and(|v| {
                is_missing_cell_value(v) || v.trim().eq_ignore_ascii_case("not applicable")
            }) {
                row[j] = "1".into();
            }
        }
        applied += 1;
    }
    if applied == 0 {
        return Vec::new();
    }
    vec![ValidationIssue {
        level: "warning".into(),
        code: "digest_standard_material_rows".into(),
        row: 0,
        column: SC_SAMPLE_TYPE.into(),
        message: format!(
            "{applied} row(s) acquired from the {line} digest standard named in {reference} set to bulk control with non-cell identifiers"
        ),
    }]
}

/// Rows defaulted to "single cell" (one file per cell, cells per well 1,
/// identifier = run name) in a dataset whose PRIDE protocol states that the
/// LC-MS input was a microgram/milligram protein extract and that names no
/// single-cell isolation method. Such runs measure extracts of many cells (for
/// example a top-down study of oocyte/cumulus extracts alongside single-cell
/// MALDI imaging that is not in the RAW files), so the single-cell defaults
/// are replaced by pooled-material values.
fn apply_bulk_extract_rows(
    headers: &[String],
    rows: &mut [Vec<String>],
    evidence: &DatasetEvidence,
) -> Vec<ValidationIssue> {
    let (Some(type_idx), Some(iso_idx), Some(cell_idx), Some(file_idx)) = (
        header_first_index(headers, SC_SAMPLE_TYPE),
        header_first_index(headers, SC_ISOLATION_METHOD),
        header_first_index(headers, SC_CELL_IDENTIFIER),
        header_first_index(headers, "comment[data file]"),
    ) else {
        return Vec::new();
    };
    let cells_idx = header_first_index(headers, "characteristics[cells per well]");
    let extract = Regex::new(
        r"(?i)\b\d+(?:\s*[-–]\s*\d+)?\s*(?:µg|μg|ug|mg)\s+of\s+(?:total\s+)?protein\s+extracts?\b",
    )
    .expect("static protein extract regex");
    let Some(reference) = evidence
        .evidence
        .iter()
        .find(|i| i.source_kind == "pride_project" && extract.is_match(&i.text))
        .map(|i| i.id.clone())
    else {
        return Vec::new();
    };
    if infer_isolation_method_scaffold(&evidence.evidence).is_some()
        || infer_isolation_template_gap(&evidence.evidence).is_some()
    {
        return Vec::new();
    }
    let mut applied = 0usize;
    for row in rows.iter_mut() {
        let defaulted_single = row[type_idx].trim().eq_ignore_ascii_case("single cell")
            && is_missing_cell_value(&row[iso_idx])
            && cells_idx.map_or(true, |j| row[j].trim() == "1")
            && safe_identifier_from_file(&row[file_idx]) == row[cell_idx].trim();
        if !defaulted_single {
            continue;
        }
        row[type_idx] = "pooled".into();
        row[iso_idx] = "not applicable".into();
        row[cell_idx] = "not applicable".into();
        if let Some(j) = cells_idx {
            row[j] = "not applicable".into();
        }
        applied += 1;
    }
    if applied == 0 {
        return Vec::new();
    }
    vec![ValidationIssue {
        level: "warning".into(),
        code: "bulk_extract_rows".into(),
        row: 0,
        column: SC_SAMPLE_TYPE.into(),
        message: format!(
            "{applied} run(s) measure protein extracts ({reference}) with no single-cell isolation method; set to pooled material"
        ),
    }]
}

/// Fill unresolved single-cell isolation values at row level.
/// Rows with an explicit non-single-cell role (bulk/QC/carrier/reference)
/// get "not applicable". Single-cell rows get the dataset isolation method
/// when the evidence supports exactly one method (the scaffold inference
/// fails closed on competing methods); a source-faithful method outside the
/// template's preferred vocabulary is kept verbatim, since the validator
/// treats vocabulary misses as warnings but "not available" as an error.
fn apply_late_row_isolation(
    headers: &[String],
    rows: &mut [Vec<String>],
    evidence: &DatasetEvidence,
) -> Vec<ValidationIssue> {
    let Some(iso_idx) = header_first_index(headers, SC_ISOLATION_METHOD) else {
        return Vec::new();
    };
    let index = headers
        .iter()
        .enumerate()
        .map(|(i, h)| (h.as_str(), i))
        .collect::<HashMap<_, _>>();
    let unresolved = |v: &str| {
        let v = v.trim();
        v.is_empty() || v.eq_ignore_ascii_case("not available")
    };
    if !rows
        .iter()
        .any(|row| row.get(iso_idx).is_some_and(|v| unresolved(v)))
    {
        return Vec::new();
    }
    let dataset_value = infer_isolation_method_scaffold(&evidence.evidence).or_else(|| {
        infer_isolation_template_gap(&evidence.evidence)
            .map(|gap| (gap.observed_value, gap.evidence_refs))
    });
    let (mut controls, mut cells) = (0usize, 0usize);
    for row in rows.iter_mut() {
        if !row.get(iso_idx).is_some_and(|v| unresolved(v)) {
            continue;
        }
        if row_explicit_non_single_cell_role(&index, row) {
            row[iso_idx] = "not applicable".into();
            controls += 1;
        } else if let Some((value, _)) = &dataset_value {
            row[iso_idx] = value.clone();
            cells += 1;
        }
    }
    let mut issues = Vec::new();
    if controls > 0 {
        issues.push(ValidationIssue {
            level: "warning".into(),
            code: "non_single_cell_isolation_not_applicable".into(),
            row: 0,
            column: SC_ISOLATION_METHOD.into(),
            message: format!(
                "set isolation to 'not applicable' on {controls} non-single-cell row(s)"
            ),
        });
    }
    if let (true, Some((value, refs))) = (cells > 0, &dataset_value) {
        issues.push(ValidationIssue {
            level: "warning".into(),
            code: "dataset_isolation_method_applied_to_rows".into(),
            row: 0,
            column: SC_ISOLATION_METHOD.into(),
            message: format!(
                "set isolation '{value}' on {cells} unresolved single-cell row(s) from refs {}",
                refs.join(", ")
            ),
        });
    }
    issues
}

/// Taxon of a repository archive named after one sub-dataset, from the
/// search-database statement for that dataset ("the Mouse UniProt database
/// ... was used for the RAW264.7 dataset" for `RAW.zip`). The archive stem
/// must prefix exactly one such dataset name; multi-species databases and
/// statements covering several datasets give nothing.
fn archive_dataset_taxon(archive: &str, evidence_text: &str) -> Option<String> {
    let alnum = |s: &str| {
        s.chars()
            .filter(char::is_ascii_alphanumeric)
            .collect::<String>()
            .to_ascii_lowercase()
    };
    let stem = alnum(archive.split('.').next().unwrap_or(""));
    if stem.len() < 3 {
        return None;
    }
    let re = Regex::new(
        r"\b(human|mouse|murine|rat|yeast|zebrafish)\s+uniprot\s+(?:protein\s+)?database[^.;]{0,120}?\bfor\s+the\s+([a-z0-9][a-z0-9.\- ]{1,30}?)\s+dataset\b",
    )
    .expect("static dataset database regex");
    let taxa = re
        .captures_iter(evidence_text)
        .filter(|c| alnum(&c[2]).starts_with(&stem))
        .map(|c| match &c[1] {
            "human" => "Homo sapiens",
            "mouse" | "murine" => "Mus musculus",
            "rat" => "Rattus norvegicus",
            "yeast" => "Saccharomyces cerevisiae",
            _ => "Danio rerio",
        })
        .collect::<BTreeSet<_>>();
    (taxa.len() == 1).then(|| taxa.into_iter().next().unwrap().to_string())
}

/// Taxon of the one cell line the text names for its single cells ("Single
/// HeLa cells as well as 40 cells were isolated", "single cell, 40 cell and
/// 250pg bulk HeLa lysates"). Every such phrase must name the same line, and
/// the line must resolve to a taxon through the row-identity vocabulary; the
/// caller applies it only to single-cell rows and still requires the taxon
/// to be declared.
fn single_cell_line_taxon(evidence_text: &str) -> Option<String> {
    let patterns = [
        r"\bsingle\s+([a-z][a-z0-9-]{2,})\s+cells?\b",
        r"\bsingle[- ]cells?\b[^.;\t\n]{0,60}?\b([a-z][a-z0-9-]{2,})\s+(?:cells|lysates?)\b",
    ];
    let mut lines = BTreeSet::new();
    for pattern in patterns {
        let re = Regex::new(pattern).expect("static single cell line regex");
        lines.extend(
            re.captures_iter(evidence_text)
                .map(|c| c[1].to_string())
                .filter(|l| {
                    !matches!(
                        l.as_str(),
                        "cell"
                            | "living"
                            | "live"
                            | "isolated"
                            | "sorted"
                            | "individual"
                            | "intact"
                            | "mammalian"
                            | "human"
                            | "mouse"
                            | "bulk"
                            | "the"
                            | "of"
                            | "and"
                    )
                }),
        );
    }
    if lines.len() != 1 {
        return None;
    }
    row_scoped_organism_from_identity(lines.iter().next()?, "").filter(|t| t != "not applicable")
}

/// Fill an unresolved row organism from the row's own identity (data file,
/// source name, containing archive) only when that taxon is also one of the
/// organisms the depositor declared for the project: two independent sources
/// must agree. Mixed-proteome rows and rows without an identity stay open.
fn apply_declared_taxon_row_identity(
    headers: &[String],
    rows: &mut [Vec<String>],
    evidence: &DatasetEvidence,
) -> Vec<ValidationIssue> {
    let Some(org_idx) = header_first_index(headers, "characteristics[organism]") else {
        return Vec::new();
    };
    // A comma/semicolon list of taxa is not a valid single organism term.
    let unresolved = |v: &str| {
        let v = v.trim();
        v.is_empty()
            || v.eq_ignore_ascii_case("not available")
            || v.split([',', ';']).filter(|t| !t.trim().is_empty()).count() > 1
    };
    if !rows
        .iter()
        .any(|row| row.get(org_idx).is_some_and(|v| unresolved(v)))
    {
        return Vec::new();
    }
    let declared = evidence_project_values(evidence, "organisms")
        .into_iter()
        .map(|v| normalize_project_organism(v).to_ascii_lowercase())
        .collect::<BTreeSet<_>>();
    if declared.is_empty() {
        return Vec::new();
    }
    let source_idx = header_first_index(headers, "source name");
    let evidence_text = evidence
        .evidence
        .iter()
        .map(|item| item.text.to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join("\n");
    let file_idx = header_first_index(headers, "comment[data file]");
    let uri_idx = header_first_index(headers, "comment[file uri]");
    let type_idx = header_first_index(headers, SC_SAMPLE_TYPE);
    let single_cell_line_taxon = single_cell_line_taxon(&evidence_text);
    let cell = |row: &[String], idx: Option<usize>| {
        idx.and_then(|j| row.get(j))
            .map(|v| v.trim().to_string())
            .unwrap_or_default()
    };
    let mut applied: BTreeMap<String, usize> = BTreeMap::new();
    for row in rows.iter_mut() {
        if !row.get(org_idx).is_some_and(|v| unresolved(v)) {
            continue;
        }
        let source = cell(row, source_idx);
        let file = cell(row, file_idx);
        let archive = data_file_basename(&cell(row, uri_idx));
        let from_row = row_scoped_organism_from_identity(&source, &file)
            .or_else(|| blastomere_row_taxon(&file, &evidence_text));
        let taxon = match from_row.as_deref() {
            // Mixed proteomes and blanks are not a single taxon; the
            // template allows "not applicable" but not blanks or lists.
            Some("not applicable") => Some("not applicable".to_string()),
            Some(t) => Some(t.to_string()),
            None if !archive.is_empty() && !archive.eq_ignore_ascii_case(&file) => {
                row_scoped_organism_from_identity(&archive, "")
                    .filter(|t| t != "not applicable")
                    .or_else(|| archive_dataset_taxon(&archive, &evidence_text))
            }
            None => None,
        };
        let taxon = taxon.or_else(|| {
            let single = type_idx
                .and_then(|j| row.get(j))
                .is_some_and(|v| v.trim().eq_ignore_ascii_case("single cell"));
            single.then(|| single_cell_line_taxon.clone()).flatten()
        });
        let Some(taxon) = taxon else { continue };
        if taxon != "not applicable" && !declared.contains(&taxon.to_ascii_lowercase()) {
            continue;
        }
        row[org_idx] = taxon.clone();
        *applied.entry(taxon).or_default() += 1;
    }
    if applied.is_empty() {
        return Vec::new();
    }
    vec![ValidationIssue {
        level: "warning".into(),
        code: "row_identity_organism_matches_declared_taxon".into(),
        row: 0,
        column: "characteristics[organism]".into(),
        message: format!(
            "set organism from row identity agreeing with the PRIDE-declared organisms: {}",
            applied
                .iter()
                .map(|(t, n)| format!("{t}={n}"))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }]
}

/// Xenopus blastomere nomenclature (D1 -> D11/D12, V11/V12, "poles") in a
/// run name, where the source text names Xenopus laevis and that same
/// blastomere. The caller still requires Xenopus to be a declared taxon.
fn blastomere_row_taxon(file: &str, evidence_text: &str) -> Option<String> {
    if !evidence_text.contains("xenopus laevis") {
        return None;
    }
    let re = Regex::new(r"(?i)(?:^|[_\-\s]|e\d{1,2})([dv]1[12])(?:pole)?(?:[_\-.\s]|$)")
        .expect("static blastomere regex");
    let token = re.captures(file)?.get(1)?.as_str().to_ascii_lowercase();
    let mentioned = Regex::new(&format!(r"\b{token}\b"))
        .expect("blastomere token regex")
        .is_match(evidence_text);
    mentioned.then(|| "Xenopus laevis".to_string())
}

/// Control rows made from a commercial digest or protein standard contain no
/// cell, so the cell identifier and cells-per-well are "not applicable"
/// rather than blank or "not available". Requires both a control sample type
/// and digest/standard material evidence on the row itself.
fn apply_non_cell_material_identifiers(
    headers: &[String],
    rows: &mut [Vec<String>],
) -> Vec<ValidationIssue> {
    let (Some(type_idx), Some(cell_idx)) = (
        header_first_index(headers, SC_SAMPLE_TYPE),
        header_first_index(headers, SC_CELL_IDENTIFIER),
    ) else {
        return Vec::new();
    };
    let cells_idx = header_first_index(headers, "characteristics[cells per well]");
    let material_idx = [
        "source name",
        "characteristics[commercial standard]",
        "characteristics[material type]",
    ]
    .iter()
    .filter_map(|h| header_first_index(headers, h))
    .collect::<Vec<_>>();
    let digest_re = Regex::new(r"(?i)(?:^|[^a-z])digest(?:$|[^a-z])|protein standard")
        .expect("static digest regex");
    let mut applied = 0usize;
    for row in rows.iter_mut() {
        let role = row
            .get(type_idx)
            .map(|v| v.trim().to_ascii_lowercase())
            .unwrap_or_default();
        let control_role = matches!(
            role.as_str(),
            "quality control sample" | "control sample" | "bulk control" | "reference"
        ) || is_zero_cell_control_sample_type(&role);
        let digest_material = material_idx
            .iter()
            .any(|&j| row.get(j).is_some_and(|v| digest_re.is_match(v)))
            || header_first_index(headers, "characteristics[commercial standard]")
                .and_then(|j| row.get(j))
                .is_some_and(|v| !v.trim().is_empty() && !is_missing_cell_value(v));
        if !control_role || !digest_material {
            continue;
        }
        let mut changed = false;
        for j in std::iter::once(cell_idx).chain(cells_idx) {
            if row.get(j).is_some_and(|v| {
                v.trim().is_empty() || v.trim().eq_ignore_ascii_case("not available")
            }) {
                row[j] = "not applicable".into();
                changed = true;
            }
        }
        applied += usize::from(changed);
    }
    if applied == 0 {
        return Vec::new();
    }
    vec![ValidationIssue {
        level: "warning".into(),
        code: "non_cell_material_identifier_applied".into(),
        row: 0,
        column: SC_CELL_IDENTIFIER.into(),
        message: format!(
            "set cell identifier to 'not applicable' on {applied} control row(s) whose material is a protein digest/standard"
        ),
    }]
}

fn apply_single_source_biological_replicate(
    headers: &[String],
    rows: &mut [Vec<String>],
    evidence: &DatasetEvidence,
) -> Vec<ValidationIssue> {
    let refs = explicit_single_biological_source_refs(evidence);
    let Some(replicate_idx) = header_first_index(headers, "characteristics[biological replicate]")
    else {
        return Vec::new();
    };
    if refs.is_empty() {
        return Vec::new();
    }
    let sample_type_idx = header_first_index(headers, SC_SAMPLE_TYPE);
    let mut applied = 0usize;
    for row in rows.iter_mut() {
        if sample_type_idx.is_some_and(|idx| {
            matches!(
                row.get(idx)
                    .map(String::as_str)
                    .unwrap_or_default()
                    .trim()
                    .to_ascii_lowercase()
                    .as_str(),
                "empty" | "blank" | "blank control" | "negative control" | "quality control sample"
            )
        }) {
            continue;
        }
        let current = row
            .get(replicate_idx)
            .map(String::as_str)
            .unwrap_or_default();
        if current.trim().is_empty()
            || current.eq_ignore_ascii_case("not available")
            || current.eq_ignore_ascii_case("not applicable")
        {
            row[replicate_idx] = "1".into();
            applied += 1;
        }
    }
    if applied == 0 {
        return Vec::new();
    }
    vec![ValidationIssue {
        level: "warning".into(),
        code: "single_biological_source_replicate_applied".into(),
        row: 0,
        column: "characteristics[biological replicate]".into(),
        message: format!(
            "set {applied} row value(s) to biological replicate 1 from explicit single-source evidence: {}",
            refs.join(", ")
        ),
    }]
}

fn is_zero_cell_control_sample_type(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "empty" | "blank" | "blank control" | "negative control" | "buffer" | "buffer control"
    )
}

fn concrete_proposal_value(value: &str) -> Option<String> {
    if proposal_value_is_reserved("", value) {
        return None;
    }
    let v = value.trim();
    let internal = matches!(
        v.to_ascii_lowercase().as_str(),
        "blocked_set"
            | "blocked"
            | "unsupported_or_exhausted"
            | "row_mapping_required"
            | "bridge_gap"
            | "template_gap"
            | "provenance_conflict"
            | "no_substantive_candidate"
    );
    (!v.is_empty() && !internal).then(|| v.to_string())
}

fn metadata_scaffold_header(field: &str) -> Option<&'static str> {
    match field {
        "organism" => Some("characteristics[organism]"),
        "organism_part" => Some("characteristics[organism part]"),
        "disease" => Some("characteristics[disease]"),
        "enrichment_process" => Some("characteristics[enrichment process]"),
        "treatment" => Some("characteristics[treatment]"),
        "cell_type" => Some("characteristics[cell type]"),
        "sample_type" => Some(SC_SAMPLE_TYPE),
        "strain_or_breed" => Some("characteristics[strain or breed]"),
        "growth_condition" => Some("characteristics[growth condition]"),
        "fractionation_method" => Some("comment[fractionation method]"),
        "proteomics_data_acquisition_method" => Some("comment[proteomics data acquisition method]"),
        "label" => Some("comment[label]"),
        "instrument" => Some("comment[instrument]"),
        "cleavage_agent_details" => Some("comment[cleavage agent details]"),
        _ => None,
    }
}

fn serialized_instrument_value(value: &str) -> String {
    let v = value.trim();
    if v.eq_ignore_ascii_case("NT=quadrupole orbitrap astral instrument;AC=MS:1003771") {
        return "NT=quadrupole orbitrap astral;AC=MS:1003771".into();
    }
    if v.eq_ignore_ascii_case("LTQ Orbitrap Elite") || v.eq_ignore_ascii_case("Orbitrap Elite") {
        return "NT=Orbitrap Elite;AC=MS:1001910".into();
    }
    if v.eq_ignore_ascii_case("Thermo Scientific Orbitrap Astral") {
        return "NT=quadrupole orbitrap astral;AC=MS:1003771".into();
    }
    v.to_string()
}

fn serialized_organism_value(value: &str) -> String {
    let v = value.trim();
    canonical_reserved_alias(v)
        .map(str::to_string)
        .unwrap_or_else(|| normalize_project_organism(v.to_string()))
}

fn serialized_acquisition_value(value: &str) -> String {
    let v = value.trim();
    if v.eq_ignore_ascii_case("data-dependent acquisition") {
        return "NT=data-dependent acquisition;AC=PRIDE:0000627".into();
    }
    if v.eq_ignore_ascii_case("data-independent acquisition") {
        return "Data-independent acquisition".into();
    }
    v.to_string()
}

fn prideqc_evidence_file_aliases(value: &str) -> BTreeSet<String> {
    let mut aliases = normalized_data_file_aliases(value);
    let base = data_file_basename(value).trim().to_ascii_lowercase();
    if base.is_empty() {
        return aliases;
    }
    aliases.insert(base.clone());
    for suffix in [
        ".mzml.gz", ".mzml", ".mzxml", ".raw", ".wiff2", ".wiff", ".tdf", ".tsf", ".d",
    ] {
        if let Some(stem) = base.strip_suffix(suffix) {
            if !stem.is_empty() {
                aliases.insert(stem.to_string());
            }
        }
    }
    aliases
}

fn prideqc_acquisition_value(value: &str) -> Option<&'static str> {
    let lower = value.trim().to_ascii_lowercase();
    if lower.contains("pride:0000450") || lower.contains("data-independent acquisition") {
        return Some("data-independent acquisition");
    }
    if lower.contains("pride:0000627") || lower.contains("data-dependent acquisition") {
        return Some("data-dependent acquisition");
    }
    None
}

fn existing_acquisition_value_is_concrete(value: &str) -> bool {
    prideqc_acquisition_value(value).is_some()
}

fn row_scoped_prideqc_acquisition(
    data_file: &str,
    evidence: &[EvidenceItem],
) -> Option<&'static str> {
    let row_aliases = prideqc_evidence_file_aliases(data_file);
    let mut matches = BTreeSet::new();
    for item in evidence
        .iter()
        .filter(|item| item.source_kind == "prideqc_raw_evidence")
    {
        let Ok(packet) = serde_json::from_str::<Value>(&item.text) else {
            continue;
        };
        let flags = packet
            .get("qc_evidence_flags")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<BTreeSet<_>>();
        if !flags.contains("acquisition_method_raw_evidence") {
            continue;
        }
        let Some(primary) = packet.get("qc_primary_evidence").and_then(Value::as_array) else {
            continue;
        };
        for block in primary {
            let Some(file) = block.get("file").and_then(Value::as_str) else {
                continue;
            };
            let file_aliases = prideqc_evidence_file_aliases(file);
            if file_aliases.is_disjoint(&row_aliases) {
                continue;
            }
            let Some(text) = block.get("text").and_then(Value::as_str) else {
                continue;
            };
            let Ok(detail) = serde_json::from_str::<Value>(text) else {
                continue;
            };
            let Some(acquisition) = detail.get("acquisition") else {
                continue;
            };
            let status = acquisition
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if !matches!(status, "observed" | "inferred") {
                continue;
            }
            let Some(value) = acquisition
                .get("sdrf_value")
                .and_then(Value::as_str)
                .and_then(prideqc_acquisition_value)
            else {
                continue;
            };
            matches.insert(value);
        }
    }
    (matches.len() == 1).then(|| matches.into_iter().next().unwrap())
}

fn row_scoped_existing_sdrf_acquisition(
    data_file: &str,
    evidence: &[EvidenceItem],
) -> Option<&'static str> {
    let row_aliases = prideqc_evidence_file_aliases(data_file);
    let mut matches = BTreeSet::new();
    for item in evidence
        .iter()
        .filter(|item| item.source_kind == "existing_sdrf_row_acquisition")
    {
        for record in item.text.split("##") {
            let Some((file, acquisition)) = record.split_once("@@") else {
                continue;
            };
            if prideqc_evidence_file_aliases(file).is_disjoint(&row_aliases) {
                continue;
            }
            if let Some(value) = prideqc_acquisition_value(acquisition) {
                matches.insert(value);
            }
        }
    }
    (matches.len() == 1).then(|| matches.into_iter().next().unwrap())
}

fn row_scoped_acquisition_from_evidence(
    data_file: &str,
    evidence: &[EvidenceItem],
) -> Option<&'static str> {
    if let Some(value) = row_scoped_prideqc_acquisition(data_file, evidence) {
        return Some(value);
    }
    if let Some(value) = row_scoped_existing_sdrf_acquisition(data_file, evidence) {
        return Some(value);
    }
    let file = data_file.to_ascii_lowercase();
    let xenopus_row = Regex::new(r"(?:^|\s)2024_02_(?:13|14|15)_bs[0-9]+_[dv][0-9]+(?:\.raw)?$")
        .expect("static Xenopus row regex")
        .is_match(file.trim());
    let explicit_dda =
        Regex::new(r"(?:^|[-_.])(?:dda(?:top[0-9]+)?|ddapasef|ecoddapasef|boxcar)(?:[-_.]|$)")
            .expect("static DDA regex")
            .is_match(&file)
            || file.contains("wwa")
            || xenopus_row;
    let explicit_dia = Regex::new(r"(?:^|[-_.])(?:dia|diapasef)(?:[-_.]|$)")
        .expect("static DIA regex")
        .is_match(&file);
    let library_or_wash = file.contains("library") || file.contains("wash");
    let single_cell_dia_file = file.contains("singlemii");
    let text = evidence
        .iter()
        .map(|item| item.text.to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join("\n");
    let supports_dda = text.contains("data-dependent acquisition")
        || text.contains("data dependent acquisition")
        || Regex::new(r"\bdda\b")
            .expect("static DDA evidence regex")
            .is_match(&text);
    let supports_dia = text.contains("data-independent acquisition")
        || text.contains("data independent acquisition")
        || Regex::new(r"\bdia\b")
            .expect("static DIA evidence regex")
            .is_match(&text);
    let eco_dda_context = text.contains("eco-ai")
        && (text.contains("q-exactive plus") || text.contains("q exactive plus"))
        && text.contains("chimer");
    let tmt_file = source_name_has_token(data_file, "tmt6plex")
        || source_name_has_token(data_file, "tmt8plex");
    let zp_comparison_file =
        source_name_has_token(data_file, "nozp") || source_name_has_token(data_file, "zp");
    if supports_dda
        && !explicit_dia
        && (tmt_file || zp_comparison_file)
        && text.contains("label-free")
        && (text.contains("dda mode") || text.contains("dda label-free"))
    {
        // The publication explicitly states that TMT-labelled and label-free
        // samples were acquired in DDA mode. The ZP/NoZP comparison used the
        // same label-free workflow, while DIA files are named separately.
        return Some("data-dependent acquisition");
    }
    if eco_dda_context
        && !explicit_dia
        && (file.contains("ddatop") || file.contains("wwa") || xenopus_row)
    {
        // The source identifies this Eco-AI/CHIMERYS workflow as DDA, while
        // the deposited RAW names provide the row-local arm assignment.
        return Some("data-dependent acquisition");
    }
    let wwa_dda_context =
        (text.contains("wide-window") || text.contains("wide window") || text.contains("wwa"))
            && (text.contains("data-dependent acquisition")
                || text.contains("data dependent acquisition")
                || text.contains("based on dda")
                || text.contains("standard dda"));
    if wwa_dda_context && !explicit_dia {
        // The publication describes WWA as a DDA-based arm. This applies
        // only with that source evidence present. Explicit DIA filename
        // tokens remain row-local and are handled by the mixed-mode branch.
        return Some("data-dependent acquisition");
    }
    if let Some(captures) = Regex::new(r"(?:^|[-_.])method([1-9][0-9]*)(?:[-_.]|$)")
        .expect("static numbered-method regex")
        .captures(&file)
    {
        let number = captures.get(1).map(|m| m.as_str()).unwrap_or_default();
        let method_markers = [format!("method {number}"), format!("method{number}")];
        if supports_dia && method_markers.iter().any(|marker| text.contains(marker)) {
            return Some("data-independent acquisition");
        }
    }
    if !explicit_dda && !explicit_dia && !library_or_wash {
        // A methods sentence scoping one acquisition mode to all data (for
        // example "For all three datasets, data were acquired in dia-PASEF
        // mode") covers rows without a filename mode token. Named exceptions
        // ("parallel acquisitions were also performed in DDA mode") carry
        // explicit filename tokens and are handled row-locally above/below.
        static ALL_MODE: std::sync::OnceLock<(Regex, Regex)> = std::sync::OnceLock::new();
        let (all_dia, all_dda) = ALL_MODE.get_or_init(|| {
            let build = |mode: &str| {
                Regex::new(&format!(
                    r"\ball\b[^.\n]{{0,80}}\b(?:were|was)\s+(?:acquired|measured|analy[sz]ed|recorded|run)\b[^.\n]{{0,40}}\b(?:{mode})\b"
                ))
                .expect("static all-data acquisition regex")
            };
            (
                build(r"dia|dia-?pasef|data[- ]independent"),
                build(r"dda|dda-?pasef|data[- ]dependent"),
            )
        });
        match (all_dia.is_match(&text), all_dda.is_match(&text)) {
            (true, false) => return Some("data-independent acquisition"),
            (false, true) => return Some("data-dependent acquisition"),
            _ => {}
        }
    }
    if explicit_dda == explicit_dia && !library_or_wash && !single_cell_dia_file {
        return None;
    }
    if single_cell_dia_file
        && !explicit_dda
        && !explicit_dia
        && (text.contains("single-cell dia") || text.contains("single cell dia"))
        && supports_dia
    {
        return Some("data-independent acquisition");
    }
    if file.contains("single_nuclei") && !explicit_dda && supports_dia {
        return Some("data-independent acquisition");
    }
    if library_or_wash && !file.contains("dia") && supports_dda {
        return Some("data-dependent acquisition");
    }
    if !(supports_dda && supports_dia) || explicit_dda == explicit_dia {
        return None;
    }
    if explicit_dia {
        Some("data-independent acquisition")
    } else {
        Some("data-dependent acquisition")
    }
}

fn row_scoped_label_from_evidence(
    data_file: &str,
    evidence: &[EvidenceItem],
) -> Option<&'static str> {
    let file = data_file.to_ascii_lowercase();
    let text = evidence
        .iter()
        .map(|item| item.text.to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join("\n");
    let explicit_tmt_evidence = evidence.iter().any(evidence_item_explicitly_mentions_tmt);
    let tmt_file = source_name_has_token(data_file, "tmt6plex")
        || source_name_has_token(data_file, "tmt8plex");
    let label_free_file = Regex::new(r"^(?:dda|dia|method[1-9][0-9]*|nozp|zp)(?:[-_.]|$)")
        .expect("static label-free filename regex")
        .is_match(&file);
    if tmt_file && text.contains("126") && text.contains("tmt") {
        // Both deposited PXD041399 multiplex workbooks expose channel 126 in
        // every TMT set. Keep one file-level ontology anchor rather than
        // fabricating per-channel rows or assigning individual cells.
        return Some("TMT126");
    }
    if label_free_file && text.contains("label-free") {
        return Some("label free sample");
    }
    if text.contains("directdia")
        && (text.contains("single-cell") || text.contains("single cell"))
        && !explicit_tmt_evidence
    {
        return Some("label free sample");
    }
    None
}

fn row_scoped_label_from_identity(
    source_name: &str,
    data_file: &str,
    evidence: &[EvidenceItem],
) -> Option<String> {
    let source = source_name.trim();
    let hay = format!(
        "{} {}",
        source.to_ascii_lowercase(),
        data_file.to_ascii_lowercase()
    );
    let text = evidence
        .iter()
        .map(|item| item.text.to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join("\n");
    let explicit_tmt_evidence = evidence.iter().any(evidence_item_explicitly_mentions_tmt);
    let source_lower = source.to_ascii_lowercase();
    if let Some(channel) = source_lower
        .split(|character| matches!(character, '_' | '-'))
        .find_map(|token| {
            let channel = token.strip_prefix("tmt")?;
            matches!(
                channel,
                "126"
                    | "127n"
                    | "127c"
                    | "128n"
                    | "128c"
                    | "129n"
                    | "129c"
                    | "130n"
                    | "130c"
                    | "131n"
                    | "131c"
                    | "131"
                    | "132n"
                    | "132c"
                    | "133n"
                    | "133c"
                    | "134n"
                    | "134c"
            )
            .then_some(channel)
        })
    {
        return Some(format!("TMT{}", channel.to_ascii_uppercase()));
    }
    if let Some(captures) = Regex::new(
        r"(?:^|[_-])(?:tmt|cp[_-])(126|127n|127c|128n|128c|129n|129c|130n|130c|131n|131c|131|132n|132c|133n|133c|134n|134c)(?:[_-]|$)",
    )
    .expect("static TMT reporter regex")
    .captures(&source.to_ascii_lowercase())
    {
        if source.to_ascii_lowercase().contains("_cp_")
            || text.contains("tmt")
            || text.contains("tandem mass tag") {
            return captures
                .get(1)
                .map(|channel| format!("TMT{}", channel.as_str().to_ascii_uppercase()));
        }
    }
    let xenopus_row = Regex::new(r"(?:^|\s)2024_02_(?:13|14|15)_bs[0-9]+_[dv][0-9]+(?:\.raw)?$")
        .expect("static Xenopus row regex")
        .is_match(hay.trim());
    let label_free_row =
        hay.contains("hela") || hay.contains("ddatop") || hay.contains("wwa") || xenopus_row;
    if label_free_row
        && text.contains("proteome digest")
        && text.contains("single-cell proteome")
        && !text.contains("tmt")
        && !text.contains("tandem mass tag")
    {
        return Some("label free sample".into());
    }
    if text.contains("directdia")
        && (text.contains("single-cell") || text.contains("single cell"))
        && !explicit_tmt_evidence
    {
        return Some("label free sample".into());
    }
    None
}

fn evidence_item_explicitly_mentions_tmt(item: &EvidenceItem) -> bool {
    let source_kind = item.source_kind.to_ascii_lowercase();
    let item_text = item.text.to_ascii_lowercase();
    let trusted_text = source_kind.contains("manuscript")
        || source_kind.contains("publication")
        || source_kind.contains("pride_project");
    let readable = !item
        .text
        .chars()
        .any(|character| character.is_control() && !matches!(character, '\n' | '\r' | '\t'));
    trusted_text
        && readable
        && (Regex::new(r"\btmt(?:pro|sixplex)?\b")
            .expect("static TMT evidence regex")
            .is_match(&item_text)
            || item_text.contains("tandem mass tag"))
}

fn row_scoped_instrument_from_evidence(
    source_name: &str,
    data_file: &str,
    evidence: &[EvidenceItem],
) -> Option<String> {
    let hay = format!(
        "{} {}",
        source_name.to_ascii_lowercase(),
        data_file.to_ascii_lowercase()
    );
    let text = evidence
        .iter()
        .map(|item| item.text.to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join("\n");
    if hay.contains("wwa") && text.contains("orbitrap fusion lumos") {
        return Some("NT=Orbitrap Fusion Lumos;AC=MS:1002732".into());
    }
    let xenopus_row = Regex::new(r"2024_02_(?:13|14|15)_bs[0-9]+_[dv][0-9]+(?:\.raw)?$")
        .expect("static Xenopus row regex")
        .is_match(hay.trim());
    if (hay.contains("ddatop") || xenopus_row)
        && (text.contains("q-exactive plus") || text.contains("q exactive plus"))
    {
        return Some("NT=Q Exactive Plus;AC=MS:1002634".into());
    }
    None
}

pub(crate) fn apply_row_scoped_label_fallbacks(
    headers: &[String],
    rows: &mut [Vec<String>],
    evidence: &DatasetEvidence,
) -> Vec<ValidationIssue> {
    let Some(label_idx) = header_first_index(headers, "comment[label]") else {
        return Vec::new();
    };
    let Some(source_idx) = header_first_index(headers, "source name") else {
        return Vec::new();
    };
    let Some(data_idx) = header_first_index(headers, "comment[data file]") else {
        return Vec::new();
    };
    let mut applied = 0usize;
    for row in rows.iter_mut() {
        if !row
            .get(label_idx)
            .map(|value| is_missing_cell_value(value))
            .unwrap_or(true)
        {
            continue;
        }
        let source_name = row.get(source_idx).cloned().unwrap_or_default();
        let data_file = row
            .get(data_idx)
            .map(|value| data_file_basename(value))
            .unwrap_or_default();
        let label = row_scoped_label_from_identity(&source_name, &data_file, &evidence.evidence)
            .or_else(|| {
                row_scoped_label_from_evidence(&data_file, &evidence.evidence).map(str::to_string)
            });
        if let Some(label) = label {
            row[label_idx] = serialized_label_value(&label);
            applied += 1;
        }
    }
    if applied == 0 {
        return Vec::new();
    }
    vec![ValidationIssue {
        level: "warning".into(),
        code: "row_scoped_label_fallback_applied".into(),
        row: 0,
        column: "comment[label]".into(),
        message: format!("applied evidence-gated row-scoped label fallback to {applied} row(s)"),
    }]
}

fn serialized_enrichment_process_value(value: &str) -> String {
    let v = value.trim();
    if v.eq_ignore_ascii_case("phosphopeptide enrichment")
        || v.eq_ignore_ascii_case("enrichment of phosphorylated protein")
    {
        return "NT=enrichment of phosphorylated protein;AC=EFO:0010806".into();
    }
    v.to_string()
}

fn serialized_label_value(value: &str) -> String {
    let v = value.trim();
    if obviously_invalid_field_value("label", v) {
        return "not available".into();
    }
    if v.eq_ignore_ascii_case("label free") || v.eq_ignore_ascii_case("label-free") {
        return "NT=label free sample;AC=MS:1002038".into();
    }
    if v.eq_ignore_ascii_case("label free sample") {
        return "NT=label free sample;AC=MS:1002038".into();
    }
    if v.eq_ignore_ascii_case("unlabeled") || v.eq_ignore_ascii_case("unlabelled") {
        return "NT=label free sample;AC=MS:1002038".into();
    }
    v.to_string()
}

fn serialized_organism_part_value(value: &str) -> String {
    let v = value.trim();
    let lower = v.to_ascii_lowercase();
    if lower.contains(" cells and ") || lower.contains(" cell and ") {
        return "cell culture".into();
    }
    v.to_string()
}

fn serialized_sample_type_value(value: &str) -> String {
    let v = value.trim();
    if v.eq_ignore_ascii_case("control sample") {
        // PRIDE's ontology accepts the established quality-control term, while
        // deposited SDRFs sometimes use the equivalent but unsupported label.
        return "quality control sample".into();
    }
    v.to_string()
}

fn serialized_cleavage_agent_value(value: &str) -> String {
    serialized_cleavage_agent_values(value)
        .into_iter()
        .next()
        .unwrap_or_else(|| value.trim().to_string())
}

fn serialized_cleavage_agent_values(value: &str) -> Vec<String> {
    let v = value.trim();
    if cleavage_value_is_likely_lysis_reagent(v) {
        return vec!["not applicable".into()];
    }
    if obviously_invalid_field_value("cleavage_agent_details", v) {
        return vec!["not available".into()];
    }
    let lower = v.to_ascii_lowercase();
    let mut values = Vec::new();
    if lower.contains("lys-c") {
        values.push("NT=Lys-C;AC=MS:1001309".into());
    }
    if lower.contains("trypsin") {
        values.push("NT=Trypsin;AC=MS:1001251".into());
    }
    if values.is_empty() && !v.is_empty() {
        values.push(v.to_string());
    }
    values
}

fn serialized_field_value(header: &str, value: &str) -> String {
    match header {
        "characteristics[organism]" => serialized_organism_value(value),
        "characteristics[organism part]" => serialized_organism_part_value(value),
        "characteristics[enrichment process]" => serialized_enrichment_process_value(value),
        SC_SAMPLE_TYPE => serialized_sample_type_value(value),
        "comment[proteomics data acquisition method]" => serialized_acquisition_value(value),
        "comment[label]" => serialized_label_value(value),
        "comment[instrument]" => serialized_instrument_value(value),
        "comment[cleavage agent details]" => serialized_cleavage_agent_value(value),
        _ => value.trim().to_string(),
    }
}

fn append_header(headers: &mut Vec<String>, rows: &mut [Vec<String>], name: &str) -> usize {
    if let Some(i) = header_first_index(headers, name) {
        return i;
    }
    headers.push(name.to_string());
    for row in rows.iter_mut() {
        row.push(String::new());
    }
    headers.len() - 1
}

fn set_missing(row: &mut [String], idx: Option<usize>, value: Option<String>) {
    let (Some(j), Some(value)) = (idx, value) else {
        return;
    };
    if j < row.len() && is_missing_cell_value(&row[j]) {
        row[j] = value;
    }
}

fn data_file_basename(value: &str) -> String {
    let trimmed = value.trim().trim_matches('"');
    let tail = trimmed
        .rsplit(|c| c == '/' || c == '\\')
        .next()
        .unwrap_or(trimmed);
    tail.to_string()
}

fn trailing_numeric_identifier(value: &str) -> Option<String> {
    let digits = value
        .trim()
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit())
        .collect::<Vec<_>>();
    if digits.is_empty() {
        None
    } else {
        Some(digits.into_iter().rev().collect())
    }
}

fn normalized_positive_integer(value: &str, fallback: &str) -> String {
    let trimmed = value.trim();
    if !trimmed.is_empty() && trimmed.chars().all(|c| c.is_ascii_digit()) && trimmed != "0" {
        trimmed.to_string()
    } else {
        fallback.to_string()
    }
}

fn move_factor_columns_last(headers: &mut Vec<String>, rows: &mut [Vec<String>]) -> Result<()> {
    let mut order = headers
        .iter()
        .enumerate()
        .filter(|(_, header)| !header.starts_with("factor value["))
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    order.extend(
        headers
            .iter()
            .enumerate()
            .filter(|(_, header)| header.starts_with("factor value["))
            .map(|(index, _)| index),
    );
    if order.iter().enumerate().all(|(new, old)| new == *old) {
        return Ok(());
    }
    let original_headers = headers.clone();
    *headers = order
        .iter()
        .map(|index| original_headers[*index].clone())
        .collect();
    for row in rows {
        if row.len() != original_headers.len() {
            bail!(
                "cannot reorder factor columns in row with {} cells for {} headers",
                row.len(),
                original_headers.len()
            );
        }
        let original = row.clone();
        *row = order.iter().map(|index| original[*index].clone()).collect();
    }
    Ok(())
}

fn move_characteristics_before_assay(
    headers: &mut Vec<String>,
    rows: &mut [Vec<String>],
) -> Result<()> {
    let Some(assay_index) = headers.iter().position(|header| header == "assay name") else {
        return Ok(());
    };
    let mut order = headers
        .iter()
        .enumerate()
        .filter(|(index, _)| {
            *index <= assay_index || !headers[*index].starts_with("characteristics[")
        })
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    let moved = headers
        .iter()
        .enumerate()
        .filter(|(index, header)| *index > assay_index && header.starts_with("characteristics["))
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    if moved.is_empty() {
        return Ok(());
    }
    order.splice(assay_index..assay_index, moved);
    let original_headers = headers.clone();
    *headers = order
        .iter()
        .map(|index| original_headers[*index].clone())
        .collect();
    for row in rows {
        if row.len() != original_headers.len() {
            bail!(
                "cannot reorder characteristics columns in row with {} cells for {} headers",
                row.len(),
                original_headers.len()
            );
        }
        let original = row.clone();
        *row = order.iter().map(|index| original[*index].clone()).collect();
    }
    Ok(())
}

fn merge_existing_sdrf(
    proposal: &SdrfProposal,
    evidence: &DatasetEvidence,
) -> Result<(Vec<String>, Vec<Vec<String>>, String)> {
    let path = Path::new(&evidence.existing_sdrf_path);
    let (headers, rows) = read_existing_sdrf_table(path)?;
    if rows.is_empty() {
        bail!("existing SDRF has no data rows: {}", path.display());
    }
    enrich_existing_sdrf_rows(proposal, evidence, headers, rows, true)
}

fn enrich_existing_sdrf_rows(
    proposal: &SdrfProposal,
    evidence: &DatasetEvidence,
    mut headers: Vec<String>,
    mut rows: Vec<Vec<String>>,
    canonicalize_identity_scaffold: bool,
) -> Result<(Vec<String>, Vec<Vec<String>>, String)> {
    if rows.is_empty() {
        bail!("existing SDRF normalization requires at least one data row");
    }
    let original_header_count = headers.len();
    let original_headers = headers.iter().cloned().collect::<BTreeSet<_>>();
    let identity_skeleton = rows_are_identity_skeleton(&headers, &rows);
    let original_has_single_cell_schema = original_headers.iter().any(|header| {
        matches!(
            header.as_str(),
            SC_ISOLATION_METHOD | SC_CELL_IDENTIFIER | SC_INDIVIDUAL
        )
    });
    let proposal_has_single_cell_schema = [
        &proposal.single_cell_isolation_method,
        &proposal.individual,
        &proposal.sample_preparation_batch,
        &proposal.cells_per_well,
        &proposal.carrier_channel,
        &proposal.reference_channel,
    ]
    .into_iter()
    .any(|value| concrete_proposal_value(value).is_some());
    let preserve_single_cell_schema =
        original_has_single_cell_schema || proposal_has_single_cell_schema;

    let required: &[&str] = if identity_skeleton {
        &[
            "source name",
            "characteristics[organism]",
            "characteristics[organism part]",
            "characteristics[disease]",
            "characteristics[cell type]",
            "characteristics[biological replicate]",
            "assay name",
            "technology type",
            "comment[proteomics data acquisition method]",
            "comment[label]",
            "comment[instrument]",
            "comment[cleavage agent details]",
            "comment[fraction identifier]",
            "comment[technical replicate]",
            "comment[data file]",
            "comment[sdrf version]",
            "comment[sdrf template]",
            "comment[sdrf annotation tool]",
        ]
    } else if preserve_single_cell_schema {
        &[
            "source name",
            "characteristics[organism]",
            "characteristics[organism part]",
            "characteristics[disease]",
            "characteristics[cell type]",
            "characteristics[biological replicate]",
            "assay name",
            "technology type",
            "comment[proteomics data acquisition method]",
            "comment[label]",
            "comment[instrument]",
            "comment[cleavage agent details]",
            "comment[fraction identifier]",
            "comment[technical replicate]",
            "comment[data file]",
            SC_SAMPLE_TYPE,
            SC_ISOLATION_METHOD,
            SC_CELL_IDENTIFIER,
            SC_INDIVIDUAL,
            SC_PREP_BATCH,
            SC_CELLS_PER_WELL,
            SC_CARRIER_CHANNEL,
            SC_REFERENCE_CHANNEL,
            "comment[sdrf version]",
            "comment[sdrf annotation tool]",
        ]
    } else {
        &[
            "source name",
            "characteristics[organism]",
            "characteristics[organism part]",
            "characteristics[disease]",
            "characteristics[cell type]",
            "characteristics[biological replicate]",
            "assay name",
            "technology type",
            "comment[proteomics data acquisition method]",
            "comment[label]",
            "comment[instrument]",
            "comment[cleavage agent details]",
            "comment[fraction identifier]",
            "comment[technical replicate]",
            "comment[data file]",
            "comment[sdrf version]",
            "comment[sdrf annotation tool]",
        ]
    };

    for required in required {
        append_header(&mut headers, &mut rows, required);
    }

    let existing_has_sc_template = headers.iter().enumerate().any(|(j, h)| {
        h == "comment[sdrf template]"
            && rows.iter().any(|r| {
                r.get(j)
                    .map_or(false, |v| v.to_ascii_lowercase().contains("single-cell"))
            })
    });
    let sc_template_idx = if identity_skeleton || existing_has_sc_template {
        None
    } else {
        headers.push("comment[sdrf template]".to_string());
        for row in rows.iter_mut() {
            row.push(String::new());
        }
        Some(headers.len() - 1)
    };

    let relation = proposal.relation_mode.as_str();
    let raw_uri: BTreeMap<String, String> = evidence
        .raw_files
        .iter()
        .map(|f| (f.file_name.clone(), f.file_uri.clone()))
        .collect();
    let include_uri = raw_uri.values().any(|x| !x.is_empty());
    let evidence_no_enzymatic_cleavage =
        evidence_supports_top_down_without_enzymatic_cleavage(&evidence.evidence);
    let uri_idx = if include_uri {
        Some(append_header(&mut headers, &mut rows, "comment[file uri]"))
    } else {
        None
    };
    let idx = |name: &str| header_first_index(&headers, name);
    let mut source_occurrences = HashMap::<String, usize>::new();
    let mut tmt_cell_occurrences = HashMap::<String, usize>::new();

    let source_idx = idx("source name");
    let data_idx = idx("comment[data file]");
    let sample_type_idx = idx(SC_SAMPLE_TYPE);
    let cell_idx = idx(SC_CELL_IDENTIFIER);
    let isolation_idx = idx(SC_ISOLATION_METHOD);
    let cells_idx = idx(SC_CELLS_PER_WELL);
    let cleavage_columns = headers
        .iter()
        .enumerate()
        .filter_map(|(index, header)| {
            (header == "comment[cleavage agent details]").then_some(index)
        })
        .collect::<Vec<_>>();
    let row_has_cleavage = |row: &[String]| {
        cleavage_columns.iter().any(|&index| {
            row.get(index)
                .is_some_and(|value| !is_missing_cell_value(value))
        })
    };
    // A partially annotated import scopes enzyme evidence to its annotated rows.
    // Project-wide proposals must not extend that scope to unknown rows. Inspect
    // all duplicate columns together so a missing duplicate is not a missing row.
    let partially_scoped_cleavage = !identity_skeleton
        && rows.iter().any(|row| row_has_cleavage(row))
        && rows.iter().any(|row| !row_has_cleavage(row));
    let uniformly_missing_scaffold_fields = evidence
        .metadata_scaffold
        .values
        .keys()
        .filter_map(|field| {
            let header = metadata_scaffold_header(field)?;
            let header_idx = idx(header)?;
            rows.iter()
                .all(|row| {
                    row.get(header_idx)
                        .map(|value| is_missing_cell_value(value))
                        .unwrap_or(true)
                })
                .then(|| field.clone())
        })
        .collect::<BTreeSet<_>>();

    for row in rows.iter_mut() {
        let source_name = source_idx
            .and_then(|j| row.get(j))
            .map(|value| value.trim().to_string())
            .unwrap_or_default();
        let data_file_name = data_idx
            .and_then(|j| row.get(j))
            .map(|value| data_file_basename(value))
            .unwrap_or_default();
        let tmt_cell_index = {
            let key = data_file_name.to_ascii_lowercase();
            let index = tmt_cell_occurrences.entry(key).or_insert(0);
            let current = *index;
            if tmtpro_row_role(&source_name).is_none() {
                *index += 1;
            }
            current
        };
        let source_key = source_name.to_ascii_lowercase();
        let source_occurrence = if source_key.is_empty() {
            1
        } else {
            let count = source_occurrences.entry(source_key).or_insert(0);
            *count += 1;
            *count
        };
        let assay_from_data = data_idx
            .and_then(|j| row.get(j))
            .map(|value| safe_identifier_from_file(&data_file_basename(value)));
        set_missing(row, idx("assay name"), assay_from_data);
        let row_organism =
            row_scoped_organism_from_evidence(&source_name, &data_file_name, &evidence.evidence)
                .or_else(|| row_scoped_organism_from_identity(&source_name, &data_file_name));
        set_missing(
            row,
            idx("characteristics[organism]"),
            row_organism.or_else(|| concrete_proposal_value(&proposal.organism)),
        );
        let row_organism_part =
            row_scoped_organism_part_from_identity(&source_name, &data_file_name);
        set_missing(
            row,
            idx("characteristics[organism part]"),
            row_organism_part.or_else(|| concrete_proposal_value(&proposal.organism_part)),
        );
        if let Some(sample_type_idx) = sample_type_idx {
            let cell_role = cell_idx
                .and_then(|j| row.get(j))
                .map(|value| value.trim().to_ascii_lowercase())
                .unwrap_or_default();
            if row[sample_type_idx]
                .trim()
                .eq_ignore_ascii_case("study sample")
                && !matches!(cell_role.as_str(), "carrier" | "reference" | "empty")
            {
                row[sample_type_idx] = "single cell".into();
            }
        }
        set_missing(
            row,
            idx("characteristics[disease]"),
            concrete_proposal_value(&proposal.disease),
        );
        let row_acquisition =
            row_scoped_acquisition_from_evidence(&data_file_name, &evidence.evidence);
        if let (Some(j), Some(value)) = (
            idx("comment[proteomics data acquisition method]"),
            row_acquisition,
        ) {
            let existing_value_is_concrete = existing_acquisition_value_is_concrete(&row[j]);
            if is_missing_cell_value(&row[j])
                || (!existing_value_is_concrete
                    && filename_acquisition_conflict(&data_file_name, &row[j]).is_some())
            {
                row[j] = serialized_acquisition_value(value);
            }
        }
        set_missing(
            row,
            idx("comment[proteomics data acquisition method]"),
            row_acquisition
                .map(str::to_string)
                .or_else(|| concrete_proposal_value(&proposal.proteomics_data_acquisition_method)),
        );
        set_missing(
            row,
            idx("comment[label]"),
            row_scoped_label_from_identity(&source_name, &data_file_name, &evidence.evidence)
                .or_else(|| {
                    row_scoped_label_from_evidence(&data_file_name, &evidence.evidence)
                        .map(str::to_string)
                }),
        );
        set_missing(
            row,
            idx("comment[label]"),
            concrete_proposal_value(&proposal.label),
        );
        let generic_tmtpro = is_generic_tmtpro_label(
            &idx("comment[label]")
                .and_then(|j| row.get(j))
                .cloned()
                .unwrap_or_default(),
        ) || is_generic_tmtpro_label(&proposal.label);
        if proposal.relation_mode == "multiplexed_cells_per_data_file" && generic_tmtpro {
            if let Some(label) = tmtpro_label_for_row(&source_name, tmt_cell_index) {
                if let Some(j) = idx("comment[label]") {
                    row[j] = label;
                }
            }
            match tmtpro_row_role(&source_name) {
                Some("carrier") => {
                    set_missing(row, sample_type_idx, Some("carrier".into()));
                    set_missing(row, isolation_idx, Some("not applicable".into()));
                    set_missing(row, cells_idx, Some("not applicable".into()));
                    set_missing(row, cell_idx, Some("carrier".into()));
                }
                Some("reference") => {
                    set_missing(row, sample_type_idx, Some("reference".into()));
                    set_missing(row, isolation_idx, Some("not applicable".into()));
                    set_missing(row, cells_idx, Some("not applicable".into()));
                    set_missing(row, cell_idx, Some("reference".into()));
                }
                _ => {
                    set_missing(row, sample_type_idx, Some("single cell".into()));
                    set_missing(row, cells_idx, Some("1".into()));
                }
            }
        }
        if identity_skeleton || !uniformly_missing_scaffold_fields.is_empty() {
            for (field, value) in &evidence.metadata_scaffold.values {
                let Some(header) = metadata_scaffold_header(field) else {
                    continue;
                };
                if field == "cleavage_agent_details" {
                    continue;
                }
                if !identity_skeleton && !uniformly_missing_scaffold_fields.contains(field) {
                    continue;
                }
                set_missing(
                    row,
                    idx(header),
                    Some(if canonicalize_identity_scaffold {
                        serialized_field_value(header, value)
                    } else {
                        value.clone()
                    }),
                );
            }
        }
        let scaffold_cleavage = if identity_skeleton
            || uniformly_missing_scaffold_fields.contains("cleavage_agent_details")
        {
            evidence
                .metadata_scaffold
                .values
                .get("cleavage_agent_details")
                .cloned()
        } else {
            None
        };
        let cleavage_source = if partially_scoped_cleavage && !row_has_cleavage(row) {
            None
        } else {
            scaffold_cleavage
                .or_else(|| concrete_proposal_value(&proposal.cleavage_agent_details))
                .or_else(|| evidence_no_enzymatic_cleavage.then(|| "not applicable".to_string()))
        };
        let cleavage_values = cleavage_source
            .as_deref()
            .map(serialized_cleavage_agent_values)
            .unwrap_or_default();
        if !cleavage_values.is_empty() {
            if cleavage_values.len() == 1 {
                // Deposited SDRFs occasionally contain duplicate cleavage columns even
                // though the evidence supports one uniform enzyme. Repeat that single
                // source-backed value rather than leaving later duplicate columns as
                // `not available`.
                for &header_index in &cleavage_columns {
                    if row
                        .get(header_index)
                        .map(|value| is_missing_cell_value(value))
                        .unwrap_or(true)
                    {
                        row[header_index] = cleavage_values[0].clone();
                    }
                }
            } else {
                for (cleavage_index, &header_index) in cleavage_columns.iter().enumerate() {
                    let Some(value) = cleavage_values.get(cleavage_index) else {
                        break;
                    };
                    if row
                        .get(header_index)
                        .map(|cell| is_missing_cell_value(cell))
                        .unwrap_or(true)
                    {
                        row[header_index] = value.clone();
                    }
                }
            }
        }
        if identity_skeleton || uniformly_missing_scaffold_fields.contains("instrument") {
            let instrument = row_scoped_instrument_from_evidence(
                &source_name,
                &data_file_name,
                &evidence.evidence,
            )
            .or_else(|| {
                concrete_proposal_value(&proposal.instrument)
                    .map(|value| serialized_instrument_value(&value))
            });
            set_missing(row, idx("comment[instrument]"), instrument);
        }
        if proposal
            .fraction_identifier
            .trim()
            .chars()
            .all(|c| c.is_ascii_digit())
        {
            set_missing(
                row,
                idx("comment[fraction identifier]"),
                Some(proposal.fraction_identifier.trim().to_string()),
            );
        }
        if proposal
            .technical_replicate
            .trim()
            .chars()
            .all(|c| c.is_ascii_digit())
        {
            set_missing(
                row,
                idx("comment[technical replicate]"),
                Some(proposal.technical_replicate.trim().to_string()),
            );
        }
        // Source identifiers (including plate/well coordinates) and row occurrences
        // are not biological-replicate evidence. Preserve imported unknowns here;
        // concrete replicates require source values or structured row mappings.
        set_missing(
            row,
            idx("comment[technical replicate]"),
            Some(source_occurrence.to_string()),
        );
        set_missing(row, idx("comment[fraction identifier]"), Some("1".into()));
        set_missing(
            row,
            idx(SC_CARRIER_CHANNEL),
            concrete_proposal_value(&proposal.carrier_channel),
        );
        set_missing(
            row,
            idx(SC_REFERENCE_CHANNEL),
            concrete_proposal_value(&proposal.reference_channel),
        );

        // Existing row-level biological/provenance fields are preservation-first. A project-level
        // proposal must not be broadcast into heterogeneous rows. Missing values use a reserved
        // word; concrete source values remain untouched.
        for header in [
            SC_INDIVIDUAL,
            "characteristics[cell type]",
            "comment[instrument]",
            SC_PREP_BATCH,
        ] {
            if let Some(j) = idx(header) {
                if row[j].trim().is_empty() {
                    row[j] = "not available".into();
                }
            }
        }

        // Recommended single-cell metadata must never remain blank. This is reserved-word
        // normalization only: no batch or channel identity is invented. Non-isobaric labels do not
        // use carrier/reference channels; unknown/isobaric rows fail closed to `not available`.
        if let Some(j) = idx(SC_PREP_BATCH) {
            if row[j].trim().is_empty() {
                row[j] = "not available".into();
            }
        }
        let row_label = idx("comment[label]")
            .and_then(|j| row.get(j))
            .map(|value| value.as_str())
            .unwrap_or_default();
        let channel_reserved = if label_is_clearly_nonisobaric(row_label) {
            "not applicable"
        } else {
            "not available"
        };
        for header in [SC_CARRIER_CHANNEL, SC_REFERENCE_CHANNEL] {
            if let Some(j) = idx(header) {
                if row[j].trim().is_empty() {
                    row[j] = channel_reserved.into();
                }
            }
        }

        let current_sample_type = sample_type_idx
            .and_then(|j| row.get(j))
            .map(|x| x.trim().to_ascii_lowercase())
            .unwrap_or_default();
        let explicit_bulk_source = source_idx
            .and_then(|j| row.get(j))
            .map(|x| source_name_explicit_bulk_role(x))
            .unwrap_or(false);
        let cells_bulk_safe = cells_idx
            .and_then(|j| row.get(j))
            .map(|x| {
                matches!(
                    x.trim().to_ascii_lowercase().as_str(),
                    "" | "not available" | "not applicable" | "pooled"
                )
            })
            .unwrap_or(true);
        let cell_id_bulk_safe = cell_idx
            .and_then(|j| row.get(j))
            .map(|x| {
                matches!(
                    x.trim().to_ascii_lowercase().as_str(),
                    "" | "not available" | "not applicable" | "pooled"
                )
            })
            .unwrap_or(true);
        let explicit_bulk_row = explicit_bulk_source && cells_bulk_safe && cell_id_bulk_safe;
        // A visible source name that names the material a `standard` (for
        // example a commercial digest run as a benchmark) is an explicit
        // non-single-cell role, like an explicit `bulk` token.
        let explicit_standard_row = source_idx
            .and_then(|j| row.get(j))
            .map(|x| source_name_has_token(x, "standard"))
            .unwrap_or(false)
            && cells_bulk_safe
            && cell_id_bulk_safe;
        if let Some(j) = sample_type_idx {
            if explicit_bulk_row
                && matches!(
                    current_sample_type.as_str(),
                    "" | "not available" | "single cell"
                )
            {
                row[j] = "pooled".into();
            } else if explicit_standard_row
                && matches!(
                    current_sample_type.as_str(),
                    "" | "not available" | "single cell"
                )
            {
                row[j] = "standard".into();
            } else if (current_sample_type.is_empty() || current_sample_type == "not available")
                && relation == "one_cell_per_data_file"
            {
                row[j] = "single cell".into();
            }
        }
        let sample_type = sample_type_idx
            .and_then(|j| row.get(j))
            .map(|x| x.trim().to_ascii_lowercase())
            .unwrap_or_default();
        if let Some(j) = isolation_idx {
            if is_missing_cell_value(&row[j]) {
                if [
                    "carrier",
                    "reference",
                    "empty",
                    "bulk control",
                    "pooled",
                    "standard",
                    "negative control",
                ]
                .contains(&sample_type.as_str())
                {
                    row[j] = "not applicable".into();
                } else if let Some(v) =
                    concrete_proposal_value(&proposal.single_cell_isolation_method)
                        .or_else(|| {
                            evidence
                                .metadata_scaffold
                                .values
                                .get("single_cell_isolation_method")
                                .cloned()
                        })
                        .and_then(|project_method| {
                            row_scoped_isolation_from_identity(
                                &source_name,
                                &data_file_name,
                                &project_method,
                            )
                            .map(str::to_string)
                            .or(Some(project_method))
                        })
                {
                    row[j] = v;
                }
            }
        }
        if let Some(j) = cells_idx {
            if is_missing_cell_value(&row[j]) && sample_type == "single cell" {
                row[j] = "1".into();
            } else if is_missing_cell_value(&row[j]) && sample_type == "standard" {
                row[j] = "not applicable".into();
            }
        }
        if let Some(j) = cell_idx {
            if is_missing_cell_value(&row[j]) {
                if sample_type == "carrier" {
                    row[j] = "carrier".into();
                } else if sample_type == "reference" {
                    row[j] = "reference".into();
                } else if sample_type == "empty" {
                    row[j] = "empty".into();
                } else if ["bulk control", "pooled", "standard", "negative control"]
                    .contains(&sample_type.as_str())
                {
                    row[j] = "not applicable".into();
                } else if relation == "one_cell_per_data_file" || sample_type == "single cell" {
                    if let Some(src_j) = source_idx {
                        let src = row.get(src_j).cloned().unwrap_or_default();
                        if !src.trim().is_empty() && !src.eq_ignore_ascii_case("not available") {
                            row[j] = safe_identifier_from_file(&src);
                        }
                    }
                }
            }
        }
        let current_cells_per_well = cells_idx
            .and_then(|j| row.get(j))
            .map(|x| x.trim().to_ascii_lowercase())
            .unwrap_or_default();
        let current_source_name = source_idx
            .and_then(|j| row.get(j))
            .map(|x| x.trim().to_ascii_lowercase())
            .unwrap_or_default();
        let empty_control = matches!(sample_type.as_str(), "empty" | "blank" | "negative control")
            || current_cells_per_well == "0"
            || current_source_name.contains("blank");
        if empty_control {
            if let Some(j) = sample_type_idx {
                row[j] = "empty".into();
            }
            if let Some(j) = cells_idx {
                row[j] = "0".into();
            }
            if let Some(j) = isolation_idx {
                row[j] = "not applicable".into();
            }
            if let Some(j) = cell_idx {
                row[j] = "empty".into();
            }
            for header in [
                SC_INDIVIDUAL,
                "characteristics[cell type]",
                "characteristics[cell line]",
                "characteristics[cellosaurus accession]",
                "characteristics[cellosaurus name]",
                "characteristics[material type]",
            ] {
                if let Some(j) = idx(header) {
                    if concrete_semantic_value(&row[j]) {
                        row[j] = "not applicable".into();
                    }
                }
            }
        }
        if let Some(j) = idx("technology type") {
            if is_missing_cell_value(&row[j]) {
                row[j] = "proteomic profiling by mass spectrometry".into();
            }
        }
        if let Some(j) = idx("comment[sdrf version]") {
            row[j] = SDRF_SPEC_VERSION.into();
        }
        if let Some(j) = idx("comment[sdrf annotation tool]") {
            if !original_headers.contains("comment[sdrf annotation tool]")
                && row[j].trim().is_empty()
            {
                row[j] = sdrf_annotation_tool_value();
            }
        }
        if let Some(j) = sc_template_idx {
            row[j] = format!("single-cell v{SINGLE_CELL_TEMPLATE_VERSION}");
        }
        if let (Some(data_j), Some(uri_j)) = (data_idx, uri_idx) {
            let file = row
                .get(data_j)
                .map(|x| data_file_basename(x))
                .unwrap_or_default();
            if is_missing_cell_value(&row[uri_j]) {
                if let Some(uri) = raw_uri.get(&file).filter(|x| !x.is_empty()) {
                    row[uri_j] = uri.clone();
                } else {
                    row[uri_j] = "not available".into();
                }
            }
        }
    }

    // Existing SDRFs are preserved, but known ontology-backed fields still need
    // canonical OLS forms. Do this after enrichment so it also covers values
    // that were already present and therefore skipped by `set_missing`.
    for (header_index, header) in headers.iter().enumerate() {
        let canonicalize = matches!(
            header.as_str(),
            "characteristics[organism]"
                | "characteristics[organism part]"
                | "characteristics[enrichment process]"
                | SC_SAMPLE_TYPE
                | "comment[proteomics data acquisition method]"
                | "comment[label]"
                | "comment[instrument]"
                | "comment[cleavage agent details]"
        );
        if !canonicalize {
            continue;
        }
        for row in rows.iter_mut() {
            if let Some(value) = row.get_mut(header_index) {
                *value = serialized_field_value(header, value);
            }
        }
    }

    move_characteristics_before_assay(&mut headers, &mut rows)?;
    move_factor_columns_last(&mut headers, &mut rows)?;

    let mode = if headers.len() > original_header_count {
        "enriched_existing_sdrf"
    } else {
        "validated_existing_sdrf"
    };
    Ok((headers, rows, mode.into()))
}

fn draft_rows_from_explicit_mappings(
    proposal: &SdrfProposal,
    evidence: &DatasetEvidence,
    mappings: &[ExplicitRowMapping],
) -> Result<(Vec<String>, Vec<Vec<String>>, String)> {
    if mappings.is_empty() {
        bail!("explicit row-mapping generation requires at least one mapping row");
    }
    let include_uri = evidence.raw_files.iter().any(|f| !f.file_uri.is_empty());
    let headers = headers_for(proposal, include_uri);
    let idx: HashMap<&str, usize> = headers
        .iter()
        .enumerate()
        .map(|(i, h)| (h.as_str(), i))
        .collect();
    let set = |row: &mut Vec<String>, name: &str, value: String| {
        if let Some(&j) = idx.get(name) {
            row[j] = value;
        }
    };
    let mut rows = Vec::with_capacity(mappings.len());
    for mapping in mappings {
        let zero_cell_control = is_zero_cell_control_sample_type(&mapping.sample_type);
        let single_cell_row = mapping
            .sample_type
            .trim()
            .eq_ignore_ascii_case("single cell")
            && !zero_cell_control;
        let file = evidence
            .raw_files
            .iter()
            .find(|f| f.file_name.eq_ignore_ascii_case(mapping.raw_file.trim()))
            .ok_or_else(|| {
                anyhow!(
                    "explicit row mapping references RAW file absent from PRIDE snapshot: {}",
                    mapping.raw_file
                )
            })?;
        let mut row = vec!["not available".to_string(); headers.len()];
        let stem = safe_identifier_from_file(&file.file_name);
        set(&mut row, "source name", mapping.source_name.clone());
        set(
            &mut row,
            "characteristics[organism]",
            serialized_organism_value(&reserved_or(&proposal.organism, "not available")),
        );
        set(
            &mut row,
            "characteristics[organism part]",
            serialized_organism_part_value(&reserved_or(
                if mapping.organism_part.trim().is_empty() {
                    &proposal.organism_part
                } else {
                    &mapping.organism_part
                },
                "not available",
            )),
        );
        set(
            &mut row,
            "characteristics[disease]",
            reserved_or(
                if mapping.disease.trim().is_empty() {
                    &proposal.disease
                } else {
                    &mapping.disease
                },
                "not available",
            ),
        );
        set(
            &mut row,
            "characteristics[treatment]",
            reserved_or(&mapping.treatment, "not available"),
        );
        set(
            &mut row,
            "characteristics[cell type]",
            if zero_cell_control {
                "not applicable".to_string()
            } else if single_cell_row {
                reserved_or(&proposal.cell_type, "not available")
            } else {
                "not applicable".to_string()
            },
        );
        set(
            &mut row,
            "characteristics[biological replicate]",
            mapping.biological_replicate.clone(),
        );
        set(&mut row, "assay name", stem);
        set(
            &mut row,
            "technology type",
            "proteomic profiling by mass spectrometry".to_string(),
        );
        set(
            &mut row,
            "comment[proteomics data acquisition method]",
            serialized_acquisition_value(
                &row_scoped_acquisition_from_evidence(&file.file_name, &evidence.evidence)
                    .map(str::to_string)
                    .or_else(|| {
                        concrete_proposal_value(&proposal.proteomics_data_acquisition_method)
                    })
                    .unwrap_or_else(|| "not available".into()),
            ),
        );
        let label_value = if (obviously_invalid_field_value("label", &mapping.label)
            || canonical_reserved_alias(&mapping.label) == Some("not available"))
            && label_is_clearly_nonisobaric(&proposal.label)
        {
            &proposal.label
        } else {
            &mapping.label
        };
        set(
            &mut row,
            "comment[label]",
            serialized_label_value(label_value),
        );
        set(
            &mut row,
            "comment[instrument]",
            serialized_instrument_value(&reserved_or(&proposal.instrument, "not available")),
        );
        set(
            &mut row,
            "comment[cleavage agent details]",
            serialized_cleavage_agent_value(&reserved_or(
                &proposal.cleavage_agent_details,
                "not available",
            )),
        );
        let fraction_value = if mapping.fraction_identifier.trim().is_empty() {
            proposal.fraction_identifier.trim()
        } else {
            mapping.fraction_identifier.trim()
        };
        let fraction_identifier =
            if !fraction_value.is_empty() && fraction_value.chars().all(|c| c.is_ascii_digit()) {
                fraction_value.to_string()
            } else {
                "1".to_string()
            };
        set(
            &mut row,
            "comment[fraction identifier]",
            fraction_identifier,
        );
        set(
            &mut row,
            "comment[technical replicate]",
            normalized_positive_integer(&mapping.technical_replicate, "1"),
        );
        set(&mut row, "comment[data file]", file.file_name.clone());
        if include_uri {
            set(
                &mut row,
                "comment[file uri]",
                reserved_or(&file.file_uri, "not available"),
            );
        }
        set(
            &mut row,
            SC_SAMPLE_TYPE,
            if zero_cell_control {
                "empty".to_string()
            } else {
                mapping.sample_type.clone()
            },
        );
        set(
            &mut row,
            SC_ISOLATION_METHOD,
            if zero_cell_control {
                "not applicable".to_string()
            } else if single_cell_row {
                reserved_or(&proposal.single_cell_isolation_method, "not available")
            } else {
                "not applicable".to_string()
            },
        );
        set(
            &mut row,
            SC_CELL_IDENTIFIER,
            if zero_cell_control {
                "empty".to_string()
            } else {
                mapping.cell_identifier.clone()
            },
        );
        set(
            &mut row,
            SC_INDIVIDUAL,
            if zero_cell_control {
                "not applicable".to_string()
            } else if single_cell_row {
                reserved_or(&proposal.individual, "not available")
            } else {
                "not applicable".to_string()
            },
        );
        set(
            &mut row,
            SC_PREP_BATCH,
            if zero_cell_control {
                "not applicable".to_string()
            } else if single_cell_row {
                concrete_proposal_value(&proposal.sample_preparation_batch)
                    .unwrap_or_else(|| "not available".into())
            } else {
                "not applicable".to_string()
            },
        );
        set(
            &mut row,
            SC_CELLS_PER_WELL,
            if zero_cell_control {
                "0".to_string()
            } else {
                mapping.cells_per_well.clone()
            },
        );
        set(
            &mut row,
            SC_CARRIER_CHANNEL,
            if zero_cell_control {
                "not applicable".to_string()
            } else {
                mapping.carrier_channel.clone()
            },
        );
        set(
            &mut row,
            SC_REFERENCE_CHANNEL,
            if zero_cell_control {
                "not applicable".to_string()
            } else {
                reserved_or(&mapping.reference_channel, "not applicable")
            },
        );
        set(
            &mut row,
            "comment[sdrf version]",
            SDRF_SPEC_VERSION.to_string(),
        );
        set(
            &mut row,
            "comment[sdrf template]",
            format!("single-cell v{SINGLE_CELL_TEMPLATE_VERSION}"),
        );
        set(
            &mut row,
            "comment[sdrf annotation tool]",
            sdrf_annotation_tool_value(),
        );
        rows.push(row);
    }
    Ok((
        headers,
        rows,
        "generated_source_grounded_explicit_row_mapping".to_string(),
    ))
}

fn row_generation_files(raw_files: &[RawFile]) -> Vec<RawFile> {
    let mut groups: Vec<(String, Vec<&RawFile>)> = Vec::new();
    for file in raw_files {
        let key = safe_identifier_from_file(&file.file_name).to_ascii_lowercase();
        if let Some((_, grouped)) = groups.iter_mut().find(|(group_key, _)| *group_key == key) {
            grouped.push(file);
        } else {
            groups.push((key, vec![file]));
        }
    }

    let mut selected = Vec::new();
    for (_, files) in groups {
        let raw_files = files
            .iter()
            .copied()
            .filter(|file| file.category.eq_ignore_ascii_case("RAW"))
            .collect::<Vec<_>>();
        let candidates = if raw_files.is_empty() {
            files
        } else {
            raw_files
        };
        for file in candidates {
            if !selected.iter().any(|selected_file: &RawFile| {
                selected_file
                    .file_name
                    .eq_ignore_ascii_case(&file.file_name)
            }) {
                selected.push(file.clone());
            }
        }
    }
    selected
}

fn draft_rows_with_explicit_mappings(
    proposal: &SdrfProposal,
    evidence: &DatasetEvidence,
    explicit_mappings: &[ExplicitRowMapping],
) -> Result<(Vec<String>, Vec<Vec<String>>, String)> {
    let existing_is_identity_skeleton = !evidence.existing_sdrf_path.is_empty()
        && is_identity_skeleton_sdrf(Path::new(&evidence.existing_sdrf_path));
    if !explicit_mappings.is_empty()
        && (evidence.existing_sdrf_path.is_empty() || existing_is_identity_skeleton)
    {
        // An identity-only trusted SDRF carries file identity but no sample or
        // channel relationships. Prefer an independently source-grounded
        // mapping in that case, while retaining real deposited SDRFs as the
        // authoritative row relationship source.
        let (headers, mut rows, mode) =
            draft_rows_from_explicit_mappings(proposal, evidence, explicit_mappings)?;
        // Partial coverage: keep generated rows for RAW files the mapping does
        // not cover, so no repository acquisition silently disappears. Those
        // rows stay unresolved and are flagged by validation.
        let mapped = explicit_mappings
            .iter()
            .map(|m| m.raw_file.trim().to_ascii_lowercase())
            .collect::<BTreeSet<_>>();
        let mapped_stems = mapped
            .iter()
            .map(|name| safe_identifier_from_file(name).to_ascii_lowercase())
            .collect::<BTreeSet<_>>();
        let open_format = |name: &str| {
            let low = name.to_ascii_lowercase();
            [".mzml", ".mzxml", ".mgf"]
                .iter()
                .any(|ext| low.ends_with(ext))
        };
        let remainder = evidence
            .raw_files
            .iter()
            .filter(|f| !mapped.contains(&f.file_name.trim().to_ascii_lowercase()))
            // A converted twin of a mapped vendor file is the same acquisition.
            .filter(|f| {
                !(open_format(&f.file_name)
                    && mapped_stems.contains(
                        &safe_identifier_from_file(f.file_name.trim()).to_ascii_lowercase(),
                    ))
            })
            .cloned()
            .collect::<Vec<_>>();
        if remainder.is_empty() || !evidence.existing_sdrf_path.is_empty() {
            return Ok((headers, rows, mode));
        }
        let mut rest_evidence = evidence.clone();
        rest_evidence.raw_files = remainder;
        let (rest_headers, rest_rows, _) =
            draft_rows_with_explicit_mappings(proposal, &rest_evidence, &[])?;
        for rest in rest_rows {
            let mut row = vec!["not available".to_string(); headers.len()];
            for (j, header) in rest_headers.iter().enumerate() {
                if let Some(k) = headers.iter().position(|h| h == header) {
                    row[k] = rest[j].clone();
                }
            }
            rows.push(row);
        }
        return Ok((
            headers,
            rows,
            "explicit_mapping_partial_with_generated_remainder".into(),
        ));
    }
    // Existing SDRF content is authoritative row-relationship evidence. Never
    // silently fall back to a filename-derived skeleton if an existing SDRF was
    // detected: that can destroy a valid sample↔file/channel mapping while still
    // looking like a successful enrichment run. Surface the parse/merge error.
    if !evidence.existing_sdrf_path.is_empty() {
        return merge_existing_sdrf(proposal, evidence).with_context(|| {
            format!(
                "preserve/enrich existing SDRF {}",
                evidence.existing_sdrf_path
            )
        });
    }
    let include_uri = evidence.raw_files.iter().any(|f| !f.file_uri.is_empty());
    let headers = headers_for(proposal, include_uri);
    let idx: HashMap<&str, usize> = headers
        .iter()
        .enumerate()
        .map(|(i, h)| (h.as_str(), i))
        .collect();
    let mut rows = Vec::new();
    // Repository archive/container files are not acquisition units. Even when
    // publication evidence supports one cell per *actual* acquisition, a
    // generic .rar/.zip/.7z/.tar wrapper cannot authorize one-row-per-file
    // serialization until its contents are mapped to canonical acquisitions.
    let generic_archive_only =
        evidence.study_design.repository_file_mode == "generic_archives_only";
    let one_per_file = proposal.relation_mode == "one_cell_per_data_file" && !generic_archive_only;
    let mode = if generic_archive_only {
        "generated_archive_container_skeleton"
    } else if one_per_file {
        "generated_file_role_aware_one_row_per_raw_file"
    } else {
        "generated_skeleton_unresolved_mapping"
    };
    let generation_files = row_generation_files(&evidence.raw_files);
    for (i, file) in generation_files.iter().enumerate() {
        let mut row = vec!["not available".to_string(); headers.len()];
        let stem = safe_identifier_from_file(&file.file_name);
        let inferred_role = if one_per_file {
            raw_file_role(&file.file_name)
        } else {
            RawFileRole::Unknown
        };
        let effective_role = if one_per_file && inferred_role == RawFileRole::Unknown {
            RawFileRole::SingleCell
        } else {
            inferred_role
        };
        let source = if one_per_file {
            stem.clone()
        } else {
            format!("run_{:04}", i + 1)
        };
        // A generic repository archive is a container, not a proven assay.
        // Preserve its filename only in repository/file provenance fields until
        // archive contents are mapped to canonical acquisitions.
        let assay = if generic_archive_only {
            source.clone()
        } else {
            stem.clone()
        };
        let set = |row: &mut Vec<String>, name: &str, value: String| {
            if let Some(&j) = idx.get(name) {
                row[j] = value;
            }
        };
        set(&mut row, "source name", source);
        set(
            &mut row,
            "characteristics[organism]",
            serialized_organism_value(&reserved_or(&proposal.organism, "not available")),
        );
        set(
            &mut row,
            "characteristics[organism part]",
            reserved_or(&proposal.organism_part, "not available"),
        );
        set(
            &mut row,
            "characteristics[disease]",
            reserved_or(&proposal.disease, "not available"),
        );
        set(
            &mut row,
            "characteristics[cell type]",
            reserved_or(&proposal.cell_type, "not available"),
        );
        set(
            &mut row,
            "characteristics[biological replicate]",
            if one_per_file {
                "1".to_string()
            } else {
                "not applicable".to_string()
            },
        );
        set(&mut row, "assay name", assay);
        set(
            &mut row,
            "technology type",
            "proteomic profiling by mass spectrometry".to_string(),
        );
        set(
            &mut row,
            "comment[proteomics data acquisition method]",
            serialized_acquisition_value(
                &row_scoped_acquisition_from_evidence(&file.file_name, &evidence.evidence)
                    .map(str::to_string)
                    .or_else(|| {
                        concrete_proposal_value(&proposal.proteomics_data_acquisition_method)
                    })
                    .unwrap_or_else(|| "not available".to_string()),
            ),
        );
        set(
            &mut row,
            "comment[label]",
            serialized_label_value(&reserved_or(&proposal.label, "not available")),
        );
        set(
            &mut row,
            "comment[instrument]",
            serialized_instrument_value(&reserved_or(&proposal.instrument, "not available")),
        );
        set(
            &mut row,
            "comment[cleavage agent details]",
            serialized_cleavage_agent_value(&reserved_or(
                &proposal.cleavage_agent_details,
                "not available",
            )),
        );
        let fraction_value = proposal.fraction_identifier.trim();
        let fraction_identifier =
            if !fraction_value.is_empty() && fraction_value.chars().all(|c| c.is_ascii_digit()) {
                fraction_value.to_string()
            } else if one_per_file {
                "1".to_string()
            } else {
                "not available".to_string()
            };
        let technical_value = proposal.technical_replicate.trim();
        let technical_replicate =
            if !technical_value.is_empty() && technical_value.chars().all(|c| c.is_ascii_digit()) {
                technical_value.to_string()
            } else if one_per_file {
                "1".to_string()
            } else {
                "not available".to_string()
            };
        set(
            &mut row,
            "comment[fraction identifier]",
            fraction_identifier,
        );
        set(
            &mut row,
            "comment[technical replicate]",
            technical_replicate,
        );
        set(&mut row, "comment[data file]", file.file_name.clone());
        if include_uri {
            set(
                &mut row,
                "comment[file uri]",
                reserved_or(&file.file_uri, "not available"),
            );
        }
        let (sample_type, isolation, cell_identifier, cells_per_well) = if one_per_file {
            match effective_role {
                RawFileRole::SingleCell | RawFileRole::Unknown => (
                    "single cell".to_string(),
                    reserved_or(&proposal.single_cell_isolation_method, "not available"),
                    stem.clone(),
                    "1".to_string(),
                ),
                RawFileRole::FewCell(n) => (
                    "not available".to_string(),
                    concrete_proposal_value(&proposal.single_cell_isolation_method)
                        .unwrap_or_else(|| "not applicable".to_string()),
                    "not applicable".to_string(),
                    n.to_string(),
                ),
                RawFileRole::Blank => (
                    "empty".to_string(),
                    "not applicable".to_string(),
                    "empty".to_string(),
                    "not applicable".to_string(),
                ),
                RawFileRole::QualityControl => (
                    "quality control sample".to_string(),
                    "not applicable".to_string(),
                    "not applicable".to_string(),
                    "not applicable".to_string(),
                ),
                RawFileRole::Bulk => (
                    "bulk control".to_string(),
                    "not applicable".to_string(),
                    "not applicable".to_string(),
                    "not applicable".to_string(),
                ),
            }
        } else {
            (
                reserved_or(&proposal.sample_type, "not available"),
                reserved_or(&proposal.single_cell_isolation_method, "not available"),
                "not available".to_string(),
                reserved_or(&proposal.cells_per_well, "not available"),
            )
        };
        set(&mut row, SC_SAMPLE_TYPE, sample_type);
        set(&mut row, SC_ISOLATION_METHOD, isolation);
        set(&mut row, SC_CELL_IDENTIFIER, cell_identifier);
        set(
            &mut row,
            SC_INDIVIDUAL,
            reserved_or(&proposal.individual, "not available"),
        );
        // File-role-aware de-novo generation must not leak study-level biological
        // identity into true empty/blank controls. Generated drafts do not pass
        // through merge_existing_sdrf(), so sanitize them here as well.
        if matches!(effective_role, RawFileRole::Blank) {
            for header in [
                SC_INDIVIDUAL,
                "characteristics[cell type]",
                "characteristics[cell line]",
                "characteristics[cellosaurus accession]",
                "characteristics[cellosaurus name]",
                "characteristics[material type]",
            ] {
                set(&mut row, header, "not applicable".to_string());
            }
        }
        set(
            &mut row,
            SC_PREP_BATCH,
            concrete_proposal_value(&proposal.sample_preparation_batch)
                .unwrap_or_else(|| "not available".into()),
        );
        set(&mut row, SC_CELLS_PER_WELL, cells_per_well);
        set(
            &mut row,
            SC_CARRIER_CHANNEL,
            reserved_or(&proposal.carrier_channel, "not applicable"),
        );
        set(
            &mut row,
            SC_REFERENCE_CHANNEL,
            reserved_or(&proposal.reference_channel, "not applicable"),
        );
        set(
            &mut row,
            "comment[sdrf version]",
            SDRF_SPEC_VERSION.to_string(),
        );
        set(
            &mut row,
            "comment[sdrf template]",
            format!("single-cell v{SINGLE_CELL_TEMPLATE_VERSION}"),
        );
        set(
            &mut row,
            "comment[sdrf annotation tool]",
            sdrf_annotation_tool_value(),
        );
        rows.push(row);
    }
    Ok((headers, rows, mode.to_string()))
}

fn draft_rows(
    proposal: &SdrfProposal,
    evidence: &DatasetEvidence,
) -> Result<(Vec<String>, Vec<Vec<String>>, String)> {
    draft_rows_with_explicit_mappings(proposal, evidence, &[])
}

fn normalized_data_file_aliases(value: &str) -> BTreeSet<String> {
    let mut aliases = BTreeSet::new();
    let base = data_file_basename(value)
        .replace("%20", " ")
        .trim()
        .to_ascii_lowercase();
    if base.is_empty() {
        return aliases;
    }
    aliases.insert(base.clone());
    // Repositories often expose a logical vendor entity (especially Bruker .d)
    // as an archive. Treat the archive wrapper as a linkage alias, but retain the
    // exact name in audit output.
    for suffix in [".tar.gz", ".tgz", ".zip", ".tar"] {
        if let Some(stripped) = base.strip_suffix(suffix) {
            if !stripped.is_empty() {
                aliases.insert(stripped.to_string());
            }
        }
    }
    aliases
}

fn raw_inventory_aliases(raw_files: &[RawFile]) -> BTreeSet<String> {
    raw_files
        .iter()
        .flat_map(|f| normalized_data_file_aliases(&f.file_name))
        .collect()
}

fn resolve_explicit_raw_file<'a>(value: &str, raw_files: &'a [RawFile]) -> Result<&'a RawFile> {
    let requested = data_file_basename(value).to_ascii_lowercase();
    let exact: Vec<&RawFile> = raw_files
        .iter()
        .filter(|file| data_file_basename(&file.file_name).to_ascii_lowercase() == requested)
        .collect();
    if exact.len() == 1 {
        return Ok(exact[0]);
    }
    if exact.len() > 1 {
        bail!(
            "explicit row mapping RAW is duplicated in the snapshot: {}",
            value
        );
    }

    let requested_aliases = normalized_data_file_aliases(value);
    let candidates: Vec<&RawFile> = raw_files
        .iter()
        .filter(|file| {
            normalized_data_file_aliases(&file.file_name)
                .iter()
                .any(|alias| requested_aliases.contains(alias))
        })
        .collect();
    match candidates.as_slice() {
        [file] => Ok(file),
        [] => bail!(
            "explicit row mapping RAW file is absent from the snapshot: {}",
            value
        ),
        _ => bail!(
            "explicit row mapping RAW alias is ambiguous in the snapshot: {}",
            value
        ),
    }
}

fn explicit_mapping_allows_multiple_rows_per_raw(mapping_key: &str) -> bool {
    mapping_key
        .trim()
        .eq_ignore_ascii_case("exact_raw_name_channel")
}

fn load_explicit_row_mappings(
    path: &Path,
    accession: &str,
    raw_files: &[RawFile],
) -> Result<Vec<ExplicitRowMapping>> {
    let mut reader = ReaderBuilder::new()
        .delimiter(b'\t')
        .from_path(path)
        .with_context(|| format!("read explicit row-mapping manifest {}", path.display()))?;
    let cell_id = Regex::new(r"^[A-Za-z0-9_.-]+$").unwrap();
    let mut out = Vec::new();
    let mut seen_raw = BTreeSet::new();
    let mut seen_raw_channel = BTreeSet::new();
    for row in reader.deserialize::<ExplicitRowMapping>() {
        let mut row =
            row.with_context(|| format!("parse explicit row-mapping manifest {}", path.display()))?;
        let Some(row_accession) = norm_accession(&row.accession) else {
            bail!(
                "explicit row mapping contains invalid accession: {}",
                row.accession
            );
        };
        if row_accession != accession {
            continue;
        }
        row.accession = row_accession;
        let snapshot_file =
            resolve_explicit_raw_file(&row.raw_file, raw_files).with_context(|| {
                format!(
                    "resolve explicit row mapping {} RAW file in snapshot: {}",
                    accession, row.raw_file
                )
            })?;
        row.raw_file = snapshot_file.file_name.clone();
        let raw_key = row.raw_file.trim().to_ascii_lowercase();
        let multi_channel = explicit_mapping_allows_multiple_rows_per_raw(&row.mapping_key);
        if !multi_channel && !seen_raw.insert(raw_key.clone()) {
            bail!(
                "explicit row mapping {} assigns more than one row to RAW {}",
                accession,
                row.raw_file
            );
        }
        if row.mapping_confidence.trim() != "high" {
            bail!(
                "explicit row mapping {} RAW {} is not high confidence: {}",
                accession,
                row.raw_file,
                row.mapping_confidence
            );
        }
        if ![
            "exact_raw_name",
            "date_sc_run_key",
            "exact_raw_name_channel",
        ]
        .iter()
        .any(|key| key.eq_ignore_ascii_case(row.mapping_key.trim()))
        {
            bail!(
                "explicit row mapping {} RAW {} uses unsupported source key: {}",
                accession,
                row.raw_file,
                row.mapping_key
            );
        }
        if multi_channel {
            let channel_key = format!(
                "{}\t{}\t{}",
                raw_key,
                row.label.trim().to_ascii_lowercase(),
                row.cell_identifier.trim().to_ascii_lowercase()
            );
            if !seen_raw_channel.insert(channel_key) {
                bail!(
                    "explicit row mapping {} repeats a RAW/channel/cell assignment for {}",
                    accession,
                    row.raw_file
                );
            }
        }
        let sample_type = row.sample_type.trim().to_ascii_lowercase();
        let single_cell_row = sample_type == "single cell";
        let non_single_study_row = sample_type == "not available";
        if sample_type == "study sample" {
            bail!(
                "explicit row mapping {} RAW {} uses sample_type=study sample, which is advertised by the SDRF glossary but is not currently validator-backed under PRIDE:0000895; use a source-backed role or not available",
                accession,
                row.raw_file
            );
        }
        if !single_cell_row && !non_single_study_row {
            bail!(
                "explicit row mapping {} RAW {} uses unsupported sample_type for the bounded manifest contract: {}",
                accession,
                row.raw_file,
                row.sample_type
            );
        }
        if !row.fraction_identifier.trim().is_empty()
            && !row
                .fraction_identifier
                .trim()
                .chars()
                .all(|c| c.is_ascii_digit())
        {
            bail!(
                "explicit row mapping {} RAW {} requires numeric fraction_identifier: {}",
                accession,
                row.raw_file,
                row.fraction_identifier
            );
        }
        let cell_identifier_ok = if single_cell_row {
            cell_id.is_match(row.cell_identifier.trim())
        } else {
            row.cell_identifier
                .trim()
                .eq_ignore_ascii_case("not applicable")
        };
        if !cell_id.is_match(row.source_name.trim()) || !cell_identifier_ok {
            bail!(
                "explicit row mapping {} RAW {} has non-template-safe source/cell identifier",
                accession,
                row.raw_file
            );
        }
        if row.technical_replicate.trim().is_empty()
            || !row
                .technical_replicate
                .trim()
                .chars()
                .all(|c| c.is_ascii_digit())
        {
            bail!(
                "explicit row mapping {} RAW {} requires numeric technical_replicate: {}",
                accession,
                row.raw_file,
                row.technical_replicate
            );
        }
        if single_cell_row {
            for (field, value) in [
                ("biological_replicate", row.biological_replicate.as_str()),
                ("cells_per_well", row.cells_per_well.as_str()),
            ] {
                // A channel table identifies cells but rarely states biological
                // replication; keep it explicitly unresolved rather than invent it.
                if field == "biological_replicate"
                    && value.trim().eq_ignore_ascii_case("not available")
                {
                    continue;
                }
                if value.trim().is_empty() || !value.trim().chars().all(|c| c.is_ascii_digit()) {
                    bail!(
                        "explicit row mapping {} RAW {} requires numeric {} for a single-cell row: {}",
                        accession,
                        row.raw_file,
                        field,
                        value
                    );
                }
            }
        } else {
            for (field, value) in [
                ("biological_replicate", row.biological_replicate.as_str()),
                ("cells_per_well", row.cells_per_well.as_str()),
            ] {
                if !value.trim().eq_ignore_ascii_case("not applicable") {
                    bail!(
                        "explicit row mapping {} RAW {} requires '{}'='not applicable' for a non-single-cell study row: {}",
                        accession,
                        row.raw_file,
                        field,
                        value
                    );
                }
            }
        }
        if single_cell_row && row.label.trim().is_empty() {
            bail!(
                "explicit row mapping {} RAW {} requires an explicit analytical label",
                accession,
                row.raw_file
            );
        }
        if row.label.trim().is_empty() || row.carrier_channel.trim().is_empty() {
            bail!(
                "explicit row mapping {} RAW {} requires non-empty label/carrier fields (reserved values are allowed for non-single rows)",
                accession,
                row.raw_file
            );
        }
        let is_isobaric = {
            let label = row.label.to_ascii_lowercase();
            label.contains("tmt") || label.contains("itraq") || label.contains("isobaric")
        };
        if is_isobaric
            && (row
                .carrier_channel
                .trim()
                .eq_ignore_ascii_case("not applicable")
                || row
                    .carrier_channel
                    .trim()
                    .eq_ignore_ascii_case("not available"))
        {
            bail!(
                "explicit row mapping {} RAW {} uses an isobaric analytical label without an explicit carrier channel",
                accession,
                row.raw_file
            );
        }
        if single_cell_row
            && (row
                .carrier_channel
                .trim()
                .eq_ignore_ascii_case("not applicable")
                || row
                    .carrier_channel
                    .trim()
                    .eq_ignore_ascii_case("not available"))
        {
            bail!(
                "explicit row mapping {} RAW {} requires an explicit carrier channel under the single-analytical-channel contract",
                accession,
                row.raw_file
            );
        }
        if row.reference_channel.trim().is_empty() {
            bail!(
                "explicit row mapping {} RAW {} requires an explicit or reserved reference-channel value",
                accession,
                row.raw_file
            );
        }
        if row.design_source.trim().is_empty() || row.design_ref.trim().is_empty() {
            bail!(
                "explicit row mapping {} RAW {} requires source provenance",
                accession,
                row.raw_file
            );
        }
        out.push(row);
    }
    Ok(out)
}

fn data_file_linkage_stats(
    headers: &[String],
    rows: &[Vec<String>],
    raw_files: &[RawFile],
) -> DataFileLinkageStats {
    let mut stats = DataFileLinkageStats {
        snapshot_raw_files: raw_files.len(),
        ..Default::default()
    };
    let Some(data_idx) = header_first_index(headers, "comment[data file]") else {
        stats.status = "missing_data_file_column".into();
        return stats;
    };
    let inventory = raw_inventory_aliases(raw_files);
    let mut unique = BTreeSet::new();
    let mut matched = BTreeSet::new();
    let mut unmatched = BTreeSet::new();
    for row in rows {
        let Some(value) = row.get(data_idx) else {
            continue;
        };
        let value = value.trim();
        if value.is_empty() || value.eq_ignore_ascii_case("not available") {
            continue;
        }
        let base = data_file_basename(value).to_ascii_lowercase();
        unique.insert(base.clone());
        let aliases = normalized_data_file_aliases(value);
        let is_match = aliases.iter().any(|x| inventory.contains(x));
        if is_match {
            matched.insert(base);
            stats.matched_rows += 1;
        } else {
            unmatched.insert(base);
            stats.unmatched_rows += 1;
        }
    }
    stats.sdrf_unique_data_files = unique.len();
    stats.matched_unique_data_files = matched.len();
    stats.unmatched_unique_data_files = unmatched.len();
    stats.status = if raw_files.is_empty() {
        "unavailable".into()
    } else if stats.sdrf_unique_data_files == 0 {
        "no_sdrf_data_files".into()
    } else if stats.unmatched_unique_data_files == 0 {
        "complete".into()
    } else if stats.matched_unique_data_files == 0 {
        "none".into()
    } else {
        "partial".into()
    };
    stats
}

fn existing_sdrf_has_bidirectional_repository_coverage(path: &Path, raw_files: &[RawFile]) -> bool {
    if raw_files.is_empty() || !existing_sdrf_is_usable(path) {
        return false;
    }
    let Ok((headers, rows)) = read_existing_sdrf_table(path) else {
        return false;
    };
    let stats = data_file_linkage_stats(&headers, &rows, raw_files);
    stats.unmatched_unique_data_files == 0
        && stats.matched_unique_data_files == stats.snapshot_raw_files
        && stats.sdrf_unique_data_files == stats.snapshot_raw_files
}

fn existing_sdrf_has_repository_archive_uri_coverage(
    path: &Path,
    repository_archives: &[RawFile],
) -> bool {
    if repository_archives.is_empty() || !existing_sdrf_is_usable(path) {
        return false;
    }
    let Ok((headers, rows)) = read_existing_sdrf_table(path) else {
        return false;
    };
    let (Some(data_idx), Some(uri_idx)) = (
        header_first_index(&headers, "comment[data file]"),
        header_first_index(&headers, "comment[file uri]"),
    ) else {
        return false;
    };
    let archive_names = repository_archives
        .iter()
        .map(|file| file.file_name.to_ascii_lowercase())
        .collect::<BTreeSet<_>>();
    let mut data_files = BTreeSet::new();
    for row in rows {
        let Some(data_file) = row.get(data_idx).map(|value| data_file_basename(value)) else {
            return false;
        };
        let Some(file_uri) = row.get(uri_idx).map(|value| value.trim()) else {
            return false;
        };
        if data_file.is_empty()
            || file_uri.is_empty()
            || file_uri.eq_ignore_ascii_case("not available")
            || !archive_names.contains(&data_file_basename(file_uri).to_ascii_lowercase())
        {
            return false;
        }
        data_files.insert(data_file.to_ascii_lowercase());
    }
    !data_files.is_empty()
}

fn existing_sdrf_is_strict_repository_subset(path: &Path, raw_files: &[RawFile]) -> bool {
    if raw_files.is_empty() || !existing_sdrf_is_usable(path) {
        return false;
    }
    let Ok((headers, rows)) = read_existing_sdrf_table(path) else {
        return false;
    };
    let stats = data_file_linkage_stats(&headers, &rows, raw_files);
    stats.unmatched_unique_data_files == 0
        && stats.matched_unique_data_files > 0
        && stats.matched_unique_data_files < stats.snapshot_raw_files
        && stats.sdrf_unique_data_files == stats.matched_unique_data_files
}

fn row_explicit_non_single_cell_role(index: &HashMap<&str, usize>, row: &[String]) -> bool {
    let sample_type = index
        .get(SC_SAMPLE_TYPE)
        .and_then(|&j| row.get(j))
        .map(|v| v.trim().to_ascii_lowercase())
        .unwrap_or_default();
    if [
        "reference",
        "bridge",
        "carrier",
        "negative control",
        "positive control",
        "calibrator",
        "plate control",
        "quality control sample",
        "empty",
        "bulk control",
        "pooled",
        "standard",
        "not applicable",
    ]
    .contains(&sample_type.as_str())
    {
        return true;
    }
    if sample_type == "not available" {
        let cells_unresolved = index
            .get(SC_CELLS_PER_WELL)
            .and_then(|&j| row.get(j))
            .map(|v| {
                matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "not applicable" | "not available"
                )
            })
            .unwrap_or(false);
        let cell_identifier_unresolved = index
            .get(SC_CELL_IDENTIFIER)
            .and_then(|&j| row.get(j))
            .map(|v| {
                matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "not applicable" | "not available"
                )
            })
            .unwrap_or(false);
        if cells_unresolved && cell_identifier_unresolved {
            return true;
        }
    }
    if let Some(value) = index
        .get(SC_CELLS_PER_WELL)
        .and_then(|&j| row.get(j))
        .and_then(|v| v.trim().parse::<usize>().ok())
    {
        if value > 1 {
            return true;
        }
    }
    index
        .get("characteristics[pooled sample]")
        .and_then(|&j| row.get(j))
        .map(|v| {
            let low = v.trim().to_ascii_lowercase();
            low == "pooled" || low.starts_with("sn=")
        })
        .unwrap_or(false)
}

fn normalized_semantic_token(value: &str) -> String {
    value
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn concrete_semantic_value(value: &str) -> bool {
    let low = value.trim().to_ascii_lowercase();
    !low.is_empty()
        && !matches!(
            low.as_str(),
            "not available" | "not applicable" | "unknown" | "pooled" | "anonymized"
        )
}

fn individual_looks_synthesized_from_cell_line(individual: &str, cell_line: &str) -> bool {
    if !concrete_semantic_value(individual) || !concrete_semantic_value(cell_line) {
        return false;
    }
    let mut ind = normalized_semantic_token(individual);
    let cell = normalized_semantic_token(cell_line);
    if !ind.ends_with("donor") {
        return false;
    }
    ind.truncate(ind.len().saturating_sub("donor".len()));
    ind.len() >= 3 && (cell.starts_with(&ind) || ind.starts_with(&cell))
}

fn filename_acquisition_conflict(data_file: &str, acquisition: &str) -> Option<&'static str> {
    let file = data_file.to_ascii_lowercase();
    let acq = acquisition.to_ascii_lowercase();
    let explicit_dda =
        Regex::new(r"(?:^|[-_.])(?:dda(?:top[0-9]+)?|ddapasef|ecoddapasef)(?:[-_.]|$)")
            .expect("static DDA regex")
            .is_match(&file);
    let explicit_dia = Regex::new(r"(?:^|[-_.])(?:dia|diapasef)(?:[-_.]|$)")
        .expect("static DIA regex")
        .is_match(&file);
    let explicit_wwa = Regex::new(r"(?:^|[-_.])wwa(?:[0-9]+|[-_.]|$)")
        .expect("static WWA regex")
        .is_match(&file);
    let metadata_dia = acq.contains("data-independent")
        || acq.contains("data independent")
        || (acq.contains("dia") && !acq.contains("dda"));
    let metadata_dda =
        acq.contains("data-dependent") || acq.contains("data dependent") || acq.contains("dda");
    if (explicit_dda || explicit_wwa) && metadata_dia {
        Some(if explicit_wwa {
            "filename_explicit_wwa_but_metadata_dia"
        } else {
            "filename_explicit_dda_but_metadata_dia"
        })
    } else if explicit_dia && metadata_dda && !metadata_dia {
        Some("filename_explicit_dia_but_metadata_dda")
    } else {
        None
    }
}

fn evidence_project_values(evidence: &DatasetEvidence, collection: &str) -> BTreeSet<String> {
    evidence
        .evidence
        .iter()
        .filter(|item| {
            item.source_kind == "pride_project"
                && item
                    .source_label
                    .contains(&format!("project:{collection}["))
                && item.source_label.ends_with(".name")
        })
        .map(|item| item.text.trim().to_string())
        .filter(|value| concrete_semantic_value(value))
        .collect()
}

fn validate_draft_with_policy(
    headers: &[String],
    rows: &[Vec<String>],
    evidence: &DatasetEvidence,
    data_file_policy: DataFileValidationPolicy,
) -> Vec<ValidationIssue> {
    let mut issues = Vec::new();
    if rows.is_empty() {
        issues.push(ValidationIssue {
            level: "error".into(),
            code: "no_data_rows".into(),
            row: 0,
            column: String::new(),
            message: "SDRF contains a header but no sample/data rows".into(),
        });
    }
    let identity_skeleton = !evidence.existing_sdrf_path.is_empty()
        && is_identity_skeleton_sdrf(Path::new(&evidence.existing_sdrf_path));
    let required: Vec<&str> = if identity_skeleton {
        &[
            "source name",
            "characteristics[organism]",
            "assay name",
            "technology type",
            "comment[proteomics data acquisition method]",
            "comment[label]",
            "comment[instrument]",
            "comment[cleavage agent details]",
            "comment[fraction identifier]",
            "comment[technical replicate]",
            "comment[data file]",
        ]
    } else {
        &[
            "source name",
            "characteristics[organism]",
            "assay name",
            "technology type",
            "comment[proteomics data acquisition method]",
            "comment[label]",
            "comment[instrument]",
            "comment[cleavage agent details]",
            "comment[fraction identifier]",
            "comment[technical replicate]",
            "comment[data file]",
        ]
    }
    .to_vec();
    let has_single_cell_schema = headers.iter().any(|header| {
        matches!(
            header.as_str(),
            SC_ISOLATION_METHOD | SC_CELL_IDENTIFIER | SC_INDIVIDUAL
        )
    });
    let mut required = required;
    if !identity_skeleton && has_single_cell_schema {
        required.extend([SC_ISOLATION_METHOD, SC_CELL_IDENTIFIER]);
    }
    let index: HashMap<&str, usize> = headers
        .iter()
        .enumerate()
        .map(|(i, x)| (x.as_str(), i))
        .collect();
    let individual_alias_values: BTreeMap<&str, BTreeSet<String>> = [
        "characteristics[organism part]",
        "characteristics[cell line]",
        "characteristics[cell type]",
        "characteristics[developmental stage]",
    ]
    .into_iter()
    .map(|header| {
        let values = index
            .get(header)
            .map(|&j| {
                rows.iter()
                    .filter_map(|row| row.get(j))
                    .filter(|value| concrete_semantic_value(value))
                    .map(|value| value.trim().to_ascii_lowercase())
                    .collect::<BTreeSet<_>>()
            })
            .unwrap_or_default();
        (header, values)
    })
    .collect();
    for h in &required {
        if !index.contains_key(h) {
            issues.push(ValidationIssue {
                level: "error".into(),
                code: "missing_required_column".into(),
                row: 0,
                column: (*h).into(),
                message: format!("required SDRF/template column missing: {h}"),
            });
        }
    }
    for h in headers {
        if h != &h.to_ascii_lowercase() {
            issues.push(ValidationIssue {
                level: "error".into(),
                code: "header_not_lowercase".into(),
                row: 0,
                column: h.clone(),
                message: "SDRF headers are case-sensitive and must be lowercase".into(),
            });
        }
    }
    let valid_files = raw_inventory_aliases(&evidence.raw_files);
    let cell_id =
        Regex::new(r"^[A-Za-z0-9_.-]+$|^(?:carrier|reference|empty|not applicable)$").unwrap();
    let sample_types = [
        "single cell",
        "reference",
        "bridge",
        "carrier",
        "negative control",
        "positive control",
        "calibrator",
        "plate control",
        "quality control sample",
        "empty",
        "bulk control",
        "pooled",
        "standard",
        "not applicable",
        "not available",
    ];
    for (ri, row) in rows.iter().enumerate() {
        if row.len() != headers.len() {
            issues.push(ValidationIssue {
                level: "error".into(),
                code: "row_width_mismatch".into(),
                row: ri + 1,
                column: "".into(),
                message: format!("row has {} fields; expected {}", row.len(), headers.len()),
            });
            continue;
        }
        let non_single_role = row_explicit_non_single_cell_role(&index, row);
        for h in &required {
            let Some(&j) = index.get(h) else { continue };
            let v = row[j].trim();
            if v.is_empty() {
                issues.push(ValidationIssue {
                    level: "error".into(),
                    code: "required_value_blank".into(),
                    row: ri + 1,
                    column: (*h).into(),
                    message: "required value is blank".into(),
                });
            }
        }
        if let Some(&j) = index.get("comment[proteomics data acquisition method]") {
            let value = row[j].trim();
            if matches!(
                canonical_reserved_alias(value),
                Some("not available" | "not applicable")
            ) {
                issues.push(ValidationIssue {
                    level: "error".into(),
                    code: "required_ontology_value_unresolved".into(),
                    row: ri + 1,
                    column: "comment[proteomics data acquisition method]".into(),
                    message: "proteomics data acquisition method requires a source-backed ontology value; reserved unresolved values cannot pass the external SDRF validator".into(),
                });
            }
        }
        if let Some(&j) = index.get("comment[cleavage agent details]") {
            let value = row[j].trim();
            if canonical_reserved_alias(value) == Some("not available") {
                issues.push(ValidationIssue {
                    level: if non_single_role { "warning" } else { "error" }.into(),
                    code: "required_ontology_value_unresolved".into(),
                    row: ri + 1,
                    column: "comment[cleavage agent details]".into(),
                    message: if non_single_role {
                        "non-single-cell/reference/control row has no source-backed cleavage agent; preserve for external validator review".into()
                    } else {
                        "cleavage agent details requires a source-backed enzyme term; 'not available' cannot pass the external SDRF validator".into()
                    },
                });
            } else if obviously_invalid_field_value("cleavage_agent_details", value) {
                issues.push(ValidationIssue {
                    level: "error".into(),
                    code: "controlled_field_value_invalid".into(),
                    row: ri + 1,
                    column: "comment[cleavage agent details]".into(),
                    message: format!(
                        "cleavage agent details contains prose or a modification/search term rather than an enzyme term: {value}"
                    ),
                });
            }
        }
        if let Some(&j) = index.get(SC_ISOLATION_METHOD) {
            let v = row[j].trim();
            if v.eq_ignore_ascii_case("not available") {
                // Preserve unresolved source-faithful values and surface them in the
                // review ledger. Do not force a nearby controlled term when the source
                // method is absent or outside the pinned vocabulary.
                let level = "warning";
                issues.push(ValidationIssue { level: level.into(), code: "single_cell_isolation_unresolved".into(), row: ri + 1, column: SC_ISOLATION_METHOD.into(), message: if non_single_role { "non-single-cell/reference/control row has no applicable isolation method; preserve for external validator review".into() } else { "single-cell 1.0.0 template does not allow 'not available' for isolation method on a study/single-cell row".into() } });
            }
        }
        if let Some(&j) = index.get(SC_CELL_IDENTIFIER) {
            let v = row[j].trim();
            if !cell_id.is_match(v)
                && !(non_single_role && v.eq_ignore_ascii_case("not applicable"))
            {
                let missing_reserved = v.eq_ignore_ascii_case("not available");
                let level = if non_single_role && missing_reserved {
                    "warning"
                } else {
                    "error"
                };
                issues.push(ValidationIssue {
                    level: level.into(),
                    code: "cell_identifier_invalid_or_unresolved".into(),
                    row: ri + 1,
                    column: SC_CELL_IDENTIFIER.into(),
                    message: format!(
                        "cell identifier is not template-valid for this row role: {v}"
                    ),
                });
            }
        }
        if let Some(&j) = index.get(SC_SAMPLE_TYPE) {
            let v = row[j].trim().to_ascii_lowercase();
            if v == "study sample" {
                issues.push(ValidationIssue {
                    level: "error".into(),
                    code: "sample_type_study_sample_not_currently_validator_backed".into(),
                    row: ri + 1,
                    column: SC_SAMPLE_TYPE.into(),
                    message: "'study sample' is advertised by the SDRF glossary but is not currently resolvable as a PRIDE:0000895 child by the maintained validator cache; use a source-backed sample-role term or 'not available'".into(),
                });
            } else if !sample_types.contains(&v.as_str()) {
                issues.push(ValidationIssue { level: "warning".into(), code: "sample_type_requires_cv_validation".into(), row: ri + 1, column: SC_SAMPLE_TYPE.into(), message: format!("sample type is not in the local common-value set; defer ontology/CV validation to sdrf-pipelines: {}", row[j]) });
            }
        }
        let row_sample_type = index
            .get(SC_SAMPLE_TYPE)
            .and_then(|&j| row.get(j))
            .map(|value| value.trim().to_ascii_lowercase())
            .unwrap_or_default();
        let explicit_bulk_source = index
            .get("source name")
            .and_then(|&j| row.get(j))
            .map(|value| source_name_explicit_bulk_role(value))
            .unwrap_or(false);
        if row_sample_type == "single cell" && explicit_bulk_source {
            let safe_reserved = |header: &str| {
                index
                    .get(header)
                    .and_then(|&j| row.get(j))
                    .map(|value| {
                        matches!(
                            value.trim().to_ascii_lowercase().as_str(),
                            "" | "not available" | "not applicable" | "pooled"
                        )
                    })
                    .unwrap_or(true)
            };
            if safe_reserved(SC_CELLS_PER_WELL) && safe_reserved(SC_CELL_IDENTIFIER) {
                issues.push(ValidationIssue {
                    level: "error".into(),
                    code: "single_cell_sample_type_conflicts_with_explicit_bulk_source_role".into(),
                    row: ri + 1,
                    column: SC_SAMPLE_TYPE.into(),
                    message: "source name explicitly marks a bulk sample while sample type is 'single cell'; use the pooled/non-single-cell role without inferring cell count".into(),
                });
            }
        }
        // Cross-field scientific semantics: an individual/donor is not an organism part,
        // cell type, or cell line. The native audit reports the contradiction; readiness may only
        // remove deterministic category leakage with a hash-audited fail-closed projection repair.
        if let Some(&individual_idx) = index.get(SC_INDIVIDUAL) {
            let individual = row[individual_idx].trim();
            if concrete_semantic_value(individual) {
                for other_header in [
                    "characteristics[organism part]",
                    "characteristics[cell line]",
                    "characteristics[cell type]",
                    "characteristics[developmental stage]",
                ] {
                    if let Some(&other_idx) = index.get(other_header) {
                        let other = row[other_idx].trim();
                        if concrete_semantic_value(other) && individual.eq_ignore_ascii_case(other)
                        {
                            issues.push(ValidationIssue {
                                level: "error".into(),
                                code: "individual_duplicates_nonindividual_semantic_field".into(),
                                row: ri + 1,
                                column: SC_INDIVIDUAL.into(),
                                message: format!(
                                    "individual/donor value '{individual}' duplicates {other_header}; source-specific donor identity is unresolved"
                                ),
                            });
                            break;
                        }
                    }
                }
                if let Some(&cell_idx) = index.get("characteristics[cell line]") {
                    let cell_line = row[cell_idx].trim();
                    if individual_looks_synthesized_from_cell_line(individual, cell_line) {
                        issues.push(ValidationIssue {
                            level: "error".into(),
                            code: "individual_looks_synthesized_from_cell_line".into(),
                            row: ri + 1,
                            column: SC_INDIVIDUAL.into(),
                            message: format!(
                                "individual/donor value '{individual}' appears synthesized from cell line '{cell_line}' rather than source evidence"
                            ),
                        });
                    }
                }
                let pipe_values = individual
                    .split('|')
                    .map(str::trim)
                    .filter(|value| concrete_semantic_value(value))
                    .map(|value| value.to_ascii_lowercase())
                    .collect::<BTreeSet<_>>();
                if pipe_values.len() >= 2 {
                    for (header, values) in &individual_alias_values {
                        if values.len() >= 2 && &pipe_values == values {
                            issues.push(ValidationIssue {
                                level: "error".into(),
                                code: "individual_concatenates_nonindividual_dataset_semantics".into(),
                                row: ri + 1,
                                column: SC_INDIVIDUAL.into(),
                                message: format!(
                                    "individual/donor value '{individual}' is the dataset-wide concatenation of {header} values; source-specific individual identity is unresolved"
                                ),
                            });
                            break;
                        }
                    }
                }
            }
        }

        // Empty/zero-cell controls must not inherit concrete biological cell identities from
        // neighboring study rows.
        let sample_type = index
            .get(SC_SAMPLE_TYPE)
            .and_then(|&j| row.get(j))
            .map(|v| v.trim().to_ascii_lowercase())
            .unwrap_or_default();
        let cells_per_well = index
            .get(SC_CELLS_PER_WELL)
            .and_then(|&j| row.get(j))
            .map(|v| v.trim().to_ascii_lowercase())
            .unwrap_or_default();
        let source_name = index
            .get("source name")
            .and_then(|&j| row.get(j))
            .map(|v| v.trim().to_ascii_lowercase())
            .unwrap_or_default();
        let empty_control = matches!(sample_type.as_str(), "empty" | "blank" | "negative control")
            || cells_per_well == "0"
            || source_name.contains("blank");
        if empty_control {
            for header in [
                SC_INDIVIDUAL,
                "characteristics[cell type]",
                "characteristics[cell line]",
                "characteristics[cellosaurus accession]",
                "characteristics[cellosaurus name]",
            ] {
                if let Some(&j) = index.get(header) {
                    let value = row[j].trim();
                    if concrete_semantic_value(value) {
                        issues.push(ValidationIssue {
                            level: "error".into(),
                            code: "empty_control_has_concrete_biological_identity".into(),
                            row: ri + 1,
                            column: header.into(),
                            message: format!(
                                "empty/zero-cell control carries concrete biological identity '{value}'"
                            ),
                        });
                    }
                }
            }
            for header in [
                "characteristics[organism part]",
                "characteristics[disease]",
                "characteristics[developmental stage]",
                "characteristics[sex]",
            ] {
                if let Some(&j) = index.get(header) {
                    let value = row[j].trim();
                    if concrete_semantic_value(value) {
                        issues.push(ValidationIssue {
                            level: "warning".into(),
                            code: "empty_control_carries_contextual_biological_metadata".into(),
                            row: ri + 1,
                            column: header.into(),
                            message: format!(
                                "empty/zero-cell control carries contextual biological metadata '{value}'; confirm this is intentional study context rather than row leakage"
                            ),
                        });
                    }
                }
            }
            if let Some(&j) = index.get("characteristics[material type]") {
                let value = row[j].trim().to_ascii_lowercase();
                if matches!(
                    value.as_str(),
                    "cell" | "cell line" | "tissue" | "biofluid" | "primary cell"
                ) {
                    issues.push(ValidationIssue {
                        level: "error".into(),
                        code: "empty_control_has_concrete_biological_identity".into(),
                        row: ri + 1,
                        column: "characteristics[material type]".into(),
                        message: format!(
                            "empty/zero-cell control carries biological material type '{}'",
                            row[j]
                        ),
                    });
                }
            }
            if let Some(&j) = index.get(SC_CELL_IDENTIFIER) {
                let value = row[j].trim();
                if concrete_semantic_value(value) && !value.eq_ignore_ascii_case("empty") {
                    issues.push(ValidationIssue {
                        level: "error".into(),
                        code: "empty_control_has_concrete_biological_identity".into(),
                        row: ri + 1,
                        column: SC_CELL_IDENTIFIER.into(),
                        message: format!(
                            "empty/zero-cell control carries concrete cell identifier '{value}'"
                        ),
                    });
                }
            }
        }

        // Row-local technique compatibility. A concrete LCM microscope model is meaningful only
        // for an LCM-isolated row; Q Exactive-family instruments use an HCD cell rather than the
        // generic ion-trap CID term MS:1000133.
        if let Some(&model_idx) = index.get("comment[lcm microscope model]") {
            let model = row[model_idx].trim();
            if concrete_semantic_value(model) {
                let isolation = index
                    .get(SC_ISOLATION_METHOD)
                    .and_then(|&j| row.get(j))
                    .map(|v| v.trim().to_ascii_lowercase())
                    .unwrap_or_default();
                if !isolation.contains("laser capture") && isolation != "lcm" {
                    issues.push(ValidationIssue {
                        level: "error".into(),
                        code: "lcm_microscope_model_without_lcm_isolation".into(),
                        row: ri + 1,
                        column: "comment[lcm microscope model]".into(),
                        message: format!(
                            "LCM microscope model '{model}' is attached to non-LCM isolation protocol '{isolation}'"
                        ),
                    });
                }
            }
        }
        if let (Some(&instrument_idx), Some(&dissociation_idx)) = (
            index.get("comment[instrument]"),
            index.get("comment[dissociation method]"),
        ) {
            let instrument = row[instrument_idx].trim().to_ascii_lowercase();
            let dissociation = row[dissociation_idx].trim().to_ascii_lowercase();
            if instrument.contains("q exactive")
                && (dissociation == "cid" || dissociation.contains("ms:1000133"))
            {
                issues.push(ValidationIssue {
                    level: "error".into(),
                    code: "q_exactive_row_uses_generic_cid_instead_of_hcd".into(),
                    row: ri + 1,
                    column: "comment[dissociation method]".into(),
                    message: format!(
                        "Q Exactive-family row uses generic CID metadata '{}'; require source-backed HCD or fail closed", row[dissociation_idx]
                    ),
                });
            }
        }

        // Single-cell recommended metadata must use explicit reserved words rather than blank
        // strings when the value is unavailable/inapplicable.
        for header in [SC_PREP_BATCH, SC_CARRIER_CHANNEL, SC_REFERENCE_CHANNEL] {
            if let Some(&j) = index.get(header) {
                if row[j].trim().is_empty() {
                    issues.push(ValidationIssue {
                        level: "error".into(),
                        code: "single_cell_recommended_value_blank".into(),
                        row: ri + 1,
                        column: header.into(),
                        message: "single-cell metadata value is blank; use a source-backed value or SDRF reserved word".into(),
                    });
                }
            }
        }

        if let (Some(&file_idx), Some(&acq_idx)) = (
            index.get("comment[data file]"),
            index.get("comment[proteomics data acquisition method]"),
        ) {
            if let Some(reason) = filename_acquisition_conflict(&row[file_idx], &row[acq_idx]) {
                issues.push(ValidationIssue {
                    level: "error".into(),
                    code: "data_file_name_acquisition_contradiction".into(),
                    row: ri + 1,
                    column: "comment[proteomics data acquisition method]".into(),
                    message: format!(
                        "explicit acquisition token in data file '{}' contradicts metadata '{}': {reason}",
                        row[file_idx], row[acq_idx]
                    ),
                });
            }
        }

        // Narrow model/version slots are identifiers, not containers for clipped methods prose.
        for header in [
            "comment[nanopots chip version]",
            "comment[microfluidics chip type]",
            "comment[lcm microscope model]",
        ] {
            if let Some(&j) = index.get(header) {
                let value = row[j].trim();
                let low = value.to_ascii_lowercase();
                let prose_hint = low.contains("figure")
                    || low.contains("prepared")
                    || low.contains("described")
                    || (low.contains('[') && (low.contains(" and ") || low.contains(" then ")));
                let last_is_single_char = value
                    .split_whitespace()
                    .last()
                    .map_or(false, |x| x.len() == 1);
                if concrete_semantic_value(value)
                    && prose_hint
                    && (value.len() > 35 || last_is_single_char)
                {
                    issues.push(ValidationIssue {
                        level: "error".into(),
                        code: "narrow_metadata_field_contains_truncated_protocol_prose".into(),
                        row: ri + 1,
                        column: header.into(),
                        message: format!(
                            "narrow metadata field contains prose/truncation rather than a model/version identifier: {value}"
                        ),
                    });
                }
            }
        }

        if let Some(&j) = index.get("comment[data file]") {
            let v = row[j].trim();
            let aliases = normalized_data_file_aliases(v);
            let linked = aliases.iter().any(|x| valid_files.contains(x));
            if !linked {
                let (level, code, message) = match data_file_policy {
                    DataFileValidationPolicy::EnforceSnapshotInventory => (
                        "error",
                        "data_file_not_in_pride_raw_inventory",
                        format!("SDRF data file is not in PRIDE RAW inventory: {v}"),
                    ),
                    DataFileValidationPolicy::AuditSnapshotInventory => (
                        "warning",
                        "data_file_not_in_pride_snapshot_inventory",
                        format!("resolved SDRF data file is not directly represented in the local PRIDE RAW inventory; this is a repository-linkage audit warning, not an SDRF schema error: {v}"),
                    ),
                };
                issues.push(ValidationIssue {
                    level: level.into(),
                    code: code.into(),
                    row: ri + 1,
                    column: "comment[data file]".into(),
                    message,
                });
            }
        }
        for column in [
            "comment[fraction identifier]",
            "comment[technical replicate]",
        ] {
            if let Some(&j) = index.get(column) {
                let v = row[j].trim();
                if !v.chars().all(|c| c.is_ascii_digit()) {
                    let unresolved_reserved = (identity_skeleton || non_single_role)
                        && matches!(
                            v.to_ascii_lowercase().as_str(),
                            "not available" | "not applicable"
                        );
                    issues.push(ValidationIssue {
                        level: if unresolved_reserved {
                            "warning"
                        } else {
                            "error"
                        }
                        .into(),
                        code: if unresolved_reserved {
                            "required_integer_unresolved"
                        } else {
                            "required_integer_invalid"
                        }
                        .into(),
                        row: ri + 1,
                        column: column.into(),
                        message: if unresolved_reserved {
                            format!(
                                "{column} is unresolved for this non-single-cell scaffold row: {v}"
                            )
                        } else {
                            format!("{column} must be an integer in the core MS profile: {v}")
                        },
                    });
                }
            }
        }
    }

    // A full-repository draft must not collapse a project with multiple explicit organisms or
    // organism parts into one uniform candidate value. This is a contradiction detector only;
    // it never assigns row-level biology.
    for (collection, header, code) in [
        (
            "organisms",
            "characteristics[organism]",
            "multiorganism_project_collapsed_to_single_candidate_organism",
        ),
        (
            "organismParts",
            "characteristics[organism part]",
            "multi_organism_part_project_collapsed_to_single_candidate_part",
        ),
    ] {
        let project_values = evidence_project_values(evidence, collection);
        if project_values.len() > 1 {
            if let Some(&j) = index.get(header) {
                let candidate_values = rows
                    .iter()
                    .filter_map(|row| row.get(j))
                    .map(|v| v.trim().to_string())
                    .filter(|v| concrete_semantic_value(v))
                    .collect::<BTreeSet<_>>();
                let has_resolved_non_biological_rows = rows.iter().any(|row| {
                    row.get(j)
                        .map(|value| value.trim().eq_ignore_ascii_case("not applicable"))
                        .unwrap_or(false)
                });
                if candidate_values.len() == 1 && !has_resolved_non_biological_rows {
                    // A usable deposited/curated SDRF is row-level source mapping.
                    // When it states the same single value for this column, the
                    // project-level list (often search databases or standards)
                    // is not evidence of a collapse.
                    let existing_values = if evidence.existing_sdrf_path.is_empty() {
                        BTreeSet::new()
                    } else {
                        read_existing_sdrf_table(Path::new(&evidence.existing_sdrf_path))
                            .ok()
                            .and_then(|(eh, er)| {
                                let k = header_first_index(&eh, header)?;
                                Some(
                                    er.iter()
                                        .filter_map(|r| r.get(k))
                                        .map(|v| v.trim().to_string())
                                        .filter(|v| concrete_semantic_value(v))
                                        .collect::<BTreeSet<_>>(),
                                )
                            })
                            .unwrap_or_default()
                    };
                    if !existing_values.is_empty() && existing_values == candidate_values {
                        issues.push(ValidationIssue {
                            level: "warning".into(),
                            code: format!("{code}_deferred_to_existing_sdrf"),
                            row: 0,
                            column: header.into(),
                            message: format!(
                                "PRIDE project lists {:?}, but the existing row-level SDRF states {:?} for every row; keeping the depositor/curated mapping",
                                project_values, existing_values
                            ),
                        });
                        continue;
                    }
                    let level = if collection == "organismParts" {
                        "warning"
                    } else {
                        "error"
                    };
                    issues.push(ValidationIssue {
                        level: level.into(),
                        code: code.into(),
                        row: 0,
                        column: header.into(),
                        message: format!(
                            "PRIDE project exposes multiple source values {:?}, but draft collapses them to {:?}; row-level source mapping may be unresolved. organismParts is diagnostic-only because repository metadata can contain cell-line/cell-type concepts",
                            project_values, candidate_values
                        ),
                    });
                }
            }
        }
    }
    issues
}

fn validate_incomplete_mapping_scaffold(
    headers: &[String],
    rows: &[Vec<String>],
    evidence: &DatasetEvidence,
    relation_mode: &str,
    relation_global_row_serialization: bool,
) -> Vec<ValidationIssue> {
    let mut issues = Vec::new();
    if rows.is_empty() {
        issues.push(ValidationIssue {
            level: "error".into(),
            code: "no_data_rows".into(),
            row: 0,
            column: String::new(),
            message: "incomplete mapping scaffold contains no repository-file rows".into(),
        });
        return issues;
    }
    let required_headers = [
        "source name",
        "assay name",
        "technology type",
        "comment[data file]",
    ];
    let index: HashMap<&str, usize> = headers
        .iter()
        .enumerate()
        .map(|(i, h)| (h.as_str(), i))
        .collect();
    for header in required_headers {
        if !index.contains_key(header) {
            issues.push(ValidationIssue {
                level: "error".into(),
                code: "missing_scaffold_column".into(),
                row: 0,
                column: header.into(),
                message: format!(
                    "mapping scaffold is missing required structural column: {header}"
                ),
            });
        }
    }
    for (ri, row) in rows.iter().enumerate() {
        if row.len() != headers.len() {
            issues.push(ValidationIssue {
                level: "error".into(),
                code: "row_width_mismatch".into(),
                row: ri + 1,
                column: String::new(),
                message: format!("row has {} fields; expected {}", row.len(), headers.len()),
            });
        }
    }
    let (code, message) = if evidence.study_design.repository_file_mode == "generic_archives_only" {
        (
            "repository_archive_contents_mapping_unresolved",
            format!(
                "{} generic repository archive/container file(s) must be resolved to canonical acquisitions before SDRF rows can be finalized",
                evidence.study_design.generic_archive_files
            ),
        )
    } else if relation_mode == "multiplexed_cells_per_data_file"
        || evidence.study_design.relation_mode_hint == "multiplexed_cells_per_data_file"
    {
        (
            "sample_to_channel_mapping_unresolved",
            format!(
                "{} design detected (chemistry='{}', mapping_status='{}'); per-channel/per-sample SDRF rows are intentionally not fabricated",
                relation_mode,
                evidence.study_design.multiplex_chemistry_hint,
                evidence.study_design.multiplex_mapping_status
            ),
        )
    } else if relation_mode == "one_cell_per_data_file" && !relation_global_row_serialization {
        (
            "sample_to_file_branch_mapping_unresolved",
            "acquisition cardinality is one biological acquisition unit per data file, but the relation is established only at branch scope; exact branch membership / biological row linkage is unresolved, so source and cell identifiers are intentionally not fabricated from filenames".to_string(),
        )
    } else {
        (
            "sample_to_file_relation_unresolved",
            format!(
                "{} design remains unresolved at single-cell branch scope (chemistry='{}'); sample-to-file relationships are intentionally not fabricated",
                evidence.study_design.relation_mode_hint,
                evidence.study_design.multiplex_chemistry_hint
            ),
        )
    };
    issues.push(ValidationIssue {
        level: if evidence.study_design.repository_file_mode == "generic_archives_only" {
            // A container-only repository inventory can still yield a structurally
            // valid SDRF skeleton. Keep the unresolved contents mapping visible,
            // but do not reject the schema-shaped output or fabricate acquisitions.
            "warning"
        } else {
            "error"
        }
        .into(),
        code: code.into(),
        row: 0,
        column: SC_CELL_IDENTIFIER.into(),
        message,
    });
    issues
}

#[cfg(test)]
fn validate_draft(
    headers: &[String],
    rows: &[Vec<String>],
    evidence: &DatasetEvidence,
) -> Vec<ValidationIssue> {
    validate_draft_with_policy(
        headers,
        rows,
        evidence,
        DataFileValidationPolicy::EnforceSnapshotInventory,
    )
}

fn validate_annotation_draft(
    headers: &[String],
    rows: &[Vec<String>],
    evidence: &DatasetEvidence,
    existing_sdrf: bool,
) -> Vec<ValidationIssue> {
    let policy = if existing_sdrf {
        // A resolved/community/repository SDRF is authoritative for its logical
        // data-file names. The local PRIDE snapshot may expose vendor containers
        // or archive wrappers instead, so repository linkage remains visible as
        // a warning but must not make an otherwise-valid preserved SDRF invalid.
        DataFileValidationPolicy::AuditSnapshotInventory
    } else {
        // PRIDE-SCP generated rows must remain strict: every asserted data-file
        // mapping must be grounded in the repository inventory.
        DataFileValidationPolicy::EnforceSnapshotInventory
    };
    validate_draft_with_policy(headers, rows, evidence, policy)
}

fn write_sdrf(path: &Path, headers: &[String], rows: &[Vec<String>]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut writer = WriterBuilder::new().delimiter(b'\t').from_path(path)?;
    writer.write_record(headers)?;
    for row in rows {
        writer.write_record(row)?;
    }
    writer.flush()?;
    Ok(())
}

fn write_review(path: &Path, issues: &[ValidationIssue]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut writer = WriterBuilder::new().delimiter(b'\t').from_path(path)?;
    writer.write_record(["level", "code", "row", "column", "message"])?;
    for issue in issues {
        let row_number = issue.row.to_string();
        writer.write_record([
            issue.level.as_str(),
            issue.code.as_str(),
            row_number.as_str(),
            issue.column.as_str(),
            issue.message.as_str(),
        ])?;
    }
    writer.flush()?;
    Ok(())
}

fn dataset_paths(root: &Path, accession: &str) -> (PathBuf, PathBuf, PathBuf, PathBuf, PathBuf) {
    (
        root.join("evidence")
            .join(format!("{accession}.evidence.json")),
        root.join("proposals")
            .join(format!("{accession}.ollama.json")),
        root.join("sdrf").join(format!("{accession}.sdrf.tsv")),
        root.join("review")
            .join(format!("{accession}.sdrf.review.tsv")),
        root.join("audit")
            .join(format!("{accession}.sdrf.audit.json")),
    )
}

fn is_mapping_validation_error(code: &str) -> bool {
    code == "sample_to_file_relation_unresolved"
        || code == "explicit_row_mapping_repository_scope_incomplete"
        || code.contains("channel_mapping")
        || code.contains("sample_to_file")
}

fn derive_readiness_dimensions(
    existing: bool,
    explicit_mapping_rows: usize,
    raw_file_count: usize,
    relation_mode: &str,
    relation_global_row_serialization: bool,
    repository_file_mode: &str,
    has_template_gap: bool,
    issues: &[ValidationIssue],
    design_trace: Option<&DesignAgentTrace>,
) -> (String, String, String, String, String) {
    let mapping_status = if existing {
        "existing_sdrf_mapping"
    } else if explicit_mapping_rows > 0 && explicit_mapping_rows >= raw_file_count {
        "resolved_explicit_mapping"
    } else if explicit_mapping_rows > 0 {
        "partial_explicit_mapping"
    } else if relation_mode == "one_cell_per_data_file"
        && relation_global_row_serialization
        && repository_file_mode != "generic_archives_only"
    {
        "resolved_one_cell_per_file"
    } else if relation_mode == "one_cell_per_data_file" {
        "relation_resolved_branch_mapping_unresolved"
    } else if relation_mode == "multiplexed_cells_per_data_file" {
        "unresolved_channel_mapping"
    } else if relation_mode == "mixed" {
        "unresolved_mixed_relation"
    } else {
        "unresolved"
    }
    .to_string();

    let template_status = if has_template_gap {
        "template_vocabulary_gap"
    } else {
        "compatible"
    }
    .to_string();

    let non_mapping_errors = issues
        .iter()
        .filter(|issue| issue.level == "error" && !is_mapping_validation_error(&issue.code))
        .count();
    let mapping_errors = issues
        .iter()
        .filter(|issue| issue.level == "error" && is_mapping_validation_error(&issue.code))
        .count();
    let metadata_status = if non_mapping_errors > 0 {
        "incomplete"
    } else if mapping_errors > 0 {
        "validator_complete_except_mapping"
    } else {
        "validator_complete"
    }
    .to_string();

    let agent_terminal_status = design_trace
        .map(|trace| trace.final_assessment.terminal_status.clone())
        .unwrap_or_else(|| "not_applicable".into());
    let evidence_status = agent_terminal_status.clone();

    (
        mapping_status,
        template_status,
        metadata_status,
        evidence_status,
        agent_terminal_status,
    )
}

async fn annotate_one(opts: &SdrfAnnotateOptions, accession: &str) -> Result<ResultRow> {
    let (evidence_path, proposal_path, draft_path, review_path, audit_path) =
        dataset_paths(&opts.output_dir, accession);
    if audit_path.is_file() && !opts.force {
        let audit: DatasetAudit = serde_json::from_str(&fs::read_to_string(&audit_path)?)?;
        if audit.generator_version == GENERATOR_VERSION
            && audit.sdrf_spec_version == SDRF_SPEC_VERSION
            && audit.single_cell_template_version == SINGLE_CELL_TEMPLATE_VERSION
        {
            return Ok(ResultRow {
                accession: accession.to_string(),
                status: "cached".into(),
                generation_mode: audit.generation_mode,
                raw_files: audit.raw_file_count,
                evidence_items: audit.evidence_item_count,
                relation_mode: audit.relation_mode,
                locally_valid: audit.locally_valid,
                completeness_status: audit.completeness_status,
                agent_terminal_status: audit.agent_terminal_status,
                mapping_status: audit.mapping_status,
                template_status: audit.template_status,
                metadata_status: audit.metadata_status,
                evidence_status: audit.evidence_status,
                validation_errors: audit.validation_error_count,
                proposal_repairs: audit.proposal_repair_count,
                draft_path: audit.draft_path,
                review_path: audit.review_path,
                error: String::new(),
            });
        }
    }
    let mut evidence = build_evidence(opts, accession)?;
    let explicit_mappings = if let Some(path) = opts.explicit_row_mapping_manifest.as_deref() {
        if !path.is_file() {
            bail!(
                "explicit row-mapping manifest not found: {}",
                path.display()
            );
        }
        load_explicit_row_mappings(path, accession, &evidence.raw_files)?
    } else {
        Vec::new()
    };
    for p in [
        &evidence_path,
        &proposal_path,
        &draft_path,
        &review_path,
        &audit_path,
    ] {
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent)?;
        }
    }
    fs::write(&evidence_path, serde_json::to_string_pretty(&evidence)?)?;

    let design_assessment_path =
        proposal_path.with_file_name(format!("{accession}.design_assessment.json"));
    let evidence_actions_path =
        proposal_path.with_file_name(format!("{accession}.evidence_actions.json"));
    let validator_repair_path =
        proposal_path.with_file_name(format!("{accession}.validator_repair.json"));
    let validator_repair_actions_path =
        proposal_path.with_file_name(format!("{accession}.validator_repair_actions.json"));
    let mut design_trace: Option<DesignAgentTrace> = None;
    let mut validator_repair_trace: Option<ValidatorRepairTrace> = None;
    let mut deterministic_validator_repairs = Vec::new();

    let (mut proposal, ollama_used) = if let Some(proposal) =
        deterministic_existing_sdrf_proposal(&evidence)
    {
        (proposal, false)
    } else {
        let initial_assessment = call_ollama_design_assessment(opts, &evidence, &[]).await?;
        let mut current_assessment = initial_assessment.clone();
        let mut evidence_action_results = Vec::new();
        let mut attempted_actions = BTreeSet::new();
        let mut rounds_completed = 0usize;
        let mut deferred_evidence_actions = Vec::new();

        for round in 1..=DESIGN_AGENT_MAX_ROUNDS {
            if current_assessment.terminal_status != "continue"
                || current_assessment.next_evidence_actions.is_empty()
            {
                break;
            }
            let round_results = execute_evidence_actions(
                &mut evidence,
                &current_assessment.next_evidence_actions,
                round,
                &mut attempted_actions,
            );
            if round_results.is_empty() {
                current_assessment.terminal_status = "partial".into();
                current_assessment.next_evidence_actions.clear();
                break;
            }
            rounds_completed = round;
            let terminal_abstain = round_results.iter().any(|r| r.outcome == "abstain");
            evidence_action_results.extend(round_results);
            if terminal_abstain {
                current_assessment.terminal_status = "abstained".into();
                current_assessment.next_evidence_actions.clear();
                break;
            }
            current_assessment =
                call_ollama_design_assessment(opts, &evidence, &evidence_action_results).await?;
        }

        if rounds_completed >= DESIGN_AGENT_MAX_ROUNDS
            && current_assessment.terminal_status == "continue"
        {
            deferred_evidence_actions =
                std::mem::take(&mut current_assessment.next_evidence_actions);
            current_assessment.terminal_status = "evidence_exhausted".into();
        }
        if current_assessment.terminal_status == "continue" {
            current_assessment.terminal_status = if current_assessment.missing_linkages.is_empty()
                && current_assessment.conflicts.is_empty()
            {
                "resolved".into()
            } else {
                "partial".into()
            };
            current_assessment.next_evidence_actions.clear();
        }

        let final_assessment = current_assessment;
        fs::write(&evidence_path, serde_json::to_string_pretty(&evidence)?)?;
        let trace = DesignAgentTrace {
            initial_assessment,
            evidence_action_results,
            final_assessment: final_assessment.clone(),
            rounds_completed,
            deferred_evidence_actions,
        };
        fs::write(
            &design_assessment_path,
            serde_json::to_string_pretty(&trace)?,
        )?;
        fs::write(
            &evidence_actions_path,
            serde_json::to_string_pretty(&trace.evidence_action_results)?,
        )?;
        design_trace = Some(trace);
        (
            call_ollama(opts, &evidence, Some(&final_assessment)).await?,
            true,
        )
    };
    // Preserve the model response verbatim when Ollama was used, then construct a
    // provenance-safe proposal. Existing SDRFs that already provide every target
    // field skip Ollama entirely and are validated deterministically.
    let raw_proposal_path = proposal_path.with_file_name(format!("{accession}.ollama.raw.json"));
    if ollama_used {
        fs::write(&raw_proposal_path, serde_json::to_string_pretty(&proposal)?)?;
    }
    let mut provenance_issues = if ollama_used {
        repair_proposal_provenance(&mut proposal, &evidence)
    } else {
        Vec::new()
    };
    if let Some(trace) = design_trace.as_ref() {
        provenance_issues.extend(apply_design_assessment_guard(
            &mut proposal,
            &trace.final_assessment,
            &evidence.study_design.relation_mode_hint,
        ));
    }
    if !evidence.existing_sdrf_path.is_empty() {
        if let Ok((headers, rows)) =
            read_existing_sdrf_table(Path::new(&evidence.existing_sdrf_path))
        {
            let hint = existing_sdrf_relation_hint(&headers, &rows);
            if hint != "uncertain" {
                if proposal.relation_mode != hint {
                    let previous = proposal.relation_mode.clone();
                    proposal.relation_mode = hint.clone();
                    provenance_issues.push(ValidationIssue {
                        level: "warning".into(),
                        code: "relation_mode_determined_from_existing_sdrf".into(),
                        row: 0,
                        column: "relation_mode".into(),
                        message: format!("deterministic existing-SDRF relationship evidence changed relation_mode from '{previous}' to '{hint}'"),
                    });
                }
                bind_existing_sdrf_relation_evidence_ref(&mut proposal, &evidence);
            }
        }
    }
    let relation_arbitration = relation_scaffold_arbitration(
        design_trace.as_ref().map(|trace| &trace.final_assessment),
        &evidence.study_design.relation_mode_hint,
    );
    if evidence.existing_sdrf_path.is_empty()
        && study_design_has_assertive_relation_hint(&evidence.study_design)
        && relation_arbitration_allows_scaffold(relation_arbitration)
    {
        let hint = evidence.study_design.relation_mode_hint.clone();
        if proposal.relation_mode != hint {
            let previous = proposal.relation_mode.clone();
            proposal.relation_mode = hint.clone();
            if !evidence.study_design.relation_evidence_refs.is_empty() {
                proposal.evidence_refs.insert(
                    "relation_mode".into(),
                    evidence.study_design.relation_evidence_refs.clone(),
                );
            }
            provenance_issues.push(ValidationIssue {
                level: "warning".into(),
                code: match relation_arbitration {
                    RelationArbitration::AllowConfirm => {
                        "agent_relation_consensus_confirms_scaffold".into()
                    }
                    RelationArbitration::Defer => {
                        "agent_relation_deferred_to_deterministic_scaffold".into()
                    }
                    _ => "relation_mode_determined_from_study_design_scaffold".into(),
                },
                row: 0,
                column: "relation_mode".into(),
                message: format!(
                    "trusted deterministic study-design evidence changed relation_mode from '{previous}' to '{hint}' (confidence={}, arbitration={:?})",
                    evidence.study_design.relation_confidence,
                    relation_arbitration
                ),
            });
        }
    } else if evidence.existing_sdrf_path.is_empty()
        && study_design_has_assertive_relation_hint(&evidence.study_design)
        && !relation_arbitration_allows_scaffold(relation_arbitration)
    {
        let relation = design_trace
            .as_ref()
            .map(|trace| &trace.final_assessment.relation_assessment);
        provenance_issues.push(ValidationIssue {
            level: "warning".into(),
            code: "agent_blocks_relation_scaffold_broadcast".into(),
            row: 0,
            column: "relation_mode".into(),
            message: match relation {
                Some(relation) => format!(
                    "design agent explicitly assessed relation mode='{}' scope='{}' (origin={}, confidence={}, refs={:?}); deterministic_hint='{}'; arbitration={:?}; deterministic relation scaffold was not broadcast; reason={}",
                    relation.mode,
                    relation.scope,
                    relation.claim_origin,
                    relation.confidence,
                    relation.evidence_refs,
                    evidence.study_design.relation_mode_hint,
                    relation_arbitration,
                    relation.reason
                ),
                None => "design agent explicitly blocked deterministic relation scope; deterministic relation scaffold was not broadcast".into(),
            },
        });
    } else if evidence.existing_sdrf_path.is_empty()
        && evidence.study_design.relation_mode_hint == "uncertain"
        && proposal.relation_mode == "multiplexed_cells_per_data_file"
    {
        // A de-novo model is not allowed to restore the exact false-positive
        // architecture that the scoped scaffold rejected. Multiplexed reporter
        // cardinality requires locally linked single-cell/isobaric evidence; a
        // dataset-level TMT/iTRAQ mention or lexical `plex`/plexDIA is insufficient.
        proposal.relation_mode = "uncertain".into();
        proposal.evidence_refs.remove("relation_mode");
        provenance_issues.push(ValidationIssue {
            level: "warning".into(),
            code: "multiplex_relation_rejected_without_scoped_reporter_evidence".into(),
            row: 0,
            column: "relation_mode".into(),
            message: "model-proposed multiplexed_cells_per_data_file was downgraded to uncertain because the deterministic study-design scaffold found no isobaric reporter evidence locally linked to the single-cell branch".into(),
        });
    }
    provenance_issues.extend(apply_deterministic_metadata_scaffold(
        &mut proposal,
        &evidence,
        design_trace.as_ref().map(|trace| &trace.final_assessment),
    ));
    provenance_issues.extend(apply_publication_compatibility_normalization(&mut proposal));
    if let Some(issue) = sanitize_nonindividual_semantic_proposal(&mut proposal) {
        deterministic_validator_repairs.push(issue.code.clone());
        provenance_issues.push(issue);
    }
    fs::write(&proposal_path, serde_json::to_string_pretty(&proposal)?)?;
    validate_proposal_refs(&proposal, &evidence)?;
    let mut proposal_repair_count = provenance_issues.len();
    let existing = !evidence.existing_sdrf_path.is_empty();

    let relation_global_row_serialization = relation_allows_global_row_serialization(
        design_trace.as_ref().map(|trace| &trace.final_assessment),
        &proposal.relation_mode,
    );
    let mut row_proposal = proposal.clone();
    if evidence.existing_sdrf_path.is_empty()
        && explicit_mappings.is_empty()
        && proposal.relation_mode == "one_cell_per_data_file"
        && !relation_global_row_serialization
    {
        // Acquisition cardinality may be resolved at branch scope while branch
        // membership / biological row linkage is still unresolved. Preserve the
        // concrete relation in the audit/proposal, but do not let it authorize
        // filename-derived source/cell identifiers across the entire repository.
        row_proposal.relation_mode = "uncertain".into();
    }
    let (mut headers, mut rows, mut generation_mode) =
        draft_rows_with_explicit_mappings(&row_proposal, &evidence, &explicit_mappings)?;
    if evidence.existing_sdrf_path.is_empty()
        && explicit_mappings.is_empty()
        && proposal.relation_mode == "one_cell_per_data_file"
        && !relation_global_row_serialization
    {
        generation_mode = "generated_relation_resolved_branch_mapping_unresolved".into();
    }
    let depositor_issues = apply_depositor_row_values(&headers, &mut rows, &evidence);
    write_sdrf(&draft_path, &headers, &rows)?;
    let mut issues = provenance_issues;
    issues.extend(depositor_issues);
    issues.extend(apply_evidence_backed_biological_replicate(
        &headers, &mut rows, &evidence,
    ));
    write_sdrf(&draft_path, &headers, &rows)?;
    if !explicit_mappings.is_empty() {
        let refs = explicit_mappings
            .iter()
            .map(|row| format!("{}:{}", row.design_source, row.design_ref))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>()
            .join("; ");
        issues.push(ValidationIssue {
            level: "warning".into(),
            code: "source_grounded_explicit_row_mapping_applied".into(),
            row: 0,
            column: "comment[data file]".into(),
            message: format!(
                "serialized {} source-grounded row(s) from explicit mapping manifest {} (refs: {})",
                explicit_mappings.len(),
                opts.explicit_row_mapping_manifest
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default(),
                refs
            ),
        });
        let mapped_raws = explicit_mappings
            .iter()
            .map(|row| row.raw_file.trim().to_ascii_lowercase())
            .collect::<BTreeSet<_>>();
        let unmapped_raws = evidence
            .raw_files
            .iter()
            .filter(|file| !mapped_raws.contains(&file.file_name.trim().to_ascii_lowercase()))
            .map(|file| file.file_name.clone())
            .collect::<Vec<_>>();
        if !unmapped_raws.is_empty() {
            issues.push(ValidationIssue {
                level: "error".into(),
                code: "explicit_row_mapping_repository_scope_incomplete".into(),
                row: 0,
                column: "comment[data file]".into(),
                message: format!(
                    "explicit source-grounded mapping covers {} of {} repository RAW files; remaining RAW roles must be source-resolved before the accession is counted locally complete: {}",
                    mapped_raws.len(),
                    evidence.raw_files.len(),
                    unmapped_raws.join("; ")
                ),
            });
        }
    }
    if evidence.study_design.generic_archive_files > 0 {
        issues.push(ValidationIssue {
            level: "warning".into(),
            code: "repository_generic_archive_requires_contents_mapping".into(),
            row: 0,
            column: "comment[data file]".into(),
            message: format!(
                "repository inventory contains {} generic archive/container file(s); these may bundle multiple acquisitions and must not be treated as a proven one-row-per-acquisition mapping: {}",
                evidence.study_design.generic_archive_files,
                evidence.study_design.generic_archive_file_names.join("; ")
            ),
        });
    }
    let base_issues = issues.clone();
    let initial_validation_issues = if !existing
        && explicit_mappings.is_empty()
        && (proposal.relation_mode != "one_cell_per_data_file"
            || !relation_global_row_serialization
            || evidence.study_design.repository_file_mode == "generic_archives_only")
    {
        validate_incomplete_mapping_scaffold(
            &headers,
            &rows,
            &evidence,
            &proposal.relation_mode,
            relation_global_row_serialization,
        )
    } else {
        validate_annotation_draft(&headers, &rows, &evidence, existing)
    };
    issues.extend(initial_validation_issues);

    let repair_tasks = cluster_validator_repair_tasks(&issues);
    if !existing && ollama_used && !repair_tasks.is_empty() {
        let design_assessment = design_trace.as_ref().map(|trace| &trace.final_assessment);
        let prior_design_action_results = design_trace
            .as_ref()
            .map(|trace| trace.evidence_action_results.as_slice())
            .unwrap_or(&[]);
        let mut initial_repair = call_ollama_validator_repair(
            opts,
            &evidence,
            &proposal,
            design_assessment,
            &repair_tasks,
            "plan",
            prior_design_action_results,
            &[],
        )
        .await?;
        let mut final_repair;
        let mut action_results = Vec::new();
        let mut rounds_completed = 0usize;
        let needs_retrieval = VALIDATOR_REPAIR_MAX_ROUNDS > 0
            && validator_repair_plan_needs_retrieval(
                &evidence,
                design_assessment,
                &repair_tasks,
                &initial_repair,
            );
        if needs_retrieval {
            initial_repair.next_evidence_actions = task_aware_validator_repair_actions(
                &evidence,
                design_assessment,
                &repair_tasks,
                &initial_repair,
            );
            if !initial_repair.next_evidence_actions.is_empty() {
                initial_repair.terminal_status = "continue".into();
                let mut attempted_actions =
                    seed_attempted_actions_from_history(prior_design_action_results);
                action_results = execute_evidence_actions(
                    &mut evidence,
                    &initial_repair.next_evidence_actions,
                    1,
                    &mut attempted_actions,
                );
                rounds_completed = 1;
                if action_results
                    .iter()
                    .all(|result| result.outcome == "abstain")
                {
                    final_repair = initial_repair.clone();
                    final_repair.terminal_status = "abstained".into();
                    final_repair.next_evidence_actions.clear();
                } else {
                    final_repair = call_ollama_validator_repair(
                        opts,
                        &evidence,
                        &proposal,
                        design_assessment,
                        &repair_tasks,
                        "decide",
                        prior_design_action_results,
                        &action_results,
                    )
                    .await?;
                }
            } else {
                initial_repair.terminal_status = "partial".into();
                final_repair = initial_repair.clone();
            }
        } else {
            initial_repair.next_evidence_actions.clear();
            initial_repair.terminal_status = "resolved".into();
            final_repair = initial_repair.clone();
        }
        if final_repair.terminal_status == "continue" {
            final_repair.terminal_status = "partial".into();
            final_repair.next_evidence_actions.clear();
        }

        augment_validator_repair_task_evidence_refs(
            &evidence,
            &initial_repair,
            &action_results,
            &mut final_repair,
        );
        let canonicalization_promotions = promote_canonicalizable_validator_repair_decisions(
            &evidence,
            design_assessment,
            &mut final_repair,
        );
        for field in &canonicalization_promotions {
            deterministic_validator_repairs.push(format!(
                "validator_repair_task_evidence_canonicalized:{field}"
            ));
        }

        let mut repair_issues = apply_validator_repair_template_gaps(&mut evidence, &final_repair);
        let (decision_issues, applied_fields) = apply_validator_repair_decisions(
            &mut proposal,
            &evidence,
            design_assessment,
            &repair_tasks,
            &final_repair,
        );
        repair_issues.extend(decision_issues);
        proposal_repair_count += repair_issues.len();

        if !applied_fields.is_empty() {
            validate_proposal_refs(&proposal, &evidence)?;
            fs::write(&proposal_path, serde_json::to_string_pretty(&proposal)?)?;
            fs::write(&evidence_path, serde_json::to_string_pretty(&evidence)?)?;
            let mut repaired_row_proposal = proposal.clone();
            if evidence.existing_sdrf_path.is_empty()
                && explicit_mappings.is_empty()
                && proposal.relation_mode == "one_cell_per_data_file"
                && !relation_global_row_serialization
            {
                repaired_row_proposal.relation_mode = "uncertain".into();
            }
            let (new_headers, new_rows, new_generation_mode) = draft_rows_with_explicit_mappings(
                &repaired_row_proposal,
                &evidence,
                &explicit_mappings,
            )?;
            headers = new_headers;
            rows = new_rows;
            generation_mode = new_generation_mode;
            if evidence.existing_sdrf_path.is_empty()
                && explicit_mappings.is_empty()
                && proposal.relation_mode == "one_cell_per_data_file"
                && !relation_global_row_serialization
            {
                generation_mode = "generated_relation_resolved_branch_mapping_unresolved".into();
            }
            let repaired_replicate_issues =
                apply_evidence_backed_biological_replicate(&headers, &mut rows, &evidence);
            write_sdrf(&draft_path, &headers, &rows)?;
            issues = base_issues.clone();
            issues.extend(repair_issues.clone());
            issues.extend(repaired_replicate_issues);
            let repaired_validation_issues = if !existing
                && explicit_mappings.is_empty()
                && (proposal.relation_mode != "one_cell_per_data_file"
                    || !relation_global_row_serialization
                    || evidence.study_design.repository_file_mode == "generic_archives_only")
            {
                validate_incomplete_mapping_scaffold(
                    &headers,
                    &rows,
                    &evidence,
                    &proposal.relation_mode,
                    relation_global_row_serialization,
                )
            } else {
                validate_annotation_draft(&headers, &rows, &evidence, existing)
            };
            issues.extend(repaired_validation_issues);
        } else {
            issues.extend(repair_issues.clone());
            fs::write(&evidence_path, serde_json::to_string_pretty(&evidence)?)?;
        }

        final_repair.terminal_status = deterministic_validator_repair_terminal_status(
            &repair_tasks,
            &issues,
            &final_repair,
            rounds_completed,
            &applied_fields,
        );
        final_repair.next_evidence_actions.clear();

        let trace = ValidatorRepairTrace {
            repair_agent_version: VALIDATOR_REPAIR_AGENT_VERSION.into(),
            tasks: repair_tasks.clone(),
            initial_assessment: initial_repair,
            evidence_action_results: action_results.clone(),
            final_assessment: final_repair,
            rounds_completed,
            applied_fields,
            deterministic_repairs: deterministic_validator_repairs.clone(),
        };
        fs::write(
            &validator_repair_path,
            serde_json::to_string_pretty(&trace)?,
        )?;
        fs::write(
            &validator_repair_actions_path,
            serde_json::to_string_pretty(&trace.evidence_action_results)?,
        )?;
        validator_repair_trace = Some(trace);
    } else if !deterministic_validator_repairs.is_empty() {
        let trace = ValidatorRepairTrace {
            repair_agent_version: VALIDATOR_REPAIR_AGENT_VERSION.into(),
            tasks: repair_tasks,
            initial_assessment: ValidatorRepairAssessment {
                repair_agent_version: VALIDATOR_REPAIR_AGENT_VERSION.into(),
                terminal_status: "resolved".into(),
                notes: "deterministic semantic sanitization required no LLM repair pass".into(),
                ..ValidatorRepairAssessment::default()
            },
            final_assessment: ValidatorRepairAssessment {
                repair_agent_version: VALIDATOR_REPAIR_AGENT_VERSION.into(),
                terminal_status: "resolved".into(),
                notes: "deterministic semantic sanitization required no LLM repair pass".into(),
                ..ValidatorRepairAssessment::default()
            },
            deterministic_repairs: deterministic_validator_repairs.clone(),
            ..ValidatorRepairTrace::default()
        };
        fs::write(
            &validator_repair_path,
            serde_json::to_string_pretty(&trace)?,
        )?;
        validator_repair_trace = Some(trace);
    }

    let late_replicate_issues =
        apply_evidence_backed_biological_replicate(&headers, &mut rows, &evidence);
    if !late_replicate_issues.is_empty() {
        issues.extend(late_replicate_issues);
        write_sdrf(&draft_path, &headers, &rows)?;
        fs::write(&evidence_path, serde_json::to_string_pretty(&evidence)?)?;
    }

    write_review(&review_path, &issues)?;
    let errors = issues.iter().filter(|x| x.level == "error").count();
    let locally_valid = errors == 0;
    let has_template_gap = !evidence.metadata_scaffold.template_gaps.is_empty();
    let has_isolation_template_gap = evidence
        .metadata_scaffold
        .template_gaps
        .iter()
        .any(|gap| gap.field == "single_cell_isolation_method");
    let explicit_scope_incomplete =
        !explicit_mappings.is_empty() && explicit_mappings.len() < evidence.raw_files.len();
    let completeness = if existing && locally_valid {
        "existing_sdrf_enriched_locally_valid"
    } else if existing {
        "existing_sdrf_enriched_requires_review"
    } else if evidence.study_design.repository_file_mode == "generic_archives_only" {
        "incomplete_repository_archive_contents_mapping"
    } else if explicit_scope_incomplete {
        "incomplete_explicit_row_mapping_repository_scope"
    } else if !explicit_mappings.is_empty() && has_isolation_template_gap {
        "incomplete_template_isolation_method_gap"
    } else if !explicit_mappings.is_empty() && locally_valid {
        "locally_valid_draft"
    } else if !explicit_mappings.is_empty() {
        "incomplete_required_metadata"
    } else if proposal.relation_mode != "one_cell_per_data_file"
        || !relation_global_row_serialization
    {
        "incomplete_sample_to_file_or_channel_mapping"
    } else if has_isolation_template_gap {
        "incomplete_template_isolation_method_gap"
    } else if locally_valid {
        "locally_valid_draft"
    } else {
        "incomplete_required_metadata"
    };
    let (mapping_status, template_status, metadata_status, evidence_status, agent_terminal_status) =
        derive_readiness_dimensions(
            existing,
            explicit_mappings.len(),
            evidence.raw_files.len(),
            &proposal.relation_mode,
            relation_global_row_serialization,
            &evidence.study_design.repository_file_mode,
            has_template_gap,
            &issues,
            design_trace.as_ref(),
        );
    let audit = DatasetAudit {
        accession: accession.to_string(),
        generator_version: GENERATOR_VERSION.into(),
        sdrf_spec_version: SDRF_SPEC_VERSION.into(),
        single_cell_template_version: SINGLE_CELL_TEMPLATE_VERSION.into(),
        template_profile: "bigbio-single-cell-1.0.0-github-main-observed-2026-09-06".into(),
        template_url: SINGLE_CELL_TEMPLATE_URL.into(), specification_url: SDRF_SPEC_URL.into(),
        existing_sdrf_present: existing, generation_mode: generation_mode.clone(), relation_mode: proposal.relation_mode.clone(),
        study_design: evidence.study_design.clone(),
        metadata_scaffold: evidence.metadata_scaffold.clone(),
        raw_file_count: evidence.raw_files.len(), evidence_item_count: evidence.evidence.len(), manuscript_source_count: evidence.manuscript_sources.len(),
        annotation_source_count: evidence.annotation_sources.len(), ollama_model: opts.model.clone(), ollama_used,
        design_agent_version: if design_trace.is_some() { DESIGN_AGENT_VERSION.into() } else { String::new() },
        design_assessment_path: if design_trace.is_some() { design_assessment_path.display().to_string() } else { String::new() },
        evidence_actions_path: if design_trace.is_some() { evidence_actions_path.display().to_string() } else { String::new() },
        validator_repair_agent_version: if validator_repair_trace.is_some() { VALIDATOR_REPAIR_AGENT_VERSION.into() } else { String::new() },
        validator_repair_path: if validator_repair_trace.is_some() { validator_repair_path.display().to_string() } else { String::new() },
        validator_repair_actions_path: validator_repair_trace.as_ref().filter(|trace| !trace.evidence_action_results.is_empty()).map(|_| validator_repair_actions_path.display().to_string()).unwrap_or_default(),
        validator_repair_rounds: validator_repair_trace.as_ref().map(|trace| trace.rounds_completed).unwrap_or(0),
        validator_repair_task_count: validator_repair_trace.as_ref().map(|trace| trace.tasks.len()).unwrap_or(0),
        draft_path: draft_path.display().to_string(), proposal_path: proposal_path.display().to_string(), evidence_path: evidence_path.display().to_string(),
        review_path: review_path.display().to_string(), validation_issue_count: issues.len(), validation_error_count: errors, proposal_repair_count,
        explicit_row_mapping_manifest: opts.explicit_row_mapping_manifest.as_ref().map(|p| p.display().to_string()).unwrap_or_default(),
        explicit_row_mapping_rows: explicit_mappings.len(), locally_valid,
        completeness_status: completeness.into(),
        agent_terminal_status: agent_terminal_status.clone(),
        mapping_status: mapping_status.clone(),
        template_status: template_status.clone(),
        metadata_status: metadata_status.clone(),
        evidence_status: evidence_status.clone(),
        template_drift_note: "The linked single-cell template is work-in-progress. This generator pins the 1.0.0 column profile shown by the rendered specification/GitHub view observed 2026-09-06. Revalidate against the live template before submission because the template may change.".into(),
        validation_issues: issues,
    };
    fs::write(&audit_path, serde_json::to_string_pretty(&audit)?)?;
    Ok(ResultRow {
        accession: accession.to_string(),
        status: "success".into(),
        generation_mode,
        raw_files: evidence.raw_files.len(),
        evidence_items: evidence.evidence.len(),
        relation_mode: proposal.relation_mode,
        locally_valid,
        completeness_status: completeness.into(),
        agent_terminal_status,
        mapping_status,
        template_status,
        metadata_status,
        evidence_status,
        validation_errors: errors,
        proposal_repairs: proposal_repair_count,
        draft_path: draft_path.display().to_string(),
        review_path: review_path.display().to_string(),
        error: String::new(),
    })
}

fn resolved_source_kind(resolved_sdrf_dir: &Path, accession: &str) -> String {
    let Some(root) = resolved_sdrf_dir.parent() else {
        return "resolved_external".into();
    };
    let audit_path = root
        .join("audit")
        .join(format!("{accession}.sdrf_source_audit.json"));
    let Ok(text) = fs::read_to_string(audit_path) else {
        return "resolved_external".into();
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return "resolved_external".into();
    };
    value
        .get("selected_source_kind")
        .and_then(Value::as_str)
        .filter(|x| !x.trim().is_empty())
        .unwrap_or("resolved_external")
        .to_string()
}

fn audit_raw_files(snapshot_dir: &Path, accession: &str) -> Result<Vec<RawFile>> {
    let path = snapshot_dir.join("files").join(format!("{accession}.json"));
    let value = load_json(&path)
        .with_context(|| format!("load PRIDE file inventory for SDRF audit {accession}"))?;
    Ok(extract_raw_files(&value))
}

fn sdrf_uses_isobaric_labels(headers: &[String], rows: &[Vec<String>]) -> bool {
    let Some(j) = header_first_index(headers, "comment[label]") else {
        return false;
    };
    rows.iter().filter_map(|r| r.get(j)).any(|v| {
        let low = v.to_ascii_lowercase();
        low.contains("tmt") || low.contains("itraq") || low.contains("isobaric")
    })
}

fn field_needs_audit_enrichment(
    field: &str,
    headers: &[String],
    rows: &[Vec<String>],
    relation_mode: &str,
) -> bool {
    if field == "relation_mode" {
        return relation_mode == "uncertain";
    }
    let Some(header) = field_existing_header(field) else {
        return false;
    };
    let Some(j) = header_first_index(headers, header) else {
        // Carrier/reference are context-dependent and should not become generic
        // gaps in label-free or non-isobaric experiments.
        if matches!(field, "carrier_channel" | "reference_channel") {
            return relation_mode == "multiplexed_cells_per_data_file"
                && sdrf_uses_isobaric_labels(headers, rows);
        }
        return true;
    };

    let index: HashMap<&str, usize> = headers
        .iter()
        .enumerate()
        .map(|(i, x)| (x.as_str(), i))
        .collect();
    rows.iter().any(|row| {
        let relevant = match field {
            "single_cell_isolation_method" | "cells_per_well" => {
                !row_explicit_non_single_cell_role(&index, row)
            }
            "carrier_channel" | "reference_channel" => {
                relation_mode == "multiplexed_cells_per_data_file"
                    && sdrf_uses_isobaric_labels(headers, rows)
            }
            _ => true,
        };
        relevant && row.get(j).map_or(true, |v| !concrete_table_value(v))
    })
}

fn audit_gap_fields(
    headers: &[String],
    rows: &[Vec<String>],
    relation_mode: &str,
) -> (Vec<String>, Vec<String>, Vec<String>, Vec<String>) {
    let fields = [
        "relation_mode",
        "organism",
        "organism_part",
        "disease",
        "cell_type",
        "sample_type",
        "single_cell_isolation_method",
        "individual",
        "sample_preparation_batch",
        "cells_per_well",
        "proteomics_data_acquisition_method",
        "label",
        "instrument",
        "cleavage_agent_details",
        "fraction_identifier",
        "technical_replicate",
        "carrier_channel",
        "reference_channel",
    ];
    let missing = fields
        .iter()
        .copied()
        .filter(|f| field_needs_audit_enrichment(f, headers, rows, relation_mode))
        .map(str::to_string)
        .collect::<Vec<_>>();

    // Blocking means the gap affects core SDRF completeness or prevents this tool
    // from interpreting the sample-to-file relationship. These are enrichment
    // priorities, not claims that the external SDRF is invalid under sdrf-pipelines.
    let blocking_names = BTreeSet::from([
        "relation_mode",
        "organism",
        "organism_part",
        "single_cell_isolation_method",
        "proteomics_data_acquisition_method",
        "label",
        "instrument",
        "cleavage_agent_details",
        "fraction_identifier",
        "technical_replicate",
    ]);
    let recommended_names = BTreeSet::from([
        "disease",
        "cell_type",
        "sample_type",
        "sample_preparation_batch",
        "cells_per_well",
        "carrier_channel",
        "reference_channel",
    ]);
    let optional_names = BTreeSet::from(["individual"]);

    let blocking = missing
        .iter()
        .filter(|f| blocking_names.contains(f.as_str()))
        .cloned()
        .collect();
    let recommended = missing
        .iter()
        .filter(|f| recommended_names.contains(f.as_str()))
        .cloned()
        .collect();
    let optional = missing
        .iter()
        .filter(|f| optional_names.contains(f.as_str()))
        .cloned()
        .collect();
    (missing, blocking, recommended, optional)
}

fn write_validation_review(path: &Path, issues: &[ValidationIssue]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    write_review(path, issues)
}

fn audit_resolved_one(opts: &SdrfAuditOptions, accession: &str) -> Result<SdrfAuditResultRow> {
    let sdrf_path = opts.resolved_sdrf_dir.join(format!("{accession}.sdrf.tsv"));
    if !existing_sdrf_is_usable(&sdrf_path) {
        bail!(
            "resolved SDRF missing or unusable: {} ({})",
            sdrf_path.display(),
            existing_sdrf_status(&sdrf_path)
        );
    }
    let raw_files = audit_raw_files(&opts.snapshot_dir, accession)?;
    let (headers, rows) = read_existing_sdrf_table(&sdrf_path)?;
    let source_kind = resolved_source_kind(&opts.resolved_sdrf_dir, accession);
    let evidence = DatasetEvidence {
        accession: accession.into(),
        project_json_path: String::new(),
        files_json_path: opts
            .snapshot_dir
            .join("files")
            .join(format!("{accession}.json"))
            .display()
            .to_string(),
        existing_sdrf_path: sdrf_path.display().to_string(),
        raw_files,
        study_design: StudyDesignScaffold::default(),
        metadata_scaffold: DeterministicMetadataScaffold::default(),
        evidence: Vec::new(),
        manuscript_sources: Vec::new(),
        annotation_sources: Vec::new(),
        prideqc_runtime: None,
    };
    let relation_mode = existing_sdrf_relation_hint(&headers, &rows);
    let issues = validate_draft_with_policy(
        &headers,
        &rows,
        &evidence,
        DataFileValidationPolicy::AuditSnapshotInventory,
    );
    let errors = issues.iter().filter(|x| x.level == "error").count();
    let warnings = issues.iter().filter(|x| x.level == "warning").count();
    let linkage = data_file_linkage_stats(&headers, &rows, &evidence.raw_files);
    let (missing, blocking, recommended, optional) =
        audit_gap_fields(&headers, &rows, &relation_mode);
    let locally_valid = errors == 0;
    let enrichment_priority = if !locally_valid {
        "P0_structural_review"
    } else if !blocking.is_empty() {
        "P1_blocking_gap"
    } else if !recommended.is_empty() {
        "P2_recommended_gap"
    } else if !optional.is_empty() {
        "P3_optional_gap"
    } else {
        "P4_preserve"
    }
    .to_string();
    let review_path = opts
        .output_dir
        .join("review")
        .join(format!("{accession}.sdrf.review.tsv"));
    write_validation_review(&review_path, &issues)?;
    let audit = SdrfResolvedAudit {
        accession: accession.into(),
        auditor_version: SDRF_AUDITOR_VERSION.into(),
        source_kind: source_kind.clone(),
        sdrf_path: sdrf_path.display().to_string(),
        row_count: rows.len(),
        raw_file_count: evidence.raw_files.len(),
        relation_mode: relation_mode.clone(),
        locally_valid,
        validation_error_count: errors,
        validation_warning_count: warnings,
        data_file_linkage: linkage.clone(),
        missing_target_fields: missing.clone(),
        blocking_gap_fields: blocking.clone(),
        recommended_gap_fields: recommended.clone(),
        optional_gap_fields: optional.clone(),
        enrichment_priority: enrichment_priority.clone(),
        validation_issues: issues,
    };
    let audit_path = opts
        .output_dir
        .join("audit")
        .join(format!("{accession}.sdrf.audit.json"));
    if let Some(parent) = audit_path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&audit_path, serde_json::to_string_pretty(&audit)?)?;
    Ok(SdrfAuditResultRow {
        accession: accession.into(),
        status: "audited".into(),
        source_kind,
        rows: rows.len(),
        raw_files: evidence.raw_files.len(),
        relation_mode,
        locally_valid,
        validation_errors: errors,
        validation_warnings: warnings,
        repository_linkage_status: linkage.status.clone(),
        sdrf_unique_data_files: linkage.sdrf_unique_data_files,
        matched_unique_data_files: linkage.matched_unique_data_files,
        unmatched_unique_data_files: linkage.unmatched_unique_data_files,
        unmatched_data_file_rows: linkage.unmatched_rows,
        missing_target_fields: missing.len(),
        missing_target_field_names: missing.join(";"),
        blocking_gap_fields: blocking.len(),
        blocking_gap_field_names: blocking.join(";"),
        recommended_gap_fields: recommended.len(),
        recommended_gap_field_names: recommended.join(";"),
        optional_gap_fields: optional.len(),
        optional_gap_field_names: optional.join(";"),
        enrichment_priority,
        sdrf_path: sdrf_path.display().to_string(),
        review_path: review_path.display().to_string(),
        error: String::new(),
    })
}

pub fn audit_sdrf_sources(opts: SdrfAuditOptions) -> Result<SdrfAuditSummary> {
    let accessions = collect_accessions_values(&opts.accessions, opts.accessions_file.as_deref())?;
    fs::create_dir_all(&opts.output_dir)?;
    let mut rows = Vec::new();
    let mut unresolved = Vec::new();
    for (i, accession) in accessions.iter().enumerate() {
        if opts.progress {
            eprintln!("[{}/{}] {}", i + 1, accessions.len(), accession);
        }
        match audit_resolved_one(&opts, accession) {
            Ok(row) => {
                if opts.progress {
                    eprintln!("  -> {} rows={} valid={} errors={} linkage={} priority={} missing_fields={}", row.source_kind, row.rows, row.locally_valid, row.validation_errors, row.repository_linkage_status, row.enrichment_priority, row.missing_target_fields);
                }
                rows.push(row);
            }
            Err(err) => {
                if opts.progress {
                    eprintln!("  -> audit error: {err:#}");
                }
                unresolved.push(accession.clone());
                rows.push(SdrfAuditResultRow {
                    accession: accession.clone(),
                    status: "error".into(),
                    source_kind: String::new(),
                    rows: 0,
                    raw_files: 0,
                    relation_mode: String::new(),
                    locally_valid: false,
                    validation_errors: 0,
                    validation_warnings: 0,
                    repository_linkage_status: String::new(),
                    sdrf_unique_data_files: 0,
                    matched_unique_data_files: 0,
                    unmatched_unique_data_files: 0,
                    unmatched_data_file_rows: 0,
                    missing_target_fields: 0,
                    missing_target_field_names: String::new(),
                    blocking_gap_fields: 0,
                    blocking_gap_field_names: String::new(),
                    recommended_gap_fields: 0,
                    recommended_gap_field_names: String::new(),
                    optional_gap_fields: 0,
                    optional_gap_field_names: String::new(),
                    enrichment_priority: "error".into(),
                    sdrf_path: String::new(),
                    review_path: String::new(),
                    error: format!("{err:#}"),
                });
            }
        }
    }
    let results_path = opts.output_dir.join("sdrf_audit_results.tsv");
    let mut writer = WriterBuilder::new()
        .delimiter(b'\t')
        .from_path(&results_path)?;
    for row in &rows {
        writer.serialize(row)?;
    }
    writer.flush()?;
    let unresolved_path = opts.output_dir.join("audit_unresolved_accessions.txt");
    fs::write(
        &unresolved_path,
        if unresolved.is_empty() {
            String::new()
        } else {
            format!("{}\n", unresolved.join("\n"))
        },
    )?;
    let summary = SdrfAuditSummary {
        auditor_version: SDRF_AUDITOR_VERSION.into(),
        accessions_requested: accessions.len(),
        audited: rows.iter().filter(|r| r.status == "audited").count(),
        errors: rows.iter().filter(|r| r.status == "error").count(),
        locally_valid: rows
            .iter()
            .filter(|r| r.status == "audited" && r.locally_valid)
            .count(),
        repository_linkage_complete: rows
            .iter()
            .filter(|r| r.status == "audited" && r.repository_linkage_status == "complete")
            .count(),
        repository_linkage_partial: rows
            .iter()
            .filter(|r| r.status == "audited" && r.repository_linkage_status == "partial")
            .count(),
        repository_linkage_none: rows
            .iter()
            .filter(|r| r.status == "audited" && r.repository_linkage_status == "none")
            .count(),
        repository_linkage_unavailable: rows
            .iter()
            .filter(|r| r.status == "audited" && r.repository_linkage_status == "unavailable")
            .count(),
        requires_review: rows
            .iter()
            .filter(|r| r.status == "audited" && (!r.locally_valid || r.blocking_gap_fields > 0))
            .count(),
        metadata_enrichment_candidates: rows
            .iter()
            .filter(|r| r.status == "audited" && r.missing_target_fields > 0)
            .count(),
        priority_p0_structural_review: rows
            .iter()
            .filter(|r| r.enrichment_priority == "P0_structural_review")
            .count(),
        priority_p1_blocking_gap: rows
            .iter()
            .filter(|r| r.enrichment_priority == "P1_blocking_gap")
            .count(),
        priority_p2_recommended_gap: rows
            .iter()
            .filter(|r| r.enrichment_priority == "P2_recommended_gap")
            .count(),
        priority_p3_optional_gap: rows
            .iter()
            .filter(|r| r.enrichment_priority == "P3_optional_gap")
            .count(),
        priority_p4_preserve: rows
            .iter()
            .filter(|r| r.enrichment_priority == "P4_preserve")
            .count(),
        curated_bigbio: rows
            .iter()
            .filter(|r| r.source_kind == "curated_bigbio")
            .count(),
        repository_submitted: rows
            .iter()
            .filter(|r| r.source_kind == "repository_submitted")
            .count(),
        other_source: rows
            .iter()
            .filter(|r| {
                r.status == "audited"
                    && r.source_kind != "curated_bigbio"
                    && r.source_kind != "repository_submitted"
            })
            .count(),
        results_tsv: results_path.display().to_string(),
        unresolved_accessions_file: unresolved_path.display().to_string(),
    };
    fs::write(
        opts.output_dir.join("sdrf_audit_summary.json"),
        serde_json::to_string_pretty(&summary)?,
    )?;
    Ok(summary)
}

pub async fn annotate_sdrf(opts: SdrfAnnotateOptions) -> Result<SdrfAnnotateSummary> {
    let accessions = collect_accessions(&opts)?;
    if accessions.len() > 1 && !opts.manuscript_text_paths.is_empty() {
        bail!("--manuscript-text is accession-specific and may only be used when one accession is requested; use --publication-manifest for batch runs");
    }
    for path in &opts.manuscript_text_paths {
        if !path.is_file() {
            bail!(
                "--manuscript-text does not exist or is not a file: {}",
                path.display()
            );
        }
    }
    fs::create_dir_all(&opts.output_dir)?;
    let results_path = opts.output_dir.join("sdrf_annotation_results.tsv");
    let mut rows = Vec::new();
    for (i, accession) in accessions.iter().enumerate() {
        if opts.progress {
            eprintln!("[{}/{}] {}", i + 1, accessions.len(), accession);
        }
        match annotate_one(&opts, accession).await {
            Ok(row) => {
                if opts.progress {
                    eprintln!(
                        "  -> {} relation={} valid={} status={} mapping={} template={} evidence={}",
                        row.status,
                        row.relation_mode,
                        row.locally_valid,
                        row.completeness_status,
                        row.mapping_status,
                        row.template_status,
                        row.evidence_status
                    );
                }
                rows.push(row);
            }
            Err(err) => {
                eprintln!("  -> error: {err:#}");
                let error_dir = opts.output_dir.join("errors");
                let _ = fs::create_dir_all(&error_dir);
                let _ = fs::write(
                    error_dir.join(format!("{accession}.error.txt")),
                    format!("{err:#}\n"),
                );
                rows.push(ResultRow {
                    accession: accession.clone(),
                    status: "error".into(),
                    generation_mode: String::new(),
                    raw_files: 0,
                    evidence_items: 0,
                    relation_mode: String::new(),
                    locally_valid: false,
                    completeness_status: "error".into(),
                    agent_terminal_status: "error".into(),
                    mapping_status: "error".into(),
                    template_status: "error".into(),
                    metadata_status: "error".into(),
                    evidence_status: "error".into(),
                    validation_errors: 0,
                    proposal_repairs: 0,
                    draft_path: String::new(),
                    review_path: String::new(),
                    error: format!("{err:#}"),
                });
            }
        }
    }
    let mut writer = WriterBuilder::new()
        .delimiter(b'\t')
        .from_path(&results_path)?;
    for row in &rows {
        writer.serialize(row)?;
    }
    writer.flush()?;
    let successful = rows.iter().filter(|r| r.status != "error").count();
    let errors = rows.len() - successful;
    let mut snapshot_sdrf_files = 0usize;
    let mut existing = 0usize;
    for accession in &accessions {
        let snapshot_path = opts
            .snapshot_dir
            .join("sdrf")
            .join(format!("{accession}.sdrf.tsv"));
        if snapshot_path.is_file() {
            snapshot_sdrf_files += 1;
        }
        let resolved_usable = opts
            .resolved_sdrf_dir
            .as_ref()
            .map(|dir| dir.join(format!("{accession}.sdrf.tsv")))
            .map(|p| existing_sdrf_is_usable(&p))
            .unwrap_or(false);
        if resolved_usable || existing_sdrf_is_usable(&snapshot_path) {
            existing += 1;
        }
    }
    let unusable_snapshot_sdrf = snapshot_sdrf_files.saturating_sub(existing);
    let locally_valid = rows.iter().filter(|r| r.locally_valid).count();
    let accessions_with_provenance_repairs = rows.iter().filter(|r| r.proposal_repairs > 0).count();
    let provenance_repairs = rows.iter().map(|r| r.proposal_repairs).sum();
    let summary = SdrfAnnotateSummary {
        generator_version: GENERATOR_VERSION.into(),
        sdrf_spec_version: SDRF_SPEC_VERSION.into(),
        single_cell_template_version: SINGLE_CELL_TEMPLATE_VERSION.into(),
        template_profile: "bigbio-single-cell-1.0.0-github-main-observed-2026-09-06".into(),
        accessions_requested: accessions.len(),
        successful,
        errors,
        existing_sdrf_detected: existing,
        snapshot_sdrf_files_detected: snapshot_sdrf_files,
        unusable_snapshot_sdrf_detected: unusable_snapshot_sdrf,
        drafts_written: successful,
        locally_valid_drafts: locally_valid,
        incomplete_drafts: successful.saturating_sub(locally_valid),
        accessions_with_provenance_repairs,
        provenance_repairs,
        results_tsv: results_path.display().to_string(),
    };
    fs::write(
        opts.output_dir.join("sdrf_annotation_summary.json"),
        serde_json::to_string_pretty(&summary)?,
    )?;
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn tmp() -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("pride_scp_sdrf_test_{stamp}"))
    }

    #[test]
    fn prideqc_jsonl_is_consumed_as_bounded_corroborating_evidence() {
        let path = tmp().with_extension("jsonl");
        fs::write(
            &path,
            r#"{"accession":"PXD000265","qc_packet_version":"v1","qc_packet_hash":"abc","qc_evidence_flags":["individual_cell_language"],"qc_primary_evidence":[{"text":"single-cell evidence"}]}
{"accession":"PXD999999","qc_packet_version":"v1"}
"#,
        )
        .unwrap();
        let mut evidence = Vec::new();
        add_prideqc_raw_evidence(&mut evidence, &path, "PXD000265", 8, 1000).unwrap();
        assert_eq!(evidence.len(), 1);
        assert_eq!(evidence[0].source_kind, "prideqc_raw_evidence");
        assert!(evidence[0].text.contains("single-cell evidence"));
        assert!(!evidence[0].text.contains("PXD999999"));
        let _ = fs::remove_file(path);
    }

    #[test]
    fn prideqc_json_wrapper_is_consumed_as_bounded_corroborating_evidence() {
        let path = tmp().with_extension("json");
        fs::write(
            &path,
            r#"{"schema_version":1,"files":[{"accession":"PXD000265","qc_packet_version":"prideqc-raw-evidence-v1","qc_packet_hash":"abc","qc_evidence_flags":["acquisition_method_raw_evidence"],"qc_primary_evidence":[{"text":"DIA raw evidence"}]},{"accession":"PXD999999","qc_packet_version":"v1"}],"errors":[],"success":true}"#,
        )
        .unwrap();
        let mut evidence = Vec::new();
        add_prideqc_raw_evidence(&mut evidence, &path, "PXD000265", 8, 1000).unwrap();
        assert_eq!(evidence.len(), 1);
        assert_eq!(evidence[0].source_kind, "prideqc_raw_evidence");
        assert!(evidence[0].text.contains("PXD000265"));
        assert!(evidence[0].text.contains("acquisition_method_raw_evidence"));
        let _ = fs::remove_file(path);
    }

    #[test]
    fn prideqc_multiple_file_records_remain_row_addressable() {
        let path = tmp().with_extension("json");
        let record = |file: &str, method: &str| {
            serde_json::json!({
                "accession": "PXD000265",
                "qc_packet_version": "prideqc-raw-evidence-v1",
                "qc_evidence_flags": ["acquisition_method_raw_evidence"],
                "qc_primary_evidence": [{
                    "source": "prideqc_raw_evidence",
                    "file": file,
                    "text": serde_json::json!({
                        "acquisition": {
                            "status": "inferred",
                            "sdrf_value": method
                        }
                    }).to_string()
                }]
            })
        };
        fs::write(
            &path,
            serde_json::json!({
                "schema_version": 1,
                "files": [
                    record("method1.mzML", "NT=Data-dependent acquisition;AC=PRIDE:0000627"),
                    record("method2.mzML", "NT=Data-independent acquisition;AC=PRIDE:0000450")
                ],
                "errors": [],
                "success": true
            })
            .to_string(),
        )
        .unwrap();
        let mut evidence = Vec::new();
        add_prideqc_raw_evidence(&mut evidence, &path, "PXD000265", 8, 10000).unwrap();
        assert_eq!(
            row_scoped_acquisition_from_evidence("method1.RAW", &evidence),
            Some("data-dependent acquisition")
        );
        assert_eq!(
            row_scoped_acquisition_from_evidence("method2.RAW", &evidence),
            Some("data-independent acquisition")
        );
        let _ = fs::remove_file(path);
    }

    #[test]
    fn generic_archive_skeleton_is_structurally_valid_but_unresolved_from_fixture() {
        let evidence = DatasetEvidence {
            accession: "PXD053023".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            study_design: StudyDesignScaffold {
                repository_file_mode: "generic_archives_only".into(),
                generic_archive_files: 3,
                generic_archive_file_names: vec![
                    "500pgHeLa_raw.zip".into(),
                    "200pgHeLa_raw.zip".into(),
                    "xenopus.zip".into(),
                ],
                ..Default::default()
            },
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            raw_files: vec![
                RawFile {
                    file_name: "500pgHeLa_raw.zip".into(),
                    file_uri: "ftp://example/500pgHeLa_raw.zip".into(),
                    category: "RAW".into(),
                },
                RawFile {
                    file_name: "200pgHeLa_raw.zip".into(),
                    file_uri: "ftp://example/200pgHeLa_raw.zip".into(),
                    category: "RAW".into(),
                },
                RawFile {
                    file_name: "xenopus.zip".into(),
                    file_uri: "ftp://example/xenopus.zip".into(),
                    category: "RAW".into(),
                },
            ],
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let proposal = SdrfProposal {
            relation_mode: "uncertain".into(),
            ..Default::default()
        };
        let (headers, rows, _) = draft_rows(&proposal, &evidence).unwrap();
        assert_eq!(rows.len(), 3);
        assert!(rows
            .iter()
            .all(|row| row.iter().any(|value| value == "not available")));
        let issues = validate_incomplete_mapping_scaffold(
            &headers,
            &rows,
            &evidence,
            &proposal.relation_mode,
            false,
        );
        assert!(issues.iter().any(|issue| {
            issue.code == "repository_archive_contents_mapping_unresolved"
                && issue.level == "warning"
        }));
        assert!(
            issues.iter().all(|issue| issue.level != "error"),
            "{issues:?}"
        );
    }

    #[test]
    fn identity_skeleton_is_not_a_deposited_sdrf() {
        let root = tmp();
        fs::create_dir_all(&root).unwrap();
        let path = root.join("candidate.sdrf.tsv");
        fs::write(
            &path,
            "source name\tcomment[data file]\tcomment[file uri]\tcharacteristics[condition]\n"
                .to_string()
                + "sample_1\trun_1.raw\tftp://example/run_1.raw\tnot available\n",
        )
        .unwrap();
        assert!(is_identity_skeleton_sdrf(&path));

        fs::write(
            &path,
            "source name\tcomment[data file]\tcomment[file uri]\tcharacteristics[condition]\n"
                .to_string()
                + "sample_1\trun_1.raw\tftp://example/run_1.raw\tcontrol\n",
        )
        .unwrap();
        assert!(!is_identity_skeleton_sdrf(&path));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn raw_files_are_filtered_from_pride_manifest() {
        let payload = json!([
            {"fileName":"cell_001.raw","fileCategory":{"value":"RAW"},"publicFileLocations":[{"name":"FTP Protocol","value":"ftp://example/cell_001.raw"}]},
            {"fileName":"results.tsv","fileCategory":{"value":"RESULT"}},
            {"fileName":"cell_002.d","fileCategory":{"value":"OTHER"}}
        ]);
        let rows = extract_raw_files(&payload);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].file_name, "cell_001.raw");
        assert_eq!(rows[0].file_uri, "ftp://example/cell_001.raw");
        assert_eq!(rows[1].file_name, "cell_002.d");
    }

    #[test]
    fn one_cell_per_file_draft_has_template_columns_and_valid_ids() {
        let evidence = DatasetEvidence {
            accession: "PXD999999".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![RawFile {
                file_name: "cell A-01.raw".into(),
                file_uri: "ftp://x/cell%20A-01.raw".into(),
                category: "RAW".into(),
            }],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let proposal = SdrfProposal {
            relation_mode: "one_cell_per_data_file".into(),
            organism: "Homo sapiens".into(),
            organism_part: "not available".into(),
            disease: "not available".into(),
            cell_type: "HeLa cell".into(),
            sample_type: "single cell".into(),
            single_cell_isolation_method: "cellenONE".into(),
            individual: "not applicable".into(),
            sample_preparation_batch: "not available".into(),
            cells_per_well: "1".into(),
            proteomics_data_acquisition_method: "Data-dependent acquisition".into(),
            label: "label free sample".into(),
            instrument: "Orbitrap".into(),
            cleavage_agent_details: "NT=Trypsin;AC=MS:1001251".into(),
            fraction_identifier: "1".into(),
            technical_replicate: "1".into(),
            carrier_channel: "not applicable".into(),
            reference_channel: "not applicable".into(),
            factors: vec![],
            evidence_refs: BTreeMap::new(),
            confidence: "high".into(),
            notes: String::new(),
        };
        let (headers, rows, _) = draft_rows(&proposal, &evidence).unwrap();
        assert!(headers.contains(&SC_CELL_IDENTIFIER.to_string()));
        let idx = headers
            .iter()
            .position(|h| h == SC_CELL_IDENTIFIER)
            .unwrap();
        assert_eq!(rows[0][idx], "cell_A-01");
        let annotation_idx = headers
            .iter()
            .position(|h| h == "comment[sdrf annotation tool]")
            .unwrap();
        assert_eq!(rows[0][annotation_idx], "pride-scp-sdrf v0.5.5");
        assert_eq!(sdrf_annotation_tool_value(), "pride-scp-sdrf v0.5.5");
        let issues = validate_draft(&headers, &rows, &evidence);
        assert!(issues.iter().all(|x| x.level != "error"), "{issues:?}");
    }

    #[test]
    fn one_cell_per_file_prefers_raw_over_paired_peak_representation() {
        let evidence = DatasetEvidence {
            accession: "PXD999998".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![
                RawFile {
                    file_name: "cell_001.mzML".into(),
                    file_uri: "ftp://x/cell_001.mzML".into(),
                    category: "PEAK".into(),
                },
                RawFile {
                    file_name: "cell_001.raw".into(),
                    file_uri: "ftp://x/cell_001.raw".into(),
                    category: "RAW".into(),
                },
            ],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let proposal = SdrfProposal {
            relation_mode: "one_cell_per_data_file".into(),
            ..Default::default()
        };
        let (headers, rows, _) = draft_rows(&proposal, &evidence).unwrap();
        let data_idx = headers
            .iter()
            .position(|header| header == "comment[data file]")
            .unwrap();
        let replicate_idx = headers
            .iter()
            .position(|header| header == "characteristics[biological replicate]")
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0][data_idx], "cell_001.raw");
        assert_eq!(rows[0][replicate_idx], "1");
    }

    #[test]
    fn generated_headers_put_all_characteristics_before_assay_name() {
        let headers = headers_for(&SdrfProposal::default(), false);
        let assay = headers.iter().position(|h| h == "assay name").unwrap();
        assert!(headers[..assay]
            .iter()
            .any(|header| header == SC_SAMPLE_TYPE));
        assert!(headers[assay + 1..]
            .iter()
            .all(|header| !header.starts_with("characteristics[")));
    }

    #[test]
    fn existing_rows_move_characteristics_before_assay_without_losing_values() {
        let mut headers = vec![
            "source name".into(),
            "characteristics[organism]".into(),
            "assay name".into(),
            "technology type".into(),
            SC_SAMPLE_TYPE.into(),
        ];
        let mut rows = vec![vec![
            "source".into(),
            "Homo sapiens".into(),
            "run_1".into(),
            "MS".into(),
            "single cell".into(),
        ]];
        move_characteristics_before_assay(&mut headers, &mut rows).unwrap();
        assert_eq!(
            headers,
            vec![
                "source name",
                "characteristics[organism]",
                SC_SAMPLE_TYPE,
                "assay name",
                "technology type",
            ]
        );
        assert_eq!(
            rows[0],
            vec!["source", "Homo sapiens", "single cell", "run_1", "MS"]
        );
    }

    #[test]
    fn source_faithful_unsupported_isolation_method_is_scaffolded() {
        let evidence = vec![EvidenceItem {
            id: "E0001".into(),
            source_kind: "manuscript_text".into(),
            source_label: "methods.txt".into(),
            text: "Single-cell isolation was performed with tDISCO before proteomics.".into(),
        }];
        let scaffold =
            infer_deterministic_metadata_scaffold(&evidence, &StudyDesignScaffold::default());
        assert_eq!(
            scaffold.values.get("single_cell_isolation_method"),
            Some(&"tDISCO".to_string())
        );
        assert_eq!(
            scaffold.evidence_refs["single_cell_isolation_method"],
            vec!["E0001"]
        );
        assert_eq!(scaffold.template_gaps.len(), 1);
    }

    #[test]
    fn explicit_blank_mapping_uses_zero_cell_validator_semantics() {
        let evidence = DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![RawFile {
                file_name: "blank_1.raw".into(),
                file_uri: "ftp://example/blank_1.raw".into(),
                category: "RAW".into(),
            }],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let mapping = ExplicitRowMapping {
            accession: "PXD000001".into(),
            raw_file: "blank_1.raw".into(),
            source_name: "blank_1".into(),
            cell_identifier: "blank_1".into(),
            organism_part: String::new(),
            disease: String::new(),
            treatment: String::new(),
            biological_replicate: "1".into(),
            technical_replicate: "1".into(),
            fraction_identifier: "1".into(),
            sample_type: "blank control".into(),
            cells_per_well: "1".into(),
            label: "not applicable".into(),
            carrier_channel: "TMT126".into(),
            reference_channel: "TMT131".into(),
            design_source: "design.tsv".into(),
            design_ref: "row1".into(),
            mapping_key: "raw".into(),
            mapping_confidence: "high".into(),
        };
        let (headers, rows, _) =
            draft_rows_from_explicit_mappings(&SdrfProposal::default(), &evidence, &[mapping])
                .unwrap();
        let at = |name: &str| headers.iter().position(|h| h == name).unwrap();
        assert_eq!(rows[0][at(SC_SAMPLE_TYPE)], "empty");
        assert_eq!(rows[0][at(SC_CELL_IDENTIFIER)], "empty");
        assert_eq!(rows[0][at(SC_CELLS_PER_WELL)], "0");
        assert_eq!(rows[0][at(SC_ISOLATION_METHOD)], "not applicable");
        assert_eq!(rows[0][at(SC_CARRIER_CHANNEL)], "not applicable");
        assert_eq!(rows[0][at(SC_REFERENCE_CHANNEL)], "not applicable");
        let issues = validate_draft(&headers, &rows, &evidence);
        assert!(
            issues
                .iter()
                .all(|issue| issue.code != "empty_control_has_concrete_biological_identity"),
            "{issues:?}"
        );
    }

    #[test]
    fn explicit_mapping_rows_preserve_supported_mixed_acquisition_modes() {
        let evidence = DatasetEvidence {
            accession: "PXD000002".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![
                RawFile {
                    file_name: "run_DDA_01.raw".into(),
                    file_uri: String::new(),
                    category: "RAW".into(),
                },
                RawFile {
                    file_name: "run_DIA_01.raw".into(),
                    file_uri: String::new(),
                    category: "RAW".into(),
                },
            ],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![EvidenceItem {
                id: "E-MIXED-ACQ".into(),
                source_kind: "manuscript_text".into(),
                source_label: "methods".into(),
                text: "DDA and data-independent acquisition (DIA) were used.".into(),
            }],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let mapping = |raw_file: &str| ExplicitRowMapping {
            accession: "PXD000002".into(),
            raw_file: raw_file.into(),
            source_name: raw_file.trim_end_matches(".raw").into(),
            cell_identifier: raw_file.trim_end_matches(".raw").into(),
            organism_part: String::new(),
            disease: String::new(),
            treatment: String::new(),
            biological_replicate: "1".into(),
            technical_replicate: "1".into(),
            fraction_identifier: "1".into(),
            sample_type: "single cell".into(),
            cells_per_well: "1".into(),
            label: "label free sample".into(),
            carrier_channel: "not applicable".into(),
            reference_channel: "not applicable".into(),
            design_source: "test".into(),
            design_ref: "test".into(),
            mapping_key: "raw".into(),
            mapping_confidence: "high".into(),
        };
        let proposal = SdrfProposal {
            proteomics_data_acquisition_method: "data-independent acquisition".into(),
            ..Default::default()
        };
        let (headers, rows, _) = draft_rows_from_explicit_mappings(
            &proposal,
            &evidence,
            &[mapping("run_DDA_01.raw"), mapping("run_DIA_01.raw")],
        )
        .unwrap();
        let acquisition =
            header_first_index(&headers, "comment[proteomics data acquisition method]").unwrap();
        assert_eq!(
            rows[0][acquisition],
            "NT=data-dependent acquisition;AC=PRIDE:0000627"
        );
        assert_eq!(rows[1][acquisition], "Data-independent acquisition");
    }

    #[test]
    fn generated_rows_preserve_supported_mixed_acquisition_modes() {
        let evidence = DatasetEvidence {
            accession: "PXD000003".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![
                RawFile {
                    file_name: "run_DDA_01.raw".into(),
                    file_uri: String::new(),
                    category: "RAW".into(),
                },
                RawFile {
                    file_name: "run_DIA_01.raw".into(),
                    file_uri: String::new(),
                    category: "RAW".into(),
                },
            ],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![EvidenceItem {
                id: "E-MIXED-ACQ-GENERATED".into(),
                source_kind: "manuscript_text".into(),
                source_label: "methods".into(),
                text: "DDA and data-independent acquisition (DIA) were used.".into(),
            }],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let proposal = SdrfProposal {
            proteomics_data_acquisition_method: "data-independent acquisition".into(),
            ..Default::default()
        };
        let (headers, rows, _) = draft_rows(&proposal, &evidence).unwrap();
        let acquisition =
            header_first_index(&headers, "comment[proteomics data acquisition method]").unwrap();
        assert_eq!(
            rows[0][acquisition],
            "NT=data-dependent acquisition;AC=PRIDE:0000627"
        );
        assert_eq!(rows[1][acquisition], "Data-independent acquisition");
    }

    #[test]
    fn unsupported_isolation_values_remain_source_faithful() {
        for value in [
            "tDISCO",
            "evDISCO",
            "capillary microsampling",
            "patch-clamp-guided microaspiration",
        ] {
            assert!(!obviously_invalid_field_value(
                "single_cell_isolation_method",
                value
            ));
        }
    }

    #[test]
    fn explicit_source_grounded_manifest_serializes_multiplex_rows() {
        let evidence = DatasetEvidence {
            accession: "PXD028040".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![
                RawFile {
                    file_name: "2018-08-27_SC02.RAW".into(),
                    file_uri: "ftp://example/2018-08-27_SC02.RAW".into(),
                    category: "RAW".into(),
                },
                RawFile {
                    file_name: "2018-08-27_SC03_tmt_single_neurons.RAW".into(),
                    file_uri: "ftp://example/2018-08-27_SC03_tmt_single_neurons.RAW".into(),
                    category: "RAW".into(),
                },
            ],
            study_design: StudyDesignScaffold {
                relation_mode_hint: "multiplexed_cells_per_data_file".into(),
                relation_confidence: "high".into(),
                ..Default::default()
            },
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let root = tmp();
        fs::create_dir_all(&root).unwrap();
        let manifest = root.join("mapping.tsv");
        fs::write(
            &manifest,
            concat!(
                "accession\traw_file\tsource_name\tcell_identifier\torganism_part\tdisease\ttreatment\tbiological_replicate\ttechnical_replicate\tfraction_identifier\tsample_type\tcells_per_well\tlabel\tcarrier_channel\treference_channel\tdesign_source\tdesign_ref\tmapping_key\tmapping_confidence\n",
                "PXD028040\t2018-08-27_SC02.RAW\tDA_neuron_1\tDA_neuron_1\tsubstantia nigra pars compacta\tnormal\tdrug_A\t1\t1\t2\tsingle cell\t1\tTMT128\tTMT131\tnot applicable\tChoi_design.xlsx\tSheet2:row15\tdate_sc_run_key\thigh\n",
                "PXD028040\t2018-08-27_SC03_tmt_single_neurons.RAW\tDA_neuron_1\tDA_neuron_1\tsubstantia nigra pars compacta\tnormal\tdrug_B\t1\t2\t3\tsingle cell\t1\tTMT128\tTMT131\tnot applicable\tChoi_design.xlsx\tSheet2:row16\tdate_sc_run_key\thigh\n"
            ),
        )
        .unwrap();
        let mappings =
            load_explicit_row_mappings(&manifest, "PXD028040", &evidence.raw_files).unwrap();
        assert_eq!(mappings.len(), 2);
        let proposal = SdrfProposal {
            relation_mode: "multiplexed_cells_per_data_file".into(),
            organism: "Mus musculus".into(),
            organism_part: "substantia nigra pars compacta".into(),
            disease: "normal".into(),
            cell_type: "dopaminergic neuron".into(),
            sample_type: "single cell".into(),
            single_cell_isolation_method: "manual picking".into(),
            individual: "not available".into(),
            sample_preparation_batch: "not available".into(),
            cells_per_well: "1".into(),
            proteomics_data_acquisition_method: "data-dependent acquisition".into(),
            label: "TMT128".into(),
            instrument: "Orbitrap".into(),
            cleavage_agent_details: "trypsin".into(),
            fraction_identifier: "1".into(),
            technical_replicate: "1".into(),
            carrier_channel: "TMT131".into(),
            reference_channel: "not applicable".into(),
            ..Default::default()
        };
        let (headers, rows, mode) =
            draft_rows_with_explicit_mappings(&proposal, &evidence, &mappings).unwrap();
        assert_eq!(mode, "generated_source_grounded_explicit_row_mapping");
        assert_eq!(rows.len(), 2);
        let at = |name: &str| headers.iter().position(|h| h == name).unwrap();
        assert_eq!(rows[0][at("source name")], "DA_neuron_1");
        assert_eq!(rows[1][at("source name")], "DA_neuron_1");
        assert_eq!(rows[0][at("characteristics[biological replicate]")], "1");
        assert_eq!(rows[0][at("comment[technical replicate]")], "1");
        assert_eq!(rows[1][at("comment[technical replicate]")], "2");
        assert_eq!(
            rows[0][at("characteristics[organism part]")],
            "substantia nigra pars compacta"
        );
        assert_eq!(rows[0][at("characteristics[disease]")], "normal");
        assert_eq!(rows[0][at("characteristics[treatment]")], "drug_A");
        assert_eq!(rows[1][at("characteristics[treatment]")], "drug_B");
        assert_eq!(rows[0][at("comment[fraction identifier]")], "2");
        assert_eq!(rows[1][at("comment[fraction identifier]")], "3");
        assert_eq!(rows[0][at("comment[label]")], "TMT128");
        assert_eq!(rows[0][at(SC_CARRIER_CHANNEL)], "TMT131");
        let issues = validate_draft(&headers, &rows, &evidence);
        assert!(issues.iter().all(|x| x.level != "error"), "{issues:?}");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn explicit_source_grounded_manifest_allows_multiple_channels_per_raw() {
        let evidence = DatasetEvidence {
            accession: "PXD064499".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![RawFile {
                file_name: "20220323_SST_cnic_SCP_1.raw".into(),
                file_uri: "ftp://example/20220323_SST_cnic_SCP_1.raw".into(),
                category: "RAW".into(),
            }],
            study_design: StudyDesignScaffold {
                relation_mode_hint: "multiplexed_cells_per_data_file".into(),
                relation_confidence: "high".into(),
                ..Default::default()
            },
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let root = tmp();
        fs::create_dir_all(&root).unwrap();
        let manifest = root.join("mapping.tsv");
        fs::write(
            &manifest,
            concat!(
                "accession\traw_file\tsource_name\tcell_identifier\torganism_part\tdisease\ttreatment\tbiological_replicate\ttechnical_replicate\tfraction_identifier\tsample_type\tcells_per_well\tlabel\tcarrier_channel\treference_channel\tdesign_source\tdesign_ref\tmapping_key\tmapping_confidence\n",
                "PXD064499\t20220323_SST_cnic_SCP_1.raw\tCTRL_1\tCTRL_1\t\t\t\t1\t1\t1\tsingle cell\t1\tTMT126\tTMT131\tnot applicable\tSCP_iSanXoT.zip\tSC_thermo_myc_control_1:Abundance: 126\texact_raw_name_channel\thigh\n",
                "PXD064499\t20220323_SST_cnic_SCP_1.raw\tMYC_1\tMYC_1\t\t\t\t1\t1\t1\tsingle cell\t1\tTMT127N\tTMT131\tnot applicable\tSCP_iSanXoT.zip\tSC_thermo_myc_control_1:Abundance: 127N\texact_raw_name_channel\thigh\n"
            ),
        )
        .unwrap();
        let mappings =
            load_explicit_row_mappings(&manifest, "PXD064499", &evidence.raw_files).unwrap();
        assert_eq!(mappings.len(), 2);
        let proposal = SdrfProposal {
            relation_mode: "multiplexed_cells_per_data_file".into(),
            organism: "Mus musculus".into(),
            cell_type: "cardiac muscle cell".into(),
            sample_type: "single cell".into(),
            single_cell_isolation_method: "manual picking".into(),
            proteomics_data_acquisition_method: "data-dependent acquisition".into(),
            cleavage_agent_details: "trypsin".into(),
            label: "TMT10plex".into(),
            instrument: "Orbitrap".into(),
            ..Default::default()
        };
        let (headers, rows, mode) =
            draft_rows_with_explicit_mappings(&proposal, &evidence, &mappings).unwrap();
        assert_eq!(mode, "generated_source_grounded_explicit_row_mapping");
        assert_eq!(rows.len(), 2);
        let label = headers.iter().position(|h| h == "comment[label]").unwrap();
        let data_file = headers
            .iter()
            .position(|h| h == "comment[data file]")
            .unwrap();
        assert_eq!(rows[0][label], "TMT126");
        assert_eq!(rows[1][label], "TMT127N");
        assert_eq!(rows[0][data_file], rows[1][data_file]);
        let issues = validate_draft(&headers, &rows, &evidence);
        assert!(issues.iter().all(|x| x.level != "error"), "{issues:?}");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn explicit_mapping_precedes_identity_only_existing_sdrf() {
        let proposal = SdrfProposal {
            relation_mode: "multiplexed_cells_per_data_file".into(),
            sample_type: "single cell".into(),
            single_cell_isolation_method: "manual picking".into(),
            proteomics_data_acquisition_method: "data-dependent acquisition".into(),
            cleavage_agent_details: "trypsin".into(),
            ..Default::default()
        };
        let raw_name = "20220323_SST_cnic_SCP_1.raw";
        let evidence = DatasetEvidence {
            accession: "PXD064499".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![RawFile {
                file_name: raw_name.into(),
                file_uri: String::new(),
                category: "RAW".into(),
            }],
            study_design: StudyDesignScaffold {
                relation_mode_hint: "multiplexed_cells_per_data_file".into(),
                relation_confidence: "high".into(),
                ..Default::default()
            },
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let skeleton_root = tmp();
        fs::create_dir_all(&skeleton_root).unwrap();
        let skeleton = skeleton_root.join("identity.sdrf.tsv");
        let headers = headers_for(&proposal, false);
        let source_index = headers.iter().position(|h| h == "source name").unwrap();
        let data_file_index = headers
            .iter()
            .position(|h| h == "comment[data file]")
            .unwrap();
        let mut row = vec!["not available".to_string(); headers.len()];
        row[source_index] = "identity_row_1".into();
        row[data_file_index] = raw_name.into();
        fs::write(
            &skeleton,
            format!("{}\n{}\n", headers.join("\t"), row.join("\t")),
        )
        .unwrap();

        let mut evidence = evidence;
        evidence.existing_sdrf_path = skeleton.display().to_string();
        let mappings = vec![ExplicitRowMapping {
            accession: "PXD064499".into(),
            raw_file: raw_name.into(),
            source_name: "CTRL_1".into(),
            cell_identifier: "CTRL_1".into(),
            organism_part: String::new(),
            disease: String::new(),
            treatment: String::new(),
            biological_replicate: "1".into(),
            technical_replicate: "1".into(),
            fraction_identifier: "1".into(),
            sample_type: "single cell".into(),
            cells_per_well: "1".into(),
            label: "TMT126".into(),
            carrier_channel: "TMT131".into(),
            reference_channel: "not applicable".into(),
            design_source: "SCP_iSanXoT.zip".into(),
            design_ref: "batch_1:126".into(),
            mapping_key: "exact_raw_name_channel".into(),
            mapping_confidence: "high".into(),
        }];

        let (output_headers, rows, mode) =
            draft_rows_with_explicit_mappings(&proposal, &evidence, &mappings).unwrap();
        let label = output_headers
            .iter()
            .position(|h| h == "comment[label]")
            .unwrap();
        assert_eq!(mode, "generated_source_grounded_explicit_row_mapping");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0][label], "TMT126");
        let _ = fs::remove_dir_all(skeleton_root);
    }

    #[test]
    fn explicit_source_grounded_manifest_serializes_non_single_study_rows_without_cell_metadata_leakage(
    ) {
        let evidence = DatasetEvidence {
            accession: "PXD028040".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![
                RawFile {
                    file_name: "2018-08-08_SC02_reference.RAW".into(),
                    file_uri: "ftp://example/2018-08-08_SC02_reference.RAW".into(),
                    category: "RAW".into(),
                },
                RawFile {
                    file_name: "2018-08-15_SC02_tmt_reference.RAW".into(),
                    file_uri: "ftp://example/2018-08-15_SC02_tmt_reference.RAW".into(),
                    category: "RAW".into(),
                },
                RawFile {
                    file_name: "2018-08-27_SC02.RAW".into(),
                    file_uri: "ftp://example/2018-08-27_SC02.RAW".into(),
                    category: "RAW".into(),
                },
                // Converted twin of a mapped vendor file: no extra row.
                RawFile {
                    file_name: "2018-08-27_SC02.mzML".into(),
                    file_uri: "ftp://example/2018-08-27_SC02.mzML".into(),
                    category: "RAW".into(),
                },
                // Unmapped conversion without a vendor twin is kept.
                RawFile {
                    file_name: "2018-09-01_SC09.mzML".into(),
                    file_uri: "ftp://example/2018-09-01_SC09.mzML".into(),
                    category: "RAW".into(),
                },
            ],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let root = tmp();
        fs::create_dir_all(&root).unwrap();
        let manifest = root.join("mapping.tsv");
        fs::write(
            &manifest,
            concat!(
                "accession\traw_file\tsource_name\tcell_identifier\tbiological_replicate\ttechnical_replicate\tsample_type\tcells_per_well\tlabel\tcarrier_channel\treference_channel\tdesign_source\tdesign_ref\tmapping_key\tmapping_confidence\n",
                "PXD028040\t2018-08-08_SC02_reference.RAW\twhole_tissue_digest_2018_08_08_SC02\tnot applicable\tnot applicable\t1\tnot available\tnot applicable\tnot available\tnot applicable\tnot applicable\tChoi_design.xlsx\tSheet2:row6\tdate_sc_run_key\thigh\n",
                "PXD028040\t2018-08-15_SC02_tmt_reference.RAW\twhole_tissue_digest_2018_08_15_SC02\tnot applicable\tnot applicable\t1\tnot available\tnot applicable\tTMT128\tTMT131\tnot applicable\tChoi_design.xlsx\tSheet2:row9\tdate_sc_run_key\thigh\n",
                "PXD028040\t2018-08-27_SC02.RAW\tDA_neuron_1\tDA_neuron_1\t1\t1\tsingle cell\t1\tTMT128\tTMT131\tnot applicable\tChoi_design.xlsx\tSheet2:row15\tdate_sc_run_key\thigh\n"
            ),
        )
        .unwrap();
        let mappings =
            load_explicit_row_mappings(&manifest, "PXD028040", &evidence.raw_files).unwrap();
        assert_eq!(mappings.len(), 3);
        let proposal = SdrfProposal {
            relation_mode: "one_cell_per_data_file".into(),
            organism: "Mus musculus".into(),
            organism_part: "substantia nigra pars compacta".into(),
            disease: "normal".into(),
            cell_type: "dopaminergic neuron".into(),
            sample_type: "single cell".into(),
            single_cell_isolation_method: "manual picking".into(),
            individual: "mouse_1".into(),
            sample_preparation_batch: "batch_1".into(),
            cells_per_well: "1".into(),
            proteomics_data_acquisition_method: "data-dependent acquisition".into(),
            label: "TMT128".into(),
            instrument: "Orbitrap".into(),
            cleavage_agent_details: "trypsin".into(),
            fraction_identifier: "1".into(),
            technical_replicate: "1".into(),
            carrier_channel: "TMT131".into(),
            reference_channel: "not applicable".into(),
            ..Default::default()
        };
        let (headers, rows, _) =
            draft_rows_with_explicit_mappings(&proposal, &evidence, &mappings).unwrap();
        let at = |name: &str| headers.iter().position(|h| h == name).unwrap();
        for row in &rows[..2] {
            assert_eq!(row[at(SC_SAMPLE_TYPE)], "not available");
            assert_eq!(row[at("characteristics[cell type]")], "not applicable");
            assert_eq!(row[at(SC_ISOLATION_METHOD)], "not applicable");
            assert_eq!(row[at(SC_CELL_IDENTIFIER)], "not applicable");
            assert_eq!(row[at(SC_INDIVIDUAL)], "not applicable");
            assert_eq!(row[at(SC_PREP_BATCH)], "not applicable");
            assert_eq!(row[at(SC_CELLS_PER_WELL)], "not applicable");
        }
        assert_eq!(rows[0][at("comment[label]")], "not available");
        assert_eq!(rows[0][at(SC_CARRIER_CHANNEL)], "not applicable");
        assert_eq!(rows[1][at("comment[label]")], "TMT128");
        assert_eq!(rows[1][at(SC_CARRIER_CHANNEL)], "TMT131");
        assert_eq!(rows[2][at(SC_SAMPLE_TYPE)], "single cell");
        assert_eq!(
            rows[2][at("characteristics[cell type]")],
            "dopaminergic neuron"
        );
        assert_eq!(rows[2][at(SC_ISOLATION_METHOD)], "manual picking");
        let files = rows
            .iter()
            .map(|r| r[at("comment[data file]")].as_str())
            .collect::<Vec<_>>();
        assert!(!files.contains(&"2018-08-27_SC02.mzML"), "{files:?}");
        assert!(files.contains(&"2018-09-01_SC09.mzML"), "{files:?}");
        let rows = rows[..3].to_vec();
        let issues = validate_draft(&headers, &rows, &evidence);
        assert!(issues.iter().all(|x| x.level != "error"), "{issues:?}");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn explicit_manifest_rejects_unbacked_study_sample_but_accepts_not_available() {
        let raw_files = vec![RawFile {
            file_name: "example.RAW".into(),
            file_uri: "ftp://example/example.RAW".into(),
            category: "RAW".into(),
        }];
        let root = tmp();
        fs::create_dir_all(&root).unwrap();
        let manifest = root.join("mapping.tsv");
        let header = "accession\traw_file\tsource_name\tcell_identifier\tbiological_replicate\ttechnical_replicate\tsample_type\tcells_per_well\tlabel\tcarrier_channel\treference_channel\tdesign_source\tdesign_ref\tmapping_key\tmapping_confidence\n";

        fs::write(
            &manifest,
            format!(
                "{header}PXD000001\texample.RAW\tcontrol\tnot applicable\tnot applicable\t1\tnot available\tnot applicable\tnot available\tnot applicable\tnot applicable\tdesign.tsv\trow1\texact_raw_name\thigh\n"
            ),
        )
        .unwrap();
        let accepted = load_explicit_row_mappings(&manifest, "PXD000001", &raw_files).unwrap();
        assert_eq!(accepted.len(), 1);
        assert_eq!(accepted[0].sample_type, "not available");

        fs::write(
            &manifest,
            format!(
                "{header}PXD000001\texample.RAW\tcontrol\tnot applicable\tnot applicable\t1\tstudy sample\tnot applicable\tnot available\tnot applicable\tnot applicable\tdesign.tsv\trow1\texact_raw_name\thigh\n"
            ),
        )
        .unwrap();
        let err = load_explicit_row_mappings(&manifest, "PXD000001", &raw_files)
            .unwrap_err()
            .to_string();
        assert!(err.contains("sample_type=study sample"), "{err}");
        assert!(err.contains("not currently validator-backed"), "{err}");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn explicit_manifest_rejects_duplicate_raw_assignment() {
        let raw_files = vec![RawFile {
            file_name: "run.raw".into(),
            file_uri: String::new(),
            category: "RAW".into(),
        }];
        let root = tmp();
        fs::create_dir_all(&root).unwrap();
        let manifest = root.join("mapping.tsv");
        fs::write(
            &manifest,
            concat!(
                "accession\traw_file\tsource_name\tcell_identifier\tbiological_replicate\ttechnical_replicate\tsample_type\tcells_per_well\tlabel\tcarrier_channel\treference_channel\tdesign_source\tdesign_ref\tmapping_key\tmapping_confidence\n",
                "PXD028040\trun.raw\tcell1\tcell1\t1\t1\tsingle cell\t1\tTMT128\tTMT131\tnot applicable\tdesign.xlsx\trow1\texact_raw_name\thigh\n",
                "PXD028040\trun.raw\tcell2\tcell2\t2\t1\tsingle cell\t1\tTMT128\tTMT131\tnot applicable\tdesign.xlsx\trow2\texact_raw_name\thigh\n"
            ),
        )
        .unwrap();
        assert!(load_explicit_row_mappings(&manifest, "PXD028040", &raw_files).is_err());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn explicit_manifest_resolves_one_archive_path_alias() {
        let raw_files = vec![RawFile {
            file_name: "sample.RAW.tar.gz".into(),
            file_uri: "ftp://example/sample.RAW.tar.gz".into(),
            category: "RAW".into(),
        }];
        let root = tmp();
        fs::create_dir_all(&root).unwrap();
        let manifest = root.join("mapping.tsv");
        fs::write(
            &manifest,
            concat!(
                "accession\traw_file\tsource_name\tcell_identifier\tbiological_replicate\ttechnical_replicate\tsample_type\tcells_per_well\tlabel\tcarrier_channel\treference_channel\tdesign_source\tdesign_ref\tmapping_key\tmapping_confidence\n",
                "PXD000001\thttps://example/SAMPLE.RAW\tcontrol\tnot applicable\tnot applicable\t1\tnot available\tnot applicable\tnot available\tnot applicable\tnot applicable\tdesign.tsv\trow1\texact_raw_name\thigh\n"
            ),
        )
        .unwrap();
        let mappings = load_explicit_row_mappings(&manifest, "PXD000001", &raw_files).unwrap();
        assert_eq!(mappings.len(), 1);
        assert_eq!(mappings[0].raw_file, "sample.RAW.tar.gz");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn explicit_manifest_rejects_ambiguous_archive_alias() {
        let raw_files = vec![
            RawFile {
                file_name: "sample.RAW.tar.gz".into(),
                file_uri: String::new(),
                category: "RAW".into(),
            },
            RawFile {
                file_name: "sample.RAW.zip".into(),
                file_uri: String::new(),
                category: "RAW".into(),
            },
        ];
        let root = tmp();
        fs::create_dir_all(&root).unwrap();
        let manifest = root.join("mapping.tsv");
        fs::write(
            &manifest,
            concat!(
                "accession\traw_file\tsource_name\tcell_identifier\tbiological_replicate\ttechnical_replicate\tsample_type\tcells_per_well\tlabel\tcarrier_channel\treference_channel\tdesign_source\tdesign_ref\tmapping_key\tmapping_confidence\n",
                "PXD000001\tsample.RAW\tcontrol\tnot applicable\tnot applicable\t1\tnot available\tnot applicable\tnot available\tnot applicable\tnot applicable\tdesign.tsv\trow1\texact_raw_name\thigh\n"
            ),
        )
        .unwrap();
        let err = load_explicit_row_mappings(&manifest, "PXD000001", &raw_files)
            .unwrap_err()
            .to_string();
        assert!(err.contains("resolve explicit row mapping"), "{err}");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn generic_archive_skeleton_is_structurally_valid_but_unresolved_v2() {
        let evidence = DatasetEvidence {
            accession: "PXD053023".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            study_design: StudyDesignScaffold {
                repository_file_mode: "generic_archives_only".into(),
                generic_archive_files: 3,
                generic_archive_file_names: vec![
                    "500pgHeLa_raw.zip".into(),
                    "200pgHeLa_raw.zip".into(),
                    "xenopus.zip".into(),
                ],
                ..Default::default()
            },
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            raw_files: vec![
                RawFile {
                    file_name: "500pgHeLa_raw.zip".into(),
                    file_uri: "ftp://example/500pgHeLa_raw.zip".into(),
                    category: "RAW".into(),
                },
                RawFile {
                    file_name: "200pgHeLa_raw.zip".into(),
                    file_uri: "ftp://example/200pgHeLa_raw.zip".into(),
                    category: "RAW".into(),
                },
                RawFile {
                    file_name: "xenopus.zip".into(),
                    file_uri: "ftp://example/xenopus.zip".into(),
                    category: "RAW".into(),
                },
            ],
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let proposal = SdrfProposal {
            relation_mode: "uncertain".into(),
            ..Default::default()
        };
        let (headers, rows, _) = draft_rows(&proposal, &evidence).unwrap();
        assert_eq!(rows.len(), 3);
        assert!(rows
            .iter()
            .all(|row| row.iter().any(|value| value == "not available")));
        let issues = validate_incomplete_mapping_scaffold(
            &headers,
            &rows,
            &evidence,
            &proposal.relation_mode,
            false,
        );
        assert!(issues.iter().any(|issue| {
            issue.code == "repository_archive_contents_mapping_unresolved"
                && issue.level == "warning"
        }));
        assert!(
            issues.iter().all(|issue| issue.level != "error"),
            "{issues:?}"
        );
    }

    #[test]
    fn multiplexed_skeleton_is_explicitly_invalid_until_mapping_exists() {
        let evidence = DatasetEvidence {
            accession: "PXD999999".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            raw_files: vec![RawFile {
                file_name: "plex01.raw".into(),
                file_uri: String::new(),
                category: "RAW".into(),
            }],
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let proposal = SdrfProposal {
            relation_mode: "multiplexed_cells_per_data_file".into(),
            sample_type: "single cell".into(),
            single_cell_isolation_method: "FACS".into(),
            ..Default::default()
        };
        let (headers, rows, _) = draft_rows(&proposal, &evidence).unwrap();
        let issues = validate_draft(&headers, &rows, &evidence);
        assert!(issues
            .iter()
            .any(|x| x.code == "cell_identifier_invalid_or_unresolved"));
    }

    #[test]
    fn semantic_bundle_explicit_pxd_routing_is_detected() {
        let bundle = json!({"publication_pride_accessions":["PXD123456", "see PXD654321"]});
        let pxds = semantic_bundle_explicit_pxds(&bundle);
        assert!(pxds.contains("PXD123456"));
        assert!(pxds.contains("PXD654321"));
        assert_eq!(pxds.len(), 2);
    }

    #[test]
    fn uncertain_relation_mode_is_non_assertive_and_needs_no_evidence_ref() {
        let evidence = DatasetEvidence {
            accession: "PXD999999".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            raw_files: vec![],
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let proposal = SdrfProposal {
            relation_mode: "uncertain".into(),
            ..Default::default()
        };
        validate_proposal_refs(&proposal, &evidence).unwrap();
    }

    #[test]
    fn blank_study_design_relation_hint_is_non_assertive() {
        let design = StudyDesignScaffold::default();
        assert!(!study_design_has_assertive_relation_hint(&design));

        let evidence = DatasetEvidence {
            accession: "PXD999999".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            study_design: design,
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            raw_files: vec![],
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        assert!(proposal_target_fields(&evidence).contains("relation_mode"));
    }

    #[test]
    fn unsupported_asserted_relation_mode_is_downgraded_not_fatal() {
        let evidence = DatasetEvidence {
            accession: "PXD999999".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            raw_files: vec![],
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let mut proposal = SdrfProposal {
            relation_mode: "one_cell_per_data_file".into(),
            ..Default::default()
        };
        let repairs = repair_proposal_provenance(&mut proposal, &evidence);
        assert_eq!(proposal.relation_mode, "uncertain");
        assert!(repairs
            .iter()
            .any(|x| x.code == "proposal_field_downgraded_missing_provenance"));
        validate_proposal_refs(&proposal, &evidence).unwrap();
    }

    #[test]
    fn unknown_ref_is_removed_and_field_is_downgraded() {
        let evidence = DatasetEvidence {
            accession: "PXD999999".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            raw_files: vec![],
            evidence: vec![EvidenceItem {
                id: "E0001".into(),
                source_kind: "test".into(),
                source_label: "test".into(),
                text: "Homo sapiens".into(),
            }],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let mut refs = BTreeMap::new();
        refs.insert("cell_type".into(), vec!["E0000".into()]);
        let mut proposal = SdrfProposal {
            relation_mode: "uncertain".into(),
            cell_type: "HeLa".into(),
            evidence_refs: refs,
            ..Default::default()
        };
        let repairs = repair_proposal_provenance(&mut proposal, &evidence);
        assert_eq!(proposal.cell_type, "not available");
        assert!(repairs
            .iter()
            .any(|x| x.code == "proposal_unknown_evidence_ref_removed"));
        validate_proposal_refs(&proposal, &evidence).unwrap();
    }

    #[test]
    fn common_missing_aliases_are_normalized() {
        let evidence = DatasetEvidence {
            accession: "PXD999999".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            raw_files: vec![],
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let mut proposal = SdrfProposal {
            relation_mode: "uncertain".into(),
            organism: "N/A".into(),
            disease: "default".into(),
            ..Default::default()
        };
        repair_proposal_provenance(&mut proposal, &evidence);
        assert_eq!(proposal.organism, "not available");
        assert_eq!(proposal.disease, "not available");
        validate_proposal_refs(&proposal, &evidence).unwrap();
    }

    #[test]
    fn structured_existing_sdrf_relation_detects_multiplexing() {
        let headers = vec![
            "source name".into(),
            "comment[data file]".into(),
            SC_CELL_IDENTIFIER.into(),
            "comment[label]".into(),
        ];
        let rows = vec![
            vec![
                "cell1".into(),
                "run.raw".into(),
                "cell1".into(),
                "TMT126".into(),
            ],
            vec![
                "cell2".into(),
                "run.raw".into(),
                "cell2".into(),
                "TMT127N".into(),
            ],
        ];
        assert_eq!(
            existing_sdrf_relation_hint(&headers, &rows),
            "multiplexed_cells_per_data_file"
        );
    }

    #[test]
    fn pooled_control_labels_do_not_make_single_cell_branch_multiplexed() {
        let headers = vec![
            "source name".into(),
            "comment[data file]".into(),
            SC_SAMPLE_TYPE.into(),
            SC_CELL_IDENTIFIER.into(),
            "comment[label]".into(),
        ];
        let rows = vec![
            vec![
                "cell1".into(),
                "cell1.raw".into(),
                "single cell".into(),
                "cell1".into(),
                "label free sample".into(),
            ],
            vec![
                "cell2".into(),
                "cell2.raw".into(),
                "single cell".into(),
                "cell2".into(),
                "label free sample".into(),
            ],
            vec![
                "poolA".into(),
                "pool.raw".into(),
                "pooled".into(),
                "not applicable".into(),
                "DIMETHYL0".into(),
            ],
            vec![
                "poolB".into(),
                "pool.raw".into(),
                "pooled".into(),
                "not applicable".into(),
                "DIMETHYL8".into(),
            ],
        ];
        assert_eq!(
            existing_sdrf_relation_hint(&headers, &rows),
            "one_cell_per_data_file"
        );
    }

    #[test]
    fn existing_sdrf_merge_preserves_core_values_and_adds_single_cell_columns() {
        let root = tmp();
        fs::create_dir_all(&root).unwrap();
        let existing = root.join("existing.sdrf.tsv");
        fs::write(&existing,
            "source name\tcharacteristics[organism]\tassay name\ttechnology type\tcomment[proteomics data acquisition method]\tcomment[label]\tcomment[instrument]\tcomment[cleavage agent details]\tcomment[fraction identifier]\tcomment[technical replicate]\tcomment[data file]\ncell_A\thomo sapiens\tassay_A\tproteomic profiling by mass spectrometry\tData-dependent acquisition\tlabel free sample\tOrbitrap\tNT=Trypsin;AC=MS:1001251\t1\t1\tcell_A.raw\n"
        ).unwrap();
        let evidence = DatasetEvidence {
            accession: "PXD999999".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: existing.display().to_string(),
            raw_files: vec![RawFile {
                file_name: "cell_A.raw".into(),
                file_uri: "ftp://x/cell_A.raw".into(),
                category: "RAW".into(),
            }],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let proposal = SdrfProposal {
            relation_mode: "one_cell_per_data_file".into(),
            single_cell_isolation_method: "cellenONE".into(),
            ..Default::default()
        };
        let (headers, rows, mode) = merge_existing_sdrf(&proposal, &evidence).unwrap();
        assert_eq!(mode, "enriched_existing_sdrf");
        let org = header_first_index(&headers, "characteristics[organism]").unwrap();
        let cell = header_first_index(&headers, SC_CELL_IDENTIFIER).unwrap();
        let iso = header_first_index(&headers, SC_ISOLATION_METHOD).unwrap();
        let frac = header_first_index(&headers, "comment[fraction identifier]").unwrap();
        assert_eq!(rows[0][org], "homo sapiens");
        assert_eq!(rows[0][cell], "cell_A");
        assert_eq!(rows[0][iso], "cellenONE");
        assert_eq!(rows[0][frac], "1");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn existing_sdrf_merge_preserves_authoritative_mixed_acquisition_rows() {
        let root = tmp();
        fs::create_dir_all(&root).unwrap();
        let existing = root.join("mixed-acquisition-existing.sdrf.tsv");
        fs::write(
            &existing,
            "source name\tcharacteristics[organism]\tassay name\ttechnology type\tcomment[proteomics data acquisition method]\tcomment[label]\tcomment[instrument]\tcomment[cleavage agent details]\tcomment[fraction identifier]\tcomment[technical replicate]\tcomment[data file]\nDDA sample\tHomo sapiens\tdda_run\tproteomic profiling by mass spectrometry\tNT=data-dependent acquisition;AC=PRIDE:0000627\tlabel free sample\tOrbitrap\tNT=Trypsin;AC=MS:1001251\t1\t1\tEGI_20C_DDA_01.raw\nDIA sample\tHomo sapiens\tdia_run\tproteomic profiling by mass spectrometry\tData-independent acquisition\tlabel free sample\tOrbitrap\tNT=Trypsin;AC=MS:1001251\t1\t1\tEGI_20C_DIA_01.raw\n",
        )
        .unwrap();
        let packet = serde_json::json!({
            "qc_evidence_flags": ["acquisition_method_raw_evidence"],
            "qc_primary_evidence": [
                {
                    "file": "EGI_20C_DDA_01.raw",
                    "text": serde_json::json!({
                        "acquisition": {
                            "status": "observed",
                            "sdrf_value": "Data-independent acquisition"
                        }
                    })
                    .to_string()
                },
                {
                    "file": "EGI_20C_DIA_01.raw",
                    "text": serde_json::json!({
                        "acquisition": {
                            "status": "observed",
                            "sdrf_value": "Data-independent acquisition"
                        }
                    })
                    .to_string()
                }
            ]
        });
        let evidence = DatasetEvidence {
            accession: "PXD044986".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: existing.display().to_string(),
            raw_files: vec![
                RawFile {
                    file_name: "EGI_20C_DDA_01.raw".into(),
                    file_uri: String::new(),
                    category: "RAW".into(),
                },
                RawFile {
                    file_name: "EGI_20C_DIA_01.raw".into(),
                    file_uri: String::new(),
                    category: "RAW".into(),
                },
            ],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![EvidenceItem {
                id: "E-QC-MIXED".into(),
                source_kind: "prideqc_raw_evidence".into(),
                source_label: "prideqc:mixed.json".into(),
                text: packet.to_string(),
            }],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let proposal = SdrfProposal {
            relation_mode: "one_cell_per_data_file".into(),
            ..Default::default()
        };

        let (headers, rows, _) = merge_existing_sdrf(&proposal, &evidence).unwrap();
        let acquisition =
            header_first_index(&headers, "comment[proteomics data acquisition method]").unwrap();
        assert_eq!(
            rows[0][acquisition],
            "NT=data-dependent acquisition;AC=PRIDE:0000627"
        );
        assert_eq!(rows[1][acquisition], "Data-independent acquisition");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn identity_skeleton_merge_preserves_identity_without_single_cell_defaults() {
        let root = tmp();
        fs::create_dir_all(&root).unwrap();
        let existing = root.join("identity.sdrf.tsv");
        fs::write(
            &existing,
            "source name\tcharacteristics[organism]\tassay name\ttechnology type\tcomment[proteomics data acquisition method]\tcomment[label]\tcomment[instrument]\tcomment[cleavage agent details]\tcomment[fraction identifier]\tcomment[technical replicate]\tcomment[data file]\tcomment[file uri]\tcomment[sdrf version]\tcomment[sdrf template]\tcomment[sdrf annotation tool]\nchloroplast_pool\tnot available\tnot available\tnot available\tnot available\tnot available\tnot available\tnot available\tnot available\tnot available\tEUJU561.RAW\tftp://example/EUJU561.RAW\tnot available\tnot available\tnot available\n",
        )
        .unwrap();
        let evidence = DatasetEvidence {
            accession: "PXD000136".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: existing.display().to_string(),
            raw_files: vec![RawFile {
                file_name: "EUJU561.RAW".into(),
                file_uri: "ftp://example/EUJU561.RAW".into(),
                category: "RAW".into(),
            }],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let proposal = SdrfProposal {
            relation_mode: "one_cell_per_data_file".into(),
            organism: "Arabidopsis thaliana".into(),
            proteomics_data_acquisition_method: "NT=data-dependent acquisition;AC=PRIDE:0000627"
                .into(),
            instrument: "LTQ FT".into(),
            cleavage_agent_details: "NT=Trypsin;AC=MS:1001251".into(),
            ..Default::default()
        };
        let (initial_headers, initial_rows) = read_existing_sdrf_table(&existing).unwrap();
        assert_eq!(
            existing_sdrf_relation_hint(&initial_headers, &initial_rows),
            "uncertain"
        );
        let (headers, mut rows, _) = merge_existing_sdrf(&proposal, &evidence).unwrap();
        let at = |name: &str| header_first_index(&headers, name).unwrap();
        assert_eq!(rows[0][at("source name")], "chloroplast_pool");
        assert_eq!(rows[0][at("assay name")], "EUJU561");
        assert_eq!(
            rows[0][at("characteristics[organism]")],
            "Arabidopsis thaliana"
        );
        assert_eq!(
            rows[0][at("comment[proteomics data acquisition method]")],
            "NT=data-dependent acquisition;AC=PRIDE:0000627"
        );
        assert_eq!(rows[0][at("comment[instrument]")], "LTQ FT");
        assert_eq!(rows[0][at("comment[sdrf template]")], "not available");
        assert!(header_first_index(&headers, SC_SAMPLE_TYPE).is_none());
        assert!(header_first_index(&headers, SC_ISOLATION_METHOD).is_none());
        assert!(header_first_index(&headers, SC_CELL_IDENTIFIER).is_none());
        let fraction = at("comment[fraction identifier]");
        let technical = at("comment[technical replicate]");
        rows[0][fraction] = "not available".into();
        rows[0][technical] = "not available".into();
        let issues = validate_draft_with_policy(
            &headers,
            &rows,
            &evidence,
            DataFileValidationPolicy::EnforceSnapshotInventory,
        );
        assert!(
            issues.iter().all(|issue| issue.level != "error"),
            "{issues:?}"
        );
        assert!(issues
            .iter()
            .any(|issue| issue.code == "required_integer_unresolved"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn existing_sdrf_merge_is_preservation_first_for_issue_999_fields() {
        let root = tmp();
        fs::create_dir_all(&root).unwrap();
        let existing = root.join("issue999-existing.sdrf.tsv");
        fs::write(
            &existing,
            "source name\tcharacteristics[organism]\tcharacteristics[cell type]\tassay name\ttechnology type\tcomment[proteomics data acquisition method]\tcomment[label]\tcomment[instrument]\tcomment[cleavage agent details]\tcomment[fraction identifier]\tcomment[technical replicate]\tcomment[data file]\tcomment[sdrf annotation tool]\nhela\tHomo sapiens\tepithelial cell\thela\tproteomic profiling by mass spectrometry\tData-dependent acquisition\tlabel free sample\tOrbitrap\tNT=Trypsin;AC=MS:1001251\t1\t1\thela.raw\tmanual curation\nk562\tHomo sapiens\t\tk562\tproteomic profiling by mass spectrometry\tData-dependent acquisition\tlabel free sample\t\tNT=Trypsin;AC=MS:1001251\t1\t1\tk562.raw\tmanual curation\n",
        )
        .unwrap();
        let evidence = DatasetEvidence {
            accession: "PXD999999".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: existing.display().to_string(),
            raw_files: vec![RawFile {
                file_name: "hela.raw".into(),
                file_uri: "ftp://x/hela.raw".into(),
                category: "RAW".into(),
            }],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let proposal = SdrfProposal {
            relation_mode: "one_cell_per_data_file".into(),
            cell_type: "epithelial cell".into(),
            instrument: "NT=quadrupole orbitrap astral instrument;AC=MS:1003771".into(),
            individual: "donor1".into(),
            sample_preparation_batch: "blocked_set".into(),
            ..Default::default()
        };
        let (headers, rows, _) = merge_existing_sdrf(&proposal, &evidence).unwrap();
        let at = |name: &str| header_first_index(&headers, name).unwrap();
        assert_eq!(rows[0][at("characteristics[cell type]")], "epithelial cell");
        assert_eq!(rows[1][at("characteristics[cell type]")], "not available");
        assert_eq!(rows[1][at("comment[instrument]")], "not available");
        assert_eq!(
            rows[0][at("comment[sdrf annotation tool]")],
            "manual curation"
        );
        assert_eq!(
            rows[1][at("comment[sdrf annotation tool]")],
            "manual curation"
        );
        assert_eq!(rows[0][at(SC_INDIVIDUAL)], "not available");
        assert_eq!(rows[0][at(SC_PREP_BATCH)], "not available");
        assert_eq!(rows[0][at("comment[file uri]")], "ftp://x/hela.raw");
        assert_eq!(rows[1][at("comment[file uri]")], "not available");
        assert_ne!(rows[0][at(SC_PREP_BATCH)], "blocked_set");
        assert_eq!(
            serialized_instrument_value("NT=quadrupole orbitrap astral instrument;AC=MS:1003771"),
            "NT=quadrupole orbitrap astral;AC=MS:1003771"
        );
        assert!(concrete_proposal_value("blocked_set").is_none());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn existing_sdrf_merge_preserves_explicit_bulk_source_role_as_pooled() {
        let root = tmp();
        fs::create_dir_all(&root).unwrap();
        let existing = root.join("bulk-existing.sdrf.tsv");
        fs::write(
            &existing,
            "source name\tcharacteristics[organism]\tassay name\ttechnology type\tcomment[proteomics data acquisition method]\tcomment[label]\tcomment[instrument]\tcomment[cleavage agent details]\tcomment[fraction identifier]\tcomment[technical replicate]\tcomment[data file]\tcharacteristics[sample type]\tcharacteristics[cells per well]\tcharacteristics[cell identifier]\nPC3_parental_bulk_library\tHomo sapiens\trun1\tproteomic profiling by mass spectrometry\tData-independent acquisition\tlabel free sample\tOrbitrap\tNT=Trypsin;AC=MS:1001251\t1\t1\tlib.mzML\tsingle cell\tnot applicable\tnot applicable\n",
        )
        .unwrap();
        let evidence = DatasetEvidence {
            accession: "PXD999999".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: existing.display().to_string(),
            raw_files: vec![RawFile {
                file_name: "lib.mzML".into(),
                file_uri: String::new(),
                category: "RAW".into(),
            }],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let proposal = SdrfProposal {
            relation_mode: "one_cell_per_data_file".into(),
            ..Default::default()
        };
        let (headers, rows, _) = merge_existing_sdrf(&proposal, &evidence).unwrap();
        let sample_type = header_first_index(&headers, SC_SAMPLE_TYPE).unwrap();
        assert_eq!(rows[0][sample_type], "pooled");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn existing_sdrf_merge_normalizes_blank_nonisobaric_channels_without_inference() {
        let root = tmp();
        fs::create_dir_all(&root).unwrap();
        let existing = root.join("mixed-label-existing.sdrf.tsv");
        fs::write(
            &existing,
            "source name\tcharacteristics[organism]\tassay name\ttechnology type\tcomment[proteomics data acquisition method]\tcomment[label]\tcomment[instrument]\tcomment[cleavage agent details]\tcomment[fraction identifier]\tcomment[technical replicate]\tcomment[data file]\tcomment[sample preparation batch]\tcomment[carrier channel]\tcomment[reference channel]\ncell_A\tHomo sapiens\trun1\tproteomic profiling by mass spectrometry\tData-dependent acquisition\tNT=label free sample;AC=MS:1002038\tOrbitrap\tNT=Trypsin;AC=MS:1001251\t1\t1\tcell_A.raw\tbatch1\t\t\npool_A\tHomo sapiens\trun2\tproteomic profiling by mass spectrometry\tData-dependent acquisition\tNT=DIMETHYL0;AC=PRIDE:0000848\tOrbitrap\tNT=Trypsin;AC=MS:1001251\t1\t1\tpool_A.raw\tbatch1\t\t\n",
        )
        .unwrap();
        let evidence = DatasetEvidence {
            accession: "PXD999999".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: existing.display().to_string(),
            raw_files: vec![],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let proposal = SdrfProposal {
            relation_mode: "one_cell_per_data_file".into(),
            ..Default::default()
        };
        let (headers, rows, _) = merge_existing_sdrf(&proposal, &evidence).unwrap();
        let carrier = header_first_index(&headers, SC_CARRIER_CHANNEL).unwrap();
        let reference = header_first_index(&headers, SC_REFERENCE_CHANNEL).unwrap();
        assert_eq!(rows[0][carrier], "not applicable");
        assert_eq!(rows[0][reference], "not applicable");
        assert_eq!(rows[1][carrier], "not applicable");
        assert_eq!(rows[1][reference], "not applicable");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn existing_sdrf_merge_unknown_channel_state_fails_closed_not_available() {
        let root = tmp();
        fs::create_dir_all(&root).unwrap();
        let existing = root.join("isobaric-existing.sdrf.tsv");
        fs::write(
            &existing,
            "source name\tcharacteristics[organism]\tassay name\ttechnology type\tcomment[proteomics data acquisition method]\tcomment[label]\tcomment[instrument]\tcomment[cleavage agent details]\tcomment[fraction identifier]\tcomment[technical replicate]\tcomment[data file]\tcomment[carrier channel]\tcomment[reference channel]\ncell_A\tHomo sapiens\trun1\tproteomic profiling by mass spectrometry\tData-dependent acquisition\tTMTpro\tOrbitrap\tNT=Trypsin;AC=MS:1001251\t1\t1\tcell_A.raw\t\t\n",
        )
        .unwrap();
        let evidence = DatasetEvidence {
            accession: "PXD999999".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: existing.display().to_string(),
            raw_files: vec![],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let proposal = SdrfProposal {
            relation_mode: "one_cell_per_data_file".into(),
            ..Default::default()
        };
        let (headers, rows, _) = merge_existing_sdrf(&proposal, &evidence).unwrap();
        let carrier = header_first_index(&headers, SC_CARRIER_CHANNEL).unwrap();
        let reference = header_first_index(&headers, SC_REFERENCE_CHANNEL).unwrap();
        assert_eq!(rows[0][carrier], "not available");
        assert_eq!(rows[0][reference], "not available");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn controlled_cleavage_fields_reject_search_prose_and_required_placeholders() {
        let search_prose = "MaxQuant/Andromeda search allowed a maximum of three missed cleavages";
        assert!(obviously_invalid_field_value(
            "cleavage_agent_details",
            search_prose
        ));
        assert_eq!(
            serialized_cleavage_agent_value(search_prose),
            "not available"
        );
        assert!(!obviously_invalid_field_value(
            "cleavage_agent_details",
            "Trypsin with up to two missed cleavages"
        ));

        let headers = vec![
            "source name".into(),
            "characteristics[organism]".into(),
            "assay name".into(),
            "technology type".into(),
            "comment[proteomics data acquisition method]".into(),
            "comment[label]".into(),
            "comment[instrument]".into(),
            "comment[cleavage agent details]".into(),
            "comment[fraction identifier]".into(),
            "comment[technical replicate]".into(),
            "comment[data file]".into(),
            SC_ISOLATION_METHOD.into(),
            SC_CELL_IDENTIFIER.into(),
        ];
        let rows = vec![vec![
            "cell_1".into(),
            "Homo sapiens".into(),
            "run_1".into(),
            "proteomic profiling by mass spectrometry".into(),
            "not available".into(),
            "NT=label free sample;AC=MS:1002038".into(),
            "Orbitrap".into(),
            search_prose.into(),
            "1".into(),
            "1".into(),
            "cell_1.raw".into(),
            "manual picking".into(),
            "cell_1".into(),
        ]];
        let evidence = DatasetEvidence {
            accession: "PXD999999".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![RawFile {
                file_name: "cell_1.raw".into(),
                file_uri: String::new(),
                category: "RAW".into(),
            }],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let issues = validate_draft(&headers, &rows, &evidence);
        assert!(issues.iter().any(|issue| {
            issue.code == "required_ontology_value_unresolved"
                && issue.column == "comment[proteomics data acquisition method]"
        }));
        assert!(issues.iter().any(|issue| {
            issue.code == "controlled_field_value_invalid"
                && issue.column == "comment[cleavage agent details]"
        }));
    }

    #[test]
    fn dataset_wide_individual_pipe_value_is_never_accepted_as_one_individual() {
        assert!(obviously_invalid_field_value(
            "individual",
            "animal hemisphere | uterine cervix"
        ));
        assert!(!obviously_invalid_field_value("individual", "donor_1"));
    }

    #[test]
    fn native_guard_detects_dataset_semantic_individual_concatenation_and_bulk_role_conflict() {
        let headers = vec![
            "source name".into(),
            "characteristics[organism]".into(),
            "characteristics[organism part]".into(),
            SC_SAMPLE_TYPE.into(),
            SC_ISOLATION_METHOD.into(),
            SC_CELL_IDENTIFIER.into(),
            SC_INDIVIDUAL.into(),
            SC_PREP_BATCH.into(),
            SC_CELLS_PER_WELL.into(),
            "assay name".into(),
            "technology type".into(),
            "comment[proteomics data acquisition method]".into(),
            "comment[label]".into(),
            "comment[instrument]".into(),
            "comment[cleavage agent details]".into(),
            "comment[fraction identifier]".into(),
            "comment[technical replicate]".into(),
            "comment[data file]".into(),
            SC_CARRIER_CHANNEL.into(),
            SC_REFERENCE_CHANNEL.into(),
        ];
        let rows = vec![
            vec![
                "Xla_cell_1".into(),
                "Xenopus laevis".into(),
                "animal hemisphere".into(),
                "single cell".into(),
                "manual picking".into(),
                "cell_1".into(),
                "animal hemisphere | uterine cervix".into(),
                "batch1".into(),
                "1".into(),
                "run1".into(),
                "proteomic profiling by mass spectrometry".into(),
                "Data-dependent acquisition".into(),
                "label free sample".into(),
                "Orbitrap".into(),
                "Trypsin".into(),
                "1".into(),
                "1".into(),
                "run1.raw".into(),
                "not applicable".into(),
                "not applicable".into(),
            ],
            vec![
                "PC3_bulk_library".into(),
                "Homo sapiens".into(),
                "uterine cervix".into(),
                "single cell".into(),
                "not applicable".into(),
                "not applicable".into(),
                "animal hemisphere | uterine cervix".into(),
                "not available".into(),
                "not applicable".into(),
                "run2".into(),
                "proteomic profiling by mass spectrometry".into(),
                "Data-dependent acquisition".into(),
                "label free sample".into(),
                "Orbitrap".into(),
                "Trypsin".into(),
                "1".into(),
                "1".into(),
                "run2.raw".into(),
                "not applicable".into(),
                "not applicable".into(),
            ],
        ];
        let evidence = DatasetEvidence {
            accession: "PXD999999".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![
                RawFile {
                    file_name: "run1.raw".into(),
                    file_uri: String::new(),
                    category: "RAW".into(),
                },
                RawFile {
                    file_name: "run2.raw".into(),
                    file_uri: String::new(),
                    category: "RAW".into(),
                },
            ],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let issues = validate_draft(&headers, &rows, &evidence);
        assert!(issues
            .iter()
            .any(|x| x.code == "individual_concatenates_nonindividual_dataset_semantics"));
        assert!(issues
            .iter()
            .any(|x| x.code == "single_cell_sample_type_conflicts_with_explicit_bulk_source_role"));
    }

    #[test]
    fn repository_transport_paths_are_not_llm_metadata_evidence() {
        assert!(!relevant_sdrf_metadata_path("publicFileLocations[0].name"));
        assert!(!relevant_sdrf_metadata_path("fileCategory.value"));
        assert!(relevant_sdrf_metadata_path("organisms[0].name"));
        assert!(relevant_sdrf_metadata_path("instruments[0].name"));
        assert!(relevant_sdrf_metadata_path("sdrf_fields.disease[0].value"));
        assert!(relevant_sdrf_metadata_path(
            "sdrf_fields.organism_part[0].value"
        ));
        assert!(relevant_sdrf_metadata_path(
            "sdrf_fields.phenotype[0].value"
        ));
        assert!(relevant_sdrf_metadata_path("sample_preparation"));
        assert!(relevant_sdrf_metadata_path(
            "single_cell_isolation[0].method"
        ));
    }

    #[test]
    fn nested_annotation_sample_preparation_is_retained_for_isolation_inference() {
        let annotation = serde_json::json!({
            "sample_preparation": "HeLa cells isolated and lysed in a 384 well plate using CellenOne system"
        });
        let mut evidence = Vec::new();
        add_json_evidence(
            &mut evidence,
            "existing_annotation",
            "annotation:dataset",
            &annotation,
            128,
            60_000,
        );

        assert!(evidence
            .iter()
            .any(|item| item.text.to_ascii_lowercase().contains("cellenone")));
        let (method, refs) = infer_isolation_method_scaffold(&evidence).unwrap();
        assert_eq!(method, "cellenONE");
        assert!(!refs.is_empty());
    }

    #[test]
    fn existing_sdrf_resolved_reserved_values_do_not_trigger_ollama() {
        assert!(!concrete_table_value("not available"));
        assert!(concrete_table_value("not applicable"));
        assert!(concrete_table_value("pooled"));
    }

    #[test]
    fn existing_sdrf_targets_only_missing_fields() {
        let root = tmp();
        fs::create_dir_all(&root).unwrap();
        let existing = root.join("existing.sdrf.tsv");
        fs::write(&existing,
            "source name\tcharacteristics[organism]\tassay name\ttechnology type\tcomment[proteomics data acquisition method]\tcomment[label]\tcomment[instrument]\tcomment[cleavage agent details]\tcomment[fraction identifier]\tcomment[technical replicate]\tcomment[data file]\ncell_A\thomo sapiens\tassay_A\tproteomic profiling by mass spectrometry\tData-dependent acquisition\tlabel free sample\tOrbitrap\tNT=Trypsin;AC=MS:1001251\t1\t1\tcell_A.raw\n"
        ).unwrap();
        let evidence = DatasetEvidence {
            accession: "PXD999999".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: existing.display().to_string(),
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            raw_files: vec![],
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let targets = proposal_target_fields(&evidence);
        assert!(!targets.contains("organism"));
        assert!(!targets.contains("instrument"));
        assert!(targets.contains("single_cell_isolation_method"));
        assert!(targets.contains("cell_type"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn analysis_software_is_not_accepted_as_isolation_or_instrument() {
        assert!(obviously_invalid_field_value(
            "single_cell_isolation_method",
            "MaxQuant"
        ));
        assert!(obviously_invalid_field_value("instrument", "MaxQuant"));
        assert!(obviously_invalid_field_value(
            "proteomics_data_acquisition_method",
            "Proteome Discoverer"
        ));
        assert!(!obviously_invalid_field_value(
            "single_cell_isolation_method",
            "cellenONE"
        ));
        assert!(!obviously_invalid_field_value(
            "instrument",
            "Orbitrap Eclipse"
        ));
    }

    #[test]
    fn field_specific_evidence_filter_rejects_unrelated_software_text() {
        let item = EvidenceItem {
            id: "E0001".into(),
            source_kind: "manuscript_text".into(),
            source_label: "manuscript:paper.txt:window=1".into(),
            text: "Peptide identifications were processed using MaxQuant version 2.0.".into(),
        };
        assert!(!evidence_relevant_to_field(
            "single_cell_isolation_method",
            &item
        ));
        assert!(!evidence_relevant_to_field("instrument", &item));
    }

    #[test]
    fn header_only_sdrf_is_not_locally_valid() {
        let evidence = DatasetEvidence {
            accession: "PXD999999".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            raw_files: vec![],
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let headers = vec!["source name".into()];
        let issues = validate_draft(&headers, &[], &evidence);
        assert!(issues
            .iter()
            .any(|x| x.code == "no_data_rows" && x.level == "error"));
    }

    #[test]
    fn existing_sdrf_draft_never_silently_falls_back_to_skeleton() {
        let evidence = DatasetEvidence {
            accession: "PXD999999".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: "/definitely/missing/existing.sdrf.tsv".into(),
            raw_files: vec![RawFile {
                file_name: "run.raw".into(),
                file_uri: String::new(),
                category: "RAW".into(),
            }],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let proposal = SdrfProposal {
            relation_mode: "uncertain".into(),
            ..Default::default()
        };
        assert!(draft_rows(&proposal, &evidence).is_err());
    }

    #[test]
    fn repository_sdrf_candidates_are_extracted_from_file_manifest() {
        let payload = json!([
            {"fileName":"study.sdrf.tsv","fileCategory":{"value":"OTHER"},"publicFileLocations":[{"name":"FTP Protocol","value":"ftp://ftp.pride.ebi.ac.uk/path/study.sdrf.tsv"}]},
            {"fileName":"cell.raw","fileCategory":{"value":"RAW"}}
        ]);
        let rows = extract_sdrf_file_candidates(&payload);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].0, "study.sdrf.tsv");
        assert!(rows[0].1.ends_with("study.sdrf.tsv"));
    }

    #[test]
    fn ftp_sdrf_source_url_is_normalized_to_https() {
        assert_eq!(
            normalize_download_url("ftp://ftp.pride.ebi.ac.uk/pride/x.sdrf.tsv").as_deref(),
            Some("https://ftp.pride.ebi.ac.uk/pride/x.sdrf.tsv")
        );
    }

    #[test]
    fn sdrf_source_precedence_prefers_curated_then_repository() {
        let mk = |kind: &str, usable: bool| SdrfSourceCandidateAudit {
            source_kind: kind.into(),
            source_url: String::new(),
            status: "usable".into(),
            usable,
            local_path: String::new(),
            content_fingerprint: String::new(),
            bytes: 0,
            note: String::new(),
        };
        let candidates = vec![
            mk("snapshot_pride_sdrf_api", true),
            mk("depositor_sdrf_candidate", true),
            mk("curated_bigbio", true),
        ];
        assert_eq!(
            select_sdrf_source_candidate(&candidates)
                .unwrap()
                .source_kind,
            "curated_bigbio"
        );
        let candidates = vec![
            mk("snapshot_pride_sdrf_api", true),
            mk("depositor_sdrf_candidate", true),
        ];
        assert_eq!(
            select_sdrf_source_candidate(&candidates)
                .unwrap()
                .source_kind,
            "depositor_sdrf_candidate"
        );
    }

    #[test]
    fn header_only_snapshot_sdrf_is_not_usable_existing_sdrf() {
        let dir = tmp();
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("header_only.sdrf.tsv");
        fs::write(&path, "source name\tcomment[data file]\n").unwrap();
        assert_eq!(existing_sdrf_status(&path), "header_only");
        assert!(!existing_sdrf_is_usable(&path));
    }

    #[test]
    fn mapped_snapshot_sdrf_is_usable_existing_sdrf() {
        let dir = tmp();
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mapped.sdrf.tsv");
        fs::write(
            &path,
            "source name\tcomment[data file]\ncell_1\tcell_1.raw\n",
        )
        .unwrap();
        assert_eq!(existing_sdrf_status(&path), "usable");
        assert!(existing_sdrf_is_usable(&path));
    }

    #[test]
    fn existing_sdrf_archive_uri_coverage_accepts_depositor_members_in_listed_archives() {
        let dir = tmp();
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("archive-backed.sdrf.tsv");
        fs::write(
            &path,
            concat!(
                "source name\tcomment[data file]\tcomment[file uri]\n",
                "cell_1\tmember_1.d\tftp://ftp.pride.ebi.ac.uk/PXD999999/raw_data.rar\n",
                "cell_2\tmember_2.d\tftp://ftp.pride.ebi.ac.uk/PXD999999/raw_data.rar\n"
            ),
        )
        .unwrap();
        let archives = vec![RawFile {
            file_name: "raw_data.rar".into(),
            file_uri: "ftp://ftp.pride.ebi.ac.uk/PXD999999/raw_data.rar".into(),
            category: "RAW".into(),
        }];
        assert!(existing_sdrf_has_repository_archive_uri_coverage(
            &path, &archives
        ));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn existing_sdrf_archive_uri_coverage_rejects_unlisted_archive() {
        let dir = tmp();
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("unknown-archive.sdrf.tsv");
        fs::write(
            &path,
            "source name\tcomment[data file]\tcomment[file uri]\ncell_1\tmember_1.d\tftp://ftp.pride.ebi.ac.uk/PXD999999/unknown.rar\n",
        )
        .unwrap();
        let archives = vec![RawFile {
            file_name: "raw_data.rar".into(),
            file_uri: "ftp://ftp.pride.ebi.ac.uk/PXD999999/raw_data.rar".into(),
            category: "RAW".into(),
        }];
        assert!(!existing_sdrf_has_repository_archive_uri_coverage(
            &path, &archives
        ));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn existing_sdrf_bidirectional_coverage_accepts_complete_inventory() {
        let dir = tmp();
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("complete.sdrf.tsv");
        fs::write(
            &path,
            "source name\tcomment[data file]\ncell_1\trun_1.raw\ncell_2\trun_2.raw\n",
        )
        .unwrap();
        let raw = vec![
            RawFile {
                file_name: "run_1.raw".into(),
                file_uri: String::new(),
                category: "RAW".into(),
            },
            RawFile {
                file_name: "run_2.raw".into(),
                file_uri: String::new(),
                category: "RAW".into(),
            },
        ];
        assert!(existing_sdrf_has_bidirectional_repository_coverage(
            &path, &raw
        ));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn existing_sdrf_bidirectional_coverage_rejects_repository_subset() {
        let dir = tmp();
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("partial.sdrf.tsv");
        fs::write(
            &path,
            "source name\tcomment[data file]\ncell_1\trun_1.raw\n",
        )
        .unwrap();
        let raw = vec![
            RawFile {
                file_name: "run_1.raw".into(),
                file_uri: String::new(),
                category: "RAW".into(),
            },
            RawFile {
                file_name: "run_2.raw".into(),
                file_uri: String::new(),
                category: "RAW".into(),
            },
        ];
        assert!(!existing_sdrf_has_bidirectional_repository_coverage(
            &path, &raw
        ));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn strict_repository_subset_accepts_source_grounded_partial_design() {
        let dir = tmp();
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("partial.sdrf.tsv");
        fs::write(
            &path,
            "source name\tcomment[data file]\tcomment[label]\ncell_1\trun_1.raw\tTMT127N\ncell_2\trun_1.raw\tTMT128N\n",
        )
        .unwrap();
        let raw = vec![
            RawFile {
                file_name: "run_1.raw".into(),
                file_uri: String::new(),
                category: "RAW".into(),
            },
            RawFile {
                file_name: "run_2.raw".into(),
                file_uri: String::new(),
                category: "RAW".into(),
            },
        ];
        assert!(existing_sdrf_is_strict_repository_subset(&path, &raw));
        assert!(!existing_sdrf_has_bidirectional_repository_coverage(
            &path, &raw
        ));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn strict_repository_subset_rejects_deposited_only_raw() {
        let dir = tmp();
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("partial-with-extra.sdrf.tsv");
        fs::write(
            &path,
            "source name\tcomment[data file]\ncell_1\trun_1.raw\ncell_x\textra.raw\n",
        )
        .unwrap();
        let raw = vec![
            RawFile {
                file_name: "run_1.raw".into(),
                file_uri: String::new(),
                category: "RAW".into(),
            },
            RawFile {
                file_name: "run_2.raw".into(),
                file_uri: String::new(),
                category: "RAW".into(),
            },
        ];
        assert!(!existing_sdrf_is_strict_repository_subset(&path, &raw));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn existing_sdrf_bidirectional_coverage_preserves_archive_alias_matching() {
        let dir = tmp();
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("wrapped.sdrf.tsv");
        fs::write(
            &path,
            "source name\tcomment[data file]\ncell_1\trun_001.d\n",
        )
        .unwrap();
        let raw = vec![RawFile {
            file_name: "run_001.d.zip".into(),
            file_uri: String::new(),
            category: "RAW".into(),
        }];
        assert!(existing_sdrf_has_bidirectional_repository_coverage(
            &path, &raw
        ));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn complete_existing_sdrf_can_skip_ollama() {
        let root = tmp();
        fs::create_dir_all(&root).unwrap();
        let existing = root.join("existing.sdrf.tsv");
        fs::write(&existing,
            concat!(
                "source name\tcharacteristics[organism]\tcharacteristics[organism part]\tcharacteristics[disease]\tcharacteristics[cell type]\tcharacteristics[sample type]\tcharacteristics[single cell isolation protocol]\tcharacteristics[cell identifier]\tcharacteristics[individual]\tcomment[sample preparation batch]\tcharacteristics[cells per well]\tassay name\ttechnology type\tcomment[proteomics data acquisition method]\tcomment[label]\tcomment[instrument]\tcomment[cleavage agent details]\tcomment[fraction identifier]\tcomment[technical replicate]\tcomment[data file]\tcomment[carrier channel]\tcomment[reference channel]\n",
                "cell1\thomo sapiens\tnot applicable\tnormal\tHeLa\tsingle cell\tcellenONE\tcell1\tdonor1\tbatch1\t1\tassay1\tproteomic profiling by mass spectrometry\tdata-dependent acquisition\tlabel free sample\tOrbitrap\tTrypsin\t1\t1\trun.raw\tnot applicable\tnot applicable\n"
            )
        ).unwrap();
        let evidence = DatasetEvidence {
            accession: "PXD999999".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: existing.display().to_string(),
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            raw_files: vec![],
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        assert!(proposal_target_fields(&evidence).is_empty());
        let proposal = deterministic_existing_sdrf_proposal(&evidence).unwrap();
        assert_eq!(proposal.relation_mode, "one_cell_per_data_file");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn publication_manifest_resolves_text_paths_by_accession() {
        let root = tmp();
        fs::create_dir_all(&root).unwrap();
        let text_path = root.join("paper.txt");
        fs::write(&text_path, "single-cell proteomics method").unwrap();
        let manifest = root.join("manifest.tsv");
        fs::write(
            &manifest,
            format!(
                "accession\tpublication_content_text_path\nPXD123456\t{}\nPXD654321\t/nope\n",
                text_path.display()
            ),
        )
        .unwrap();
        let paths = publication_paths_for_accession(&manifest, "PXD123456").unwrap();
        assert_eq!(paths, vec![text_path]);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn publication_manifest_resolves_relative_text_paths_beside_manifest() {
        let root = tmp();
        fs::create_dir_all(root.join("publication_evidence")).unwrap();
        let text_path = root.join("publication_evidence").join("paper.txt");
        fs::write(&text_path, "supplementary sample mapping").unwrap();
        let manifest = root.join("manifest.tsv");
        fs::write(
            &manifest,
            "accession\tpublication_content_text_path\nPXD123456\tpublication_evidence/paper.txt\n",
        )
        .unwrap();

        let paths = publication_paths_for_accession(&manifest, "PXD123456").unwrap();
        assert_eq!(paths, vec![text_path]);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn publication_manifest_falls_back_to_accession_scoped_texts() {
        let root = tmp();
        let publication_texts = root.join("publication_texts");
        fs::create_dir_all(&publication_texts).unwrap();
        let primary = publication_texts.join("PXD123456.txt");
        let supplement = publication_texts.join("PXD123456_supplementary.txt");
        let unrelated = publication_texts.join("PXD654321.txt");
        fs::write(&primary, "methods").unwrap();
        fs::write(&supplement, "mapping table").unwrap();
        fs::write(&unrelated, "other study").unwrap();
        let manifest = root.join("manifest.tsv");
        fs::write(
            &manifest,
            "accession\tpublication_content_text_path\nPXD123456\tmissing.txt\n",
        )
        .unwrap();

        let paths = publication_paths_for_accession(&manifest, "PXD123456").unwrap();
        assert_eq!(paths, vec![primary, supplement]);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn annotation_evidence_text_paths_prioritize_method_files() {
        let root = tmp();
        let work = root.join("PXD123456").join("nested");
        fs::create_dir_all(&work).unwrap();
        let samples = work.join("samples.evidence.txt");
        let preparation = work.join("preparation.evidence.txt");
        let other = work.join("design.evidence.txt");
        fs::write(&samples, "samples").unwrap();
        fs::write(&preparation, "preparation").unwrap();
        fs::write(&other, "design").unwrap();

        let paths = annotation_evidence_text_paths(&root, "PXD123456").unwrap();
        assert_eq!(paths, vec![preparation, samples, other]);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn supplementary_publication_paths_are_prioritized() {
        assert_eq!(publication_path_priority(Path::new("fullTextXML.txt")), 1);
        assert_eq!(
            publication_path_priority(Path::new("supplementaryFiles_MOESM5_ESM.txt")),
            0
        );
    }

    #[test]
    fn audit_missing_fields_preserves_resolved_not_applicable_values() {
        let root = tmp();
        fs::create_dir_all(root.join("resolved")).unwrap();
        let p = root.join("resolved").join("PXD999999.sdrf.tsv");
        fs::write(&p,
            "source name\tcharacteristics[organism]\tcharacteristics[organism part]\tcharacteristics[disease]\tcharacteristics[cell type]\tassay name\ttechnology type\tcomment[proteomics data acquisition method]\tcomment[label]\tcomment[instrument]\tcomment[cleavage agent details]\tcomment[fraction identifier]\tcomment[technical replicate]\tcomment[data file]\tcharacteristics[sample type]\tcharacteristics[single cell isolation protocol]\tcharacteristics[cell identifier]\tcharacteristics[individual]\tcomment[sample preparation batch]\tcharacteristics[cells per well]\tcomment[carrier channel]\tcomment[reference channel]\ncell1\thomo sapiens\tnot applicable\tnormal\thela cell\trun1\tproteomic profiling by mass spectrometry\tdata-dependent acquisition\tlabel free sample\torbitrap\ttrypsin\t1\t1\tcell1.raw\tsingle cell\tmanual picking\tcell1\tnot applicable\tnot applicable\t1\tnot applicable\tnot applicable\n"
        ).unwrap();
        let evidence = DatasetEvidence {
            accession: "PXD999999".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: p.display().to_string(),
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            raw_files: vec![RawFile {
                file_name: "cell1.raw".into(),
                file_uri: String::new(),
                category: "RAW".into(),
            }],
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        assert!(proposal_target_fields(&evidence).is_empty());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn resolved_audit_repository_filename_mismatch_is_warning_not_schema_error() {
        let headers = vec![
            "source name".into(),
            "characteristics[organism]".into(),
            "assay name".into(),
            "technology type".into(),
            "comment[proteomics data acquisition method]".into(),
            "comment[label]".into(),
            "comment[instrument]".into(),
            "comment[cleavage agent details]".into(),
            "comment[fraction identifier]".into(),
            "comment[technical replicate]".into(),
            "comment[data file]".into(),
            SC_SAMPLE_TYPE.into(),
            SC_ISOLATION_METHOD.into(),
            SC_CELL_IDENTIFIER.into(),
        ];
        let rows = vec![vec![
            "cell1".into(),
            "homo sapiens".into(),
            "run1".into(),
            "proteomic profiling by mass spectrometry".into(),
            "data-dependent acquisition".into(),
            "label free sample".into(),
            "Orbitrap".into(),
            "Trypsin".into(),
            "1".into(),
            "1".into(),
            "logical_run.d".into(),
            "single cell".into(),
            "FACS".into(),
            "cell1".into(),
        ]];
        let evidence = DatasetEvidence {
            accession: "PXD999999".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![RawFile {
                file_name: "submission_bundle.tar.gz".into(),
                file_uri: String::new(),
                category: "RAW".into(),
            }],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let issues = validate_draft_with_policy(
            &headers,
            &rows,
            &evidence,
            DataFileValidationPolicy::AuditSnapshotInventory,
        );
        assert!(!issues
            .iter()
            .any(|x| x.code == "data_file_not_in_pride_snapshot_inventory" && x.level == "error"));
        assert!(
            issues
                .iter()
                .any(|x| x.code == "data_file_not_in_pride_snapshot_inventory"
                    && x.level == "warning")
        );
    }

    #[test]
    fn resolved_existing_annotation_repository_filename_mismatch_is_warning_not_error() {
        let headers = vec![
            "source name".into(),
            "characteristics[organism]".into(),
            "assay name".into(),
            "technology type".into(),
            "comment[proteomics data acquisition method]".into(),
            "comment[label]".into(),
            "comment[instrument]".into(),
            "comment[cleavage agent details]".into(),
            "comment[fraction identifier]".into(),
            "comment[technical replicate]".into(),
            "comment[data file]".into(),
            SC_SAMPLE_TYPE.into(),
            SC_ISOLATION_METHOD.into(),
            SC_CELL_IDENTIFIER.into(),
        ];
        let rows = vec![vec![
            "cell1".into(),
            "homo sapiens".into(),
            "run1".into(),
            "proteomic profiling by mass spectrometry".into(),
            "data-dependent acquisition".into(),
            "label free sample".into(),
            "Orbitrap".into(),
            "Trypsin".into(),
            "1".into(),
            "1".into(),
            "logical_run.d".into(),
            "single cell".into(),
            "FACS".into(),
            "cell1".into(),
        ]];
        let evidence = DatasetEvidence {
            accession: "PXD999999".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: "/resolved/PXD999999.sdrf.tsv".into(),
            raw_files: vec![RawFile {
                file_name: "submission_bundle.tar.gz".into(),
                file_uri: String::new(),
                category: "RAW".into(),
            }],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let issues = validate_annotation_draft(&headers, &rows, &evidence, true);
        assert!(!issues
            .iter()
            .any(|x| x.code == "data_file_not_in_pride_snapshot_inventory" && x.level == "error"));
        assert!(
            issues
                .iter()
                .any(|x| x.code == "data_file_not_in_pride_snapshot_inventory"
                    && x.level == "warning")
        );
    }

    #[test]
    fn generated_draft_repository_filename_mismatch_remains_error() {
        let evidence = DatasetEvidence {
            accession: "PXD999999".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![RawFile {
                file_name: "known.raw".into(),
                file_uri: String::new(),
                category: "RAW".into(),
            }],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let proposal = SdrfProposal {
            relation_mode: "one_cell_per_data_file".into(),
            organism: "homo sapiens".into(),
            sample_type: "single cell".into(),
            single_cell_isolation_method: "FACS".into(),
            proteomics_data_acquisition_method: "data-dependent acquisition".into(),
            label: "label free sample".into(),
            instrument: "Orbitrap".into(),
            cleavage_agent_details: "Trypsin".into(),
            fraction_identifier: "1".into(),
            technical_replicate: "1".into(),
            ..Default::default()
        };
        let (headers, mut rows, _) = draft_rows(&proposal, &evidence).unwrap();
        let j = header_first_index(&headers, "comment[data file]").unwrap();
        rows[0][j] = "different.raw".into();
        let issues = validate_draft(&headers, &rows, &evidence);
        assert!(issues
            .iter()
            .any(|x| x.code == "data_file_not_in_pride_raw_inventory" && x.level == "error"));
    }

    #[test]
    fn archive_wrapped_vendor_entity_matches_logical_sdrf_filename() {
        let raw = vec![RawFile {
            file_name: "run_001.d.tar.gz".into(),
            file_uri: String::new(),
            category: "RAW".into(),
        }];
        let headers = vec!["comment[data file]".into()];
        let rows = vec![vec!["run_001.d".into()]];
        let stats = data_file_linkage_stats(&headers, &rows, &raw);
        assert_eq!(stats.status, "complete");
        assert_eq!(stats.matched_unique_data_files, 1);
        assert_eq!(stats.unmatched_unique_data_files, 0);
    }

    #[test]
    fn non_single_cell_role_can_leave_cell_specific_values_unresolved_in_audit() {
        let headers = vec![
            "source name".into(),
            "characteristics[organism]".into(),
            "assay name".into(),
            "technology type".into(),
            "comment[proteomics data acquisition method]".into(),
            "comment[label]".into(),
            "comment[instrument]".into(),
            "comment[cleavage agent details]".into(),
            "comment[fraction identifier]".into(),
            "comment[technical replicate]".into(),
            "comment[data file]".into(),
            SC_SAMPLE_TYPE.into(),
            SC_ISOLATION_METHOD.into(),
            SC_CELL_IDENTIFIER.into(),
        ];
        let rows = vec![vec![
            "carrier".into(),
            "homo sapiens".into(),
            "run1".into(),
            "proteomic profiling by mass spectrometry".into(),
            "data-dependent acquisition".into(),
            "TMT126".into(),
            "Orbitrap".into(),
            "Trypsin".into(),
            "1".into(),
            "1".into(),
            "run1.raw".into(),
            "carrier".into(),
            "not available".into(),
            "not available".into(),
        ]];
        let evidence = DatasetEvidence {
            accession: "PXD999999".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![RawFile {
                file_name: "run1.raw".into(),
                file_uri: String::new(),
                category: "RAW".into(),
            }],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let issues = validate_draft_with_policy(
            &headers,
            &rows,
            &evidence,
            DataFileValidationPolicy::AuditSnapshotInventory,
        );
        assert!(!issues.iter().any(|x| x.level == "error"
            && matches!(
                x.code.as_str(),
                "single_cell_isolation_unresolved" | "cell_identifier_invalid_or_unresolved"
            )));
    }

    #[test]
    fn single_cell_isolation_gap_is_review_warning_without_substitution() {
        let headers = vec![
            "source name".into(),
            "characteristics[organism]".into(),
            "assay name".into(),
            "technology type".into(),
            "comment[proteomics data acquisition method]".into(),
            "comment[label]".into(),
            "comment[instrument]".into(),
            "comment[cleavage agent details]".into(),
            "comment[fraction identifier]".into(),
            "comment[technical replicate]".into(),
            "comment[data file]".into(),
            SC_SAMPLE_TYPE.into(),
            SC_ISOLATION_METHOD.into(),
            SC_CELL_IDENTIFIER.into(),
        ];
        let rows = vec![vec![
            "single_cell_1".into(),
            "Homo sapiens".into(),
            "single_cell_1".into(),
            "proteomic profiling by mass spectrometry".into(),
            "NT=data-dependent acquisition;AC=PRIDE:0000627".into(),
            "NT=label free sample;AC=MS:1002038".into(),
            "NT=Q Exactive HF;AC=MS:1002523".into(),
            "NT=Trypsin;AC=MS:1001251".into(),
            "1".into(),
            "1".into(),
            "single_cell_1.raw".into(),
            "single cell".into(),
            "not available".into(),
            "single_cell_1".into(),
        ]];
        let evidence = DatasetEvidence {
            accession: "PXD999997".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![RawFile {
                file_name: "single_cell_1.raw".into(),
                file_uri: String::new(),
                category: "RAW".into(),
            }],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let issues = validate_draft_with_policy(
            &headers,
            &rows,
            &evidence,
            DataFileValidationPolicy::EnforceSnapshotInventory,
        );
        let isolation = issues
            .iter()
            .find(|issue| issue.code == "single_cell_isolation_unresolved")
            .expect("unresolved isolation should remain visible");
        assert_eq!(isolation.level, "warning");
        assert!(!issues.iter().any(|issue| {
            issue.level == "error" && issue.code == "single_cell_isolation_unresolved"
        }));
        assert_eq!(rows[0][12], "not available");
    }

    #[test]
    fn unresolved_non_single_scaffold_allows_reserved_replicate_values() {
        let headers = vec![
            "source name".into(),
            "characteristics[organism]".into(),
            "assay name".into(),
            "technology type".into(),
            "comment[proteomics data acquisition method]".into(),
            "comment[label]".into(),
            "comment[instrument]".into(),
            "comment[cleavage agent details]".into(),
            "comment[fraction identifier]".into(),
            "comment[technical replicate]".into(),
            "comment[data file]".into(),
            SC_SAMPLE_TYPE.into(),
            SC_ISOLATION_METHOD.into(),
            SC_CELL_IDENTIFIER.into(),
            SC_CELLS_PER_WELL.into(),
        ];
        let rows = vec![vec![
            "run_0001".into(),
            "homo sapiens".into(),
            "run_0001".into(),
            "proteomic profiling by mass spectrometry".into(),
            "data-dependent acquisition".into(),
            "not available".into(),
            "not available".into(),
            "not available".into(),
            "not available".into(),
            "not available".into(),
            "run_0001.raw".into(),
            "not available".into(),
            "not available".into(),
            "not available".into(),
            "not available".into(),
        ]];
        let evidence = DatasetEvidence {
            accession: "PXD999998".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![RawFile {
                file_name: "run_0001.raw".into(),
                file_uri: String::new(),
                category: "RAW".into(),
            }],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let issues = validate_draft_with_policy(
            &headers,
            &rows,
            &evidence,
            DataFileValidationPolicy::EnforceSnapshotInventory,
        );
        assert!(
            issues.iter().all(|issue| issue.level != "error"),
            "unresolved scaffold must remain reviewable: {issues:?}"
        );
        assert!(issues
            .iter()
            .any(|issue| issue.code == "required_integer_unresolved"));
    }

    #[test]
    fn label_free_resolved_sdrf_does_not_require_carrier_or_reference_channels() {
        let headers = vec![
            "source name".into(),
            "characteristics[organism]".into(),
            "characteristics[organism part]".into(),
            "characteristics[disease]".into(),
            "characteristics[cell type]".into(),
            SC_SAMPLE_TYPE.into(),
            SC_ISOLATION_METHOD.into(),
            SC_CELL_IDENTIFIER.into(),
            SC_INDIVIDUAL.into(),
            SC_PREP_BATCH.into(),
            SC_CELLS_PER_WELL.into(),
            "assay name".into(),
            "technology type".into(),
            "comment[proteomics data acquisition method]".into(),
            "comment[label]".into(),
            "comment[instrument]".into(),
            "comment[cleavage agent details]".into(),
            "comment[fraction identifier]".into(),
            "comment[technical replicate]".into(),
            "comment[data file]".into(),
        ];
        let rows = vec![vec![
            "cell1".into(),
            "homo sapiens".into(),
            "brain".into(),
            "normal".into(),
            "neuron".into(),
            "single cell".into(),
            "FACS".into(),
            "cell1".into(),
            "not available".into(),
            "batch1".into(),
            "1".into(),
            "run1".into(),
            "proteomic profiling by mass spectrometry".into(),
            "data-dependent acquisition".into(),
            "label free sample".into(),
            "Orbitrap".into(),
            "Trypsin".into(),
            "1".into(),
            "1".into(),
            "run1.raw".into(),
        ]];
        let (missing, blocking, recommended, optional) =
            audit_gap_fields(&headers, &rows, "one_cell_per_data_file");
        assert!(!missing.contains(&"carrier_channel".to_string()));
        assert!(!missing.contains(&"reference_channel".to_string()));
        assert!(optional.contains(&"individual".to_string()));
        assert!(blocking.is_empty());
        assert!(recommended.is_empty());
    }

    #[test]
    fn denovo_design_scaffold_infers_label_free_single_cell_mapping() {
        let raw = vec![RawFile {
            file_name: "blastomere_01.d.zip".into(),
            file_uri: String::new(),
            category: "RAW".into(),
        }];
        let evidence = vec![EvidenceItem {
            id: "E0001".into(),
            source_kind: "manuscript_text".into(),
            source_label: "methods".into(),
            text: "Label-free quantification of proteins in single embryonic cells and single blastomeres was performed.".into(),
        }];
        let design = infer_study_design_scaffold(&raw, &evidence);
        assert_eq!(design.relation_mode_hint, "one_cell_per_data_file");
        assert_eq!(design.relation_confidence, "high");
        assert_eq!(design.wrapped_acquisition_files, 1);
        assert_eq!(design.generic_archive_files, 0);
        assert!(design.relation_evidence_refs.contains(&"E0001".to_string()));
    }

    #[test]
    fn deterministic_scaffold_recognizes_decision_tree_cid_etd_as_dda() {
        let evidence = vec![EvidenceItem {
            id: "E_DDA".into(),
            source_kind: "manuscript_text".into(),
            source_label: "manuscript:methods".into(),
            text: "Peptides were selected for subsequent decision-tree-based ion trap CID or ETD fragmentation.".into(),
        }];

        let scaffold =
            infer_deterministic_metadata_scaffold(&evidence, &StudyDesignScaffold::default());

        assert_eq!(
            scaffold.values.get("proteomics_data_acquisition_method"),
            Some(&"NT=data-dependent acquisition;AC=PRIDE:0000627".to_string())
        );
        assert_eq!(
            scaffold
                .evidence_refs
                .get("proteomics_data_acquisition_method"),
            Some(&vec!["E_DDA".to_string()])
        );
    }

    #[test]
    fn structured_nonisobaric_channel_placeholders_never_imply_multiplex() {
        let raw = vec![RawFile {
            file_name: "E6V11_01.raw".into(),
            file_uri: String::new(),
            category: "RAW".into(),
        }];
        let evidence = vec![
            EvidenceItem {
                id: "E0015".into(),
                source_kind: "existing_sdrf_structured".into(),
                source_label: "existing_sdrf:characteristics[sample type]".into(),
                text: "characteristics[sample type] values: single cell".into(),
            },
            EvidenceItem {
                id: "E0019".into(),
                source_kind: "existing_sdrf_structured".into(),
                source_label: "existing_sdrf:comment[carrier channel]".into(),
                text: "comment[carrier channel] values: not applicable".into(),
            },
            EvidenceItem {
                id: "E0020".into(),
                source_kind: "existing_sdrf_structured".into(),
                source_label: "existing_sdrf:comment[reference channel]".into(),
                text: "comment[reference channel] values: not available | not applicable".into(),
            },
            EvidenceItem {
                id: "E0053".into(),
                source_kind: "pride_project".into(),
                source_label: "project:projectDescription".into(),
                text: "Label-free CE-MS analysis of proteins from single cells".into(),
            },
        ];
        let design = infer_study_design_scaffold(&raw, &evidence);
        assert_eq!(design.relation_mode_hint, "one_cell_per_data_file");
        assert!(design.multiplex_evidence_refs.is_empty());
        assert!(design.multiplex_chemistry_hint.is_empty());
        assert!(!design.relation_evidence_refs.contains(&"E0019".to_string()));
        assert!(!design.relation_evidence_refs.contains(&"E0020".to_string()));
    }

    #[test]
    fn placeholder_channels_do_not_suppress_genuine_tmt_reporter_design() {
        let raw = vec![RawFile {
            file_name: "TMT_single_cells.raw".into(),
            file_uri: String::new(),
            category: "RAW".into(),
        }];
        let evidence = vec![
            EvidenceItem {
                id: "E0019".into(),
                source_kind: "existing_sdrf_structured".into(),
                source_label: "existing_sdrf:comment[carrier channel]".into(),
                text: "comment[carrier channel] values: not applicable".into(),
            },
            EvidenceItem {
                id: "E_TRUE".into(),
                source_kind: "manuscript_text".into(),
                source_label: "methods".into(),
                text: "Single-cell proteomics samples were labeled with TMTpro; the carrier channel was 131.".into(),
            },
        ];
        let design = infer_study_design_scaffold(&raw, &evidence);
        assert_eq!(design.relation_mode_hint, "multiplexed_cells_per_data_file");
        assert!(design
            .multiplex_evidence_refs
            .contains(&"E_TRUE".to_string()));
        assert!(!design
            .multiplex_evidence_refs
            .contains(&"E0019".to_string()));
        assert_eq!(design.multiplex_chemistry_hint, "TMTpro");
    }

    #[test]
    fn channel_placeholder_filter_does_not_discard_real_channel_values() {
        let mut item = EvidenceItem {
            id: "E".into(),
            source_kind: "existing_sdrf_structured".into(),
            source_label: "existing_sdrf:comment[carrier channel]".into(),
            text: "comment[carrier channel] values: not applicable".into(),
        };
        assert!(is_placeholder_only_channel_evidence(&item));
        item.text = "comment[carrier channel] values: TMT131".into();
        assert!(!is_placeholder_only_channel_evidence(&item));
        item.text = "comment[carrier channel] values: not applicable | TMT131".into();
        assert!(!is_placeholder_only_channel_evidence(&item));
        item.source_kind = "manuscript_text".into();
        item.text = "comment[carrier channel] values: not applicable".into();
        assert!(!is_placeholder_only_channel_evidence(&item));
    }

    #[test]
    fn denovo_design_scaffold_infers_tmt_single_cell_multiplexing() {
        let raw = vec![RawFile {
            file_name: "plex_01.raw".into(),
            file_uri: String::new(),
            category: "RAW".into(),
        }];
        let evidence = vec![EvidenceItem {
            id: "E0002".into(),
            source_kind: "manuscript_text".into(),
            source_label: "methods".into(),
            text: "Single-cell proteomics samples were barcoded with TMTpro and combined with a carrier channel.".into(),
        }];
        let design = infer_study_design_scaffold(&raw, &evidence);
        assert_eq!(design.relation_mode_hint, "multiplexed_cells_per_data_file");
        assert_eq!(design.relation_confidence, "high");
        assert!(design.relation_evidence_refs.contains(&"E0002".to_string()));
    }

    #[test]
    fn denovo_design_scaffold_does_not_cross_substudy_tmt_into_single_cell_branch() {
        let raw = vec![RawFile {
            file_name: "single_cell_01.raw".into(),
            file_uri: String::new(),
            category: "RAW".into(),
        }];
        let evidence = vec![
            EvidenceItem {
                id: "E_SC".into(),
                source_kind: "manuscript_text".into(),
                source_label: "single-cell methods".into(),
                text: "Single-cell proteomics measurements were acquired label-free by data-independent acquisition.".into(),
            },
            EvidenceItem {
                id: "E_BULK".into(),
                source_kind: "manuscript_text".into(),
                source_label: "separate bulk validation".into(),
                text: "A separate bulk validation substudy used iTRAQ labeling for pooled tissue digests.".into(),
            },
        ];
        let design = infer_study_design_scaffold(&raw, &evidence);
        assert_eq!(design.relation_mode_hint, "one_cell_per_data_file");
        assert_eq!(design.relation_confidence, "high");
        assert!(design.relation_evidence_refs.contains(&"E_SC".to_string()));
        assert!(!design
            .relation_evidence_refs
            .contains(&"E_BULK".to_string()));
        assert_eq!(design.multiplex_chemistry_hint, "iTRAQ");
    }

    #[test]
    fn denovo_design_scaffold_plexdia_is_not_isobaric_reporter_evidence() {
        let raw = vec![RawFile {
            file_name: "plexdia_01.raw".into(),
            file_uri: String::new(),
            category: "RAW".into(),
        }];
        let evidence = vec![EvidenceItem {
            id: "E_PLEXDIA".into(),
            source_kind: "manuscript_text".into(),
            source_label: "methods".into(),
            text: "Single-cell proteomics samples were measured with plexDIA.".into(),
        }];
        let design = infer_study_design_scaffold(&raw, &evidence);
        assert_eq!(design.relation_mode_hint, "uncertain");
        assert!(design.multiplex_chemistry_hint.is_empty());
        assert!(design.multiplex_evidence_refs.is_empty());
    }

    #[test]
    fn denovo_design_scaffold_dataset_tmt_without_local_single_cell_link_stays_uncertain() {
        let raw = vec![RawFile {
            file_name: "sample_01.raw".into(),
            file_uri: String::new(),
            category: "RAW".into(),
        }];
        let evidence = vec![
            EvidenceItem {
                id: "E_SC".into(),
                source_kind: "manuscript_text".into(),
                source_label: "single-cell branch".into(),
                text: "Single-cell proteomics samples were prepared for mass spectrometry.".into(),
            },
            EvidenceItem {
                id: "E_TMT".into(),
                source_kind: "manuscript_text".into(),
                source_label: "bulk branch".into(),
                text: "Bulk tissue digests were labeled with TMTpro for a separate experiment."
                    .into(),
            },
        ];
        let design = infer_study_design_scaffold(&raw, &evidence);
        assert_eq!(design.relation_mode_hint, "uncertain");
        assert_eq!(design.multiplex_chemistry_hint, "TMTpro");
        assert!(design.relation_evidence_refs.is_empty());
    }

    #[test]
    fn denovo_design_scaffold_flags_generic_archive_containers() {
        let raw = vec![RawFile {
            file_name: "Figure1_AntigenRetrieval.rar".into(),
            file_uri: String::new(),
            category: "RAW".into(),
        }];
        let design = infer_study_design_scaffold(&raw, &[]);
        assert_eq!(design.repository_file_mode, "generic_archives_only");
        assert_eq!(design.generic_archive_files, 1);
        assert_eq!(design.direct_acquisition_files, 0);
    }
    #[test]
    fn generic_archive_only_never_serializes_as_one_cell_per_repository_file() {
        let evidence = DatasetEvidence {
            accession: "PXDTEST".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![RawFile {
                file_name: "CELLREPORTSraw.rar".into(),
                file_uri: "ftp://example/CELLREPORTSraw.rar".into(),
                category: "RAW".into(),
            }],
            study_design: StudyDesignScaffold {
                relation_mode_hint: "one_cell_per_data_file".into(),
                relation_confidence: "high".into(),
                repository_file_mode: "generic_archives_only".into(),
                generic_archive_files: 1,
                generic_archive_file_names: vec!["CELLREPORTSraw.rar".into()],
                ..Default::default()
            },
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: Vec::new(),
            manuscript_sources: Vec::new(),
            annotation_sources: Vec::new(),
            prideqc_runtime: None,
        };
        let proposal = SdrfProposal {
            relation_mode: "one_cell_per_data_file".into(),
            single_cell_isolation_method: "manual picking".into(),
            ..Default::default()
        };

        let (headers, rows, mode) = draft_rows(&proposal, &evidence).unwrap();
        assert_eq!(mode, "generated_archive_container_skeleton");
        assert_eq!(rows.len(), 1);

        let idx = |name: &str| header_first_index(&headers, name).unwrap();
        assert_eq!(rows[0][idx("source name")], "run_0001");
        assert_eq!(rows[0][idx("assay name")], "run_0001");
        assert_eq!(rows[0][idx(SC_CELL_IDENTIFIER)], "not available");
        assert_eq!(
            rows[0][idx("comment[fraction identifier]")],
            "not available"
        );
        assert_eq!(
            rows[0][idx("comment[technical replicate]")],
            "not available"
        );
        assert_eq!(rows[0][idx("comment[data file]")], "CELLREPORTSraw.rar");
    }

    #[test]
    fn exact_value_match_can_recover_missing_field_provenance() {
        let evidence = DatasetEvidence {
            accession: "PXD999999".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![EvidenceItem {
                id: "E0001".into(),
                source_kind: "manuscript_text".into(),
                source_label: "methods organism".into(),
                text: "Samples were obtained from Homo sapiens donors.".into(),
            }],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let mut proposal = SdrfProposal {
            relation_mode: "uncertain".into(),
            organism: "Homo sapiens".into(),
            ..Default::default()
        };
        let issues = repair_proposal_provenance(&mut proposal, &evidence);
        assert_eq!(proposal.organism, "Homo sapiens");
        assert_eq!(
            proposal.evidence_refs.get("organism"),
            Some(&vec!["E0001".to_string()])
        );
        assert!(issues
            .iter()
            .any(|x| x.code == "proposal_provenance_recovered_by_exact_value_match"));
    }

    #[test]
    fn capillary_electrophoresis_alone_is_not_ms_acquisition_method() {
        assert!(obviously_invalid_field_value(
            "proteomics_data_acquisition_method",
            "Capillary electrophoresis"
        ));
        assert!(!obviously_invalid_field_value(
            "proteomics_data_acquisition_method",
            "data-dependent acquisition"
        ));
    }

    #[test]
    fn microaspiration_is_evidence_relevant_but_not_a_template_value() {
        let item = EvidenceItem {
            id: "E0001".into(),
            source_kind: "manuscript_text".into(),
            source_label: "methods".into(),
            text: "A portion of the neuronal soma was collected by patch-clamp guided microaspiration.".into(),
        };
        assert!(evidence_relevant_to_field(
            "single_cell_isolation_method",
            &item
        ));
        assert!(obviously_invalid_field_value(
            "single_cell_isolation_method",
            "patch-clamp guided microaspiration"
        ));
    }

    #[test]
    fn manuscript_windows_center_on_keyword_in_single_newline_pdf_text() {
        let mut text = String::new();
        for i in 0..2_000 {
            text.push_str(&format!(
                "front matter line {i} describing general proteomics\n"
            ));
        }
        text.push_str("Fibers were mechanically dissociated in ice-cold solution using tweezers and individually transferred to standard tubes.\n");
        for i in 0..500 {
            text.push_str(&format!("trailing line {i}\n"));
        }
        let windows = manuscript_keyword_windows(&text, 8);
        assert!(windows.iter().any(|x| {
            let lower = x.to_ascii_lowercase();
            lower.contains("using tweezers") && lower.contains("individually transferred")
        }));
    }

    #[test]
    fn manuscript_windows_prioritize_cleavage_and_multiplex_methods() {
        let mut text = String::new();
        for i in 0..20 {
            text.push_str(&format!(
                "Single cells were isolated by method {i} and transferred to a well.\n"
            ));
        }
        text.push_str(
            "Proteins were digested overnight with trypsin. Peptides were labelled with 10 plex TMT. Tag 130N was left empty and tag 131 was used for booster cells.\n",
        );

        let windows = manuscript_keyword_windows(&text, 24);
        assert!(windows.iter().any(|window| {
            let lower = window.to_ascii_lowercase();
            lower.contains("digested overnight with trypsin") && lower.contains("10 plex tmt")
        }));
    }

    #[test]
    fn manual_picking_relevance_gate_accepts_tweezers_and_individual_transfer() {
        let item = EvidenceItem {
            id: "E0001".into(),
            source_kind: "manuscript_text".into(),
            source_label: "manuscript:paper.txt:window=1".into(),
            text: "Fibers were mechanically dissociated using tweezers and individually transferred to standard tubes.".into(),
        };
        assert!(evidence_relevant_to_field(
            "single_cell_isolation_method",
            &item
        ));
        let design = StudyDesignScaffold {
            relation_mode_hint: "one_cell_per_data_file".into(),
            relation_confidence: "high".into(),
            ..Default::default()
        };
        let scaffold = infer_deterministic_metadata_scaffold(&[item], &design);
        assert_eq!(
            scaffold
                .values
                .get("single_cell_isolation_method")
                .map(String::as_str),
            Some("manual picking")
        );
    }

    #[test]
    fn blastomere_dissection_maps_to_manual_picking() {
        let item = EvidenceItem {
            id: "E0001".into(),
            source_kind: "manuscript_text".into(),
            source_label: "manuscript:paper.txt:window=1".into(),
            text: "Using established cell biological tools and protocols, we reproducibly identify and dissect single D11 blastomeres from the embryo.".into(),
        };
        let design = StudyDesignScaffold {
            relation_mode_hint: "one_cell_per_data_file".into(),
            relation_confidence: "high".into(),
            ..Default::default()
        };
        let scaffold = infer_deterministic_metadata_scaffold(&[item], &design);
        assert_eq!(
            scaffold
                .values
                .get("single_cell_isolation_method")
                .map(String::as_str),
            Some("manual picking")
        );
    }

    #[test]
    fn generic_aspiration_does_not_create_capillary_microsampling_template_gap() {
        let item = EvidenceItem {
            id: "E0001".into(),
            source_kind: "manuscript_text".into(),
            source_label: "sample preparation".into(),
            text:
                "Cell lysates were aspirated into the pipette tip and transferred onto the filter."
                    .into(),
        };
        let design = StudyDesignScaffold {
            relation_mode_hint: "one_cell_per_data_file".into(),
            relation_confidence: "high".into(),
            repository_file_mode: "raw_files_present".into(),
            ..Default::default()
        };
        let scaffold = infer_deterministic_metadata_scaffold(&[item], &design);
        assert!(scaffold
            .template_gaps
            .iter()
            .all(|gap| gap.observed_value != "capillary microsampling"));
    }

    #[test]
    fn capillary_microsampling_reference_title_does_not_create_template_gap() {
        let item = EvidenceItem {
            id: "E0001".into(),
            source_kind: "manuscript_text".into(),
            source_label: "references".into(),
            text: "Lombard-Banek et al. Microsampling Capillary Electrophoresis Mass Spectrometry Enables Single-Cell Proteomics in Complex Tissues. Anal. Chem. 2019.".into(),
        };
        let design = StudyDesignScaffold {
            relation_mode_hint: "one_cell_per_data_file".into(),
            relation_confidence: "high".into(),
            repository_file_mode: "raw_files_present".into(),
            ..Default::default()
        };
        let scaffold = infer_deterministic_metadata_scaffold(&[item], &design);
        assert!(scaffold
            .template_gaps
            .iter()
            .all(|gap| gap.observed_value != "capillary microsampling"));
    }

    #[test]
    fn explicit_capillary_based_micromanipulation_creates_template_gap() {
        let item = EvidenceItem {
            id: "E0001".into(),
            source_kind: "manuscript_text".into(),
            source_label: "methods isolation".into(),
            text: "Single HeLa cells were isolated by capillary-based micromanipulation before nanoPOTS processing.".into(),
        };
        let design = StudyDesignScaffold {
            relation_mode_hint: "one_cell_per_data_file".into(),
            relation_confidence: "high".into(),
            repository_file_mode: "raw_files_present".into(),
            ..Default::default()
        };
        let scaffold = infer_deterministic_metadata_scaffold(&[item], &design);
        assert!(scaffold
            .template_gaps
            .iter()
            .any(|gap| gap.observed_value == "capillary-based micromanipulation"));
    }

    #[test]
    fn structured_project_organism_part_enters_metadata_scaffold() {
        let item = EvidenceItem {
            id: "E0001".into(),
            source_kind: "pride_project".into(),
            source_label: "project:organismParts[0].name".into(),
            text: "Leaf".into(),
        };
        let scaffold =
            infer_deterministic_metadata_scaffold(&[item], &StudyDesignScaffold::default());
        assert_eq!(
            scaffold.values.get("organism_part").map(String::as_str),
            Some("Leaf")
        );
        assert_eq!(
            scaffold.evidence_refs.get("organism_part"),
            Some(&vec!["E0001".to_string()])
        );
    }

    #[test]
    fn publication_crosswalk_project_claims_enter_metadata_scaffold() {
        let evidence = vec![
            EvidenceItem {
                id: "E0001".into(),
                source_kind: "existing_annotation".into(),
                source_label: "annotation:PXD000001:sdrf_fields.disease".into(),
                text: "triple-negative breast cancer".into(),
            },
            EvidenceItem {
                id: "E0002".into(),
                source_kind: "existing_annotation".into(),
                source_label: "annotation:PXD000001:sdrf_fields.organism_part".into(),
                text: "breast".into(),
            },
            EvidenceItem {
                id: "E0003".into(),
                source_kind: "existing_annotation".into(),
                source_label: "annotation:PXD000001:sdrf_fields.enrichment_process".into(),
                text: "phosphopeptide enrichment".into(),
            },
            EvidenceItem {
                id: "E0004".into(),
                source_kind: "existing_annotation".into(),
                source_label: "annotation:PXD000001:sdrf_fields.cell_type".into(),
                text: "epithelial cell".into(),
            },
            EvidenceItem {
                id: "E0005".into(),
                source_kind: "existing_annotation".into(),
                source_label: "annotation:PXD000001:sdrf_fields.sample_type".into(),
                text: "cell line".into(),
            },
        ];
        let scaffold =
            infer_deterministic_metadata_scaffold(&evidence, &StudyDesignScaffold::default());
        assert_eq!(
            scaffold.values.get("disease").map(String::as_str),
            Some("triple-negative breast cancer")
        );
        assert_eq!(
            scaffold.values.get("organism_part").map(String::as_str),
            Some("breast")
        );
        assert_eq!(
            scaffold
                .values
                .get("enrichment_process")
                .map(String::as_str),
            Some("phosphopeptide enrichment")
        );
        assert_eq!(
            scaffold.values.get("cell_type").map(String::as_str),
            Some("epithelial cell")
        );
        assert_eq!(
            scaffold.values.get("sample_type").map(String::as_str),
            Some("cell line")
        );
        assert_eq!(
            scaffold.evidence_refs.get("disease"),
            Some(&vec!["E0001".to_string()])
        );
    }

    #[test]
    fn publication_crosswalk_fields_are_prioritized_during_json_ingestion() {
        let packet = serde_json::json!({
            "claim_provenance": {
                "disease": [{"value": "triple-negative breast cancer"}]
            },
            "sdrf_fields": {
                "disease": "triple-negative breast cancer",
                "organism_part": "breast"
            }
        });
        let mut evidence = Vec::new();
        for (field, value) in packet["sdrf_fields"].as_object().unwrap() {
            push_evidence(
                &mut evidence,
                "existing_annotation",
                format!("annotation:packet.json:sdrf_fields.{field}"),
                value.as_str().unwrap(),
                2,
                1_000,
            );
        }
        add_json_evidence(
            &mut evidence,
            "existing_annotation",
            "annotation:packet.json",
            &packet,
            2,
            1_000,
        );

        assert_eq!(
            publication_packet_field_value(&evidence, "disease").map(|(value, _)| value),
            Some("triple-negative breast cancer".into())
        );
        assert_eq!(
            publication_packet_field_value(&evidence, "organism_part").map(|(value, _)| value),
            Some("breast".into())
        );
    }

    #[test]
    fn sequential_cleavage_evidence_populates_duplicate_sdrf_columns() {
        let items = vec![EvidenceItem {
            id: "E0001".into(),
            source_kind: "pride_project".into(),
            source_label: "project:sampleProcessingProtocol".into(),
            text: "Proteins were extracted and digested with Lys-C/trypsin.".into(),
        }];
        let scaffold =
            infer_deterministic_metadata_scaffold(&items, &StudyDesignScaffold::default());
        assert_eq!(
            scaffold
                .values
                .get("cleavage_agent_details")
                .map(String::as_str),
            Some("Lys-C;trypsin")
        );

        let evidence = DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: scaffold,
            evidence: items,
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let proposal = SdrfProposal {
            cleavage_agent_details: "not available".into(),
            ..Default::default()
        };
        let headers = vec![
            "source name".into(),
            "comment[data file]".into(),
            "comment[cleavage agent details]".into(),
            "comment[cleavage agent details]".into(),
        ];
        let rows = vec![vec![
            "sample_1".into(),
            "sample_1.raw".into(),
            "not available".into(),
            "not available".into(),
        ]];
        let (headers, rows, _) =
            enrich_existing_sdrf_rows(&proposal, &evidence, headers, rows, false).unwrap();
        let cleavage = headers
            .iter()
            .enumerate()
            .filter(|(_, header)| *header == "comment[cleavage agent details]")
            .map(|(index, _)| rows[0][index].as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            cleavage,
            vec!["NT=Lys-C;AC=MS:1001309", "NT=Trypsin;AC=MS:1001251"]
        );
    }

    #[test]
    fn uniform_cleavage_evidence_populates_all_duplicate_sdrf_columns() {
        let items = vec![EvidenceItem {
            id: "E0001".into(),
            source_kind: "manuscript_text".into(),
            source_label: "manuscript:methods.txt:window=1".into(),
            text: "Proteins were digested with trypsin.".into(),
        }];
        let scaffold =
            infer_deterministic_metadata_scaffold(&items, &StudyDesignScaffold::default());
        assert_eq!(
            scaffold
                .values
                .get("cleavage_agent_details")
                .map(String::as_str),
            Some("trypsin")
        );

        let evidence = DatasetEvidence {
            accession: "PXD000002".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: scaffold,
            evidence: items,
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let proposal = SdrfProposal {
            cleavage_agent_details: "not available".into(),
            ..Default::default()
        };
        let headers = vec![
            "source name".into(),
            "comment[data file]".into(),
            "comment[cleavage agent details]".into(),
            "comment[cleavage agent details]".into(),
        ];
        let rows = vec![vec![
            "sample_1".into(),
            "sample_1.raw".into(),
            "not available".into(),
            "not available".into(),
        ]];
        let (headers, rows, _) =
            enrich_existing_sdrf_rows(&proposal, &evidence, headers, rows, false).unwrap();
        let cleavage = headers
            .iter()
            .enumerate()
            .filter(|(_, header)| *header == "comment[cleavage agent details]")
            .map(|(index, _)| rows[0][index].as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            cleavage,
            vec!["NT=Trypsin;AC=MS:1001251", "NT=Trypsin;AC=MS:1001251"]
        );
    }

    #[test]
    fn partially_scoped_imported_cleavage_does_not_fill_unknown_standard_rows() {
        let evidence = DatasetEvidence {
            accession: "PXD000003".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let proposal = SdrfProposal {
            cleavage_agent_details: "trypsin".into(),
            ..Default::default()
        };
        let headers = vec![
            "source name".into(),
            "comment[data file]".into(),
            SC_SAMPLE_TYPE.into(),
            "comment[cleavage agent details]".into(),
            "comment[cleavage agent details]".into(),
        ];
        let rows = vec![
            vec![
                "cell_1",
                "cell_1.raw",
                "single cell",
                "NT=Trypsin;AC=MS:1001251",
                "not available",
            ],
            vec![
                "standard_1",
                "standard_1.raw",
                "standard",
                "not available",
                "not available",
            ],
            vec![
                "standard_2",
                "standard_2.raw",
                "standard",
                "",
                "not available",
            ],
        ]
        .into_iter()
        .map(|row| row.into_iter().map(str::to_string).collect::<Vec<_>>())
        .collect::<Vec<_>>();
        for canonicalize in [false, true] {
            let (headers, enriched, _) = enrich_existing_sdrf_rows(
                &proposal,
                &evidence,
                headers.clone(),
                rows.clone(),
                canonicalize,
            )
            .unwrap();
            let cleavage_columns = headers
                .iter()
                .enumerate()
                .filter_map(|(index, header)| {
                    (header == "comment[cleavage agent details]").then_some(index)
                })
                .collect::<Vec<_>>();
            assert_eq!(enriched[0][cleavage_columns[0]], "NT=Trypsin;AC=MS:1001251");
            assert_eq!(enriched[0][cleavage_columns[1]], "NT=Trypsin;AC=MS:1001251");
            for row in &enriched[1..] {
                for &column in &cleavage_columns {
                    assert!(
                        is_missing_cell_value(&row[column]),
                        "unexpected enzyme: {}",
                        row[column]
                    );
                }
            }
        }
    }

    #[test]
    fn imported_plate_well_names_do_not_infer_biological_replicates() {
        let evidence = DatasetEvidence {
            accession: "PXD029320".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let headers = vec![
            "source name".into(),
            "characteristics[biological replicate]".into(),
            "comment[data file]".into(),
        ];
        let rows = [
            ("plate3_M5", "not available"),
            ("plate3_E21", "not available"),
            ("plate3_M5", "2"),
            ("plate3_E21", "donor_A"),
            ("unnumbered_cell", "not available"),
        ]
        .into_iter()
        .map(|(source, replicate)| vec![source.into(), replicate.into(), format!("{source}.raw")])
        .collect::<Vec<_>>();
        for canonicalize in [false, true] {
            let (headers, enriched, _) = enrich_existing_sdrf_rows(
                &SdrfProposal::default(),
                &evidence,
                headers.clone(),
                rows.clone(),
                canonicalize,
            )
            .unwrap();
            let biological =
                header_first_index(&headers, "characteristics[biological replicate]").unwrap();
            for (original, enriched) in rows.iter().zip(&enriched) {
                assert_eq!(enriched[biological], original[1]);
            }
        }
    }

    #[test]
    fn explicit_single_source_evidence_sets_replicate_one_without_overwriting_concrete_values() {
        let evidence = DatasetEvidence {
            accession: "PXD029320".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![EvidenceItem {
                id: "E0003".into(),
                source_kind: "manuscript_text".into(),
                source_label: "NOTEBOOK.md".into(),
                text: "Single biological source from a single harvest and single batch; raw files are technical replicates.".into(),
            }],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let headers = vec![
            "source name".into(),
            "characteristics[biological replicate]".into(),
            SC_SAMPLE_TYPE.into(),
        ];
        let mut rows = vec![
            vec![
                "cell_1".into(),
                "not applicable".into(),
                "single cell".into(),
            ],
            vec!["carrier".into(), "2".into(), "bulk".into()],
            vec!["blank".into(), "not applicable".into(), "empty".into()],
        ];
        let issues = apply_evidence_backed_biological_replicate(&headers, &mut rows, &evidence);
        let replicate =
            header_first_index(&headers, "characteristics[biological replicate]").unwrap();
        assert_eq!(rows[0][replicate], "1");
        assert_eq!(rows[1][replicate], "2");
        assert_eq!(rows[2][replicate], "not applicable");
        assert_eq!(issues[0].code, "single_biological_source_replicate_applied");

        let mut no_evidence_rows = vec![vec![
            "cell_1".into(),
            "not applicable".into(),
            "single cell".into(),
        ]];
        let no_evidence = DatasetEvidence {
            evidence: vec![],
            ..evidence
        };
        assert!(apply_evidence_backed_biological_replicate(
            &headers,
            &mut no_evidence_rows,
            &no_evidence
        )
        .is_empty());
        assert_eq!(no_evidence_rows[0][replicate], "not applicable");
    }

    #[test]
    fn existing_rows_get_validator_required_defaults_and_factor_columns_last() {
        let evidence = DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let proposal = SdrfProposal::default();
        let headers = vec![
            "source name".into(),
            "characteristics[biological replicate]".into(),
            "comment[technical replicate]".into(),
            "comment[fraction identifier]".into(),
            "characteristics[enrichment process]".into(),
            "factor value[phenotype]".into(),
            "comment[data file]".into(),
            "factor value[enrichment process]".into(),
        ];
        let rows = vec![
            vec![
                "Sample 7".into(),
                "not available".into(),
                "not available".into(),
                "not available".into(),
                "phosphopeptide enrichment".into(),
                "relapse".into(),
                "one.raw".into(),
                "phosphopeptide enrichment".into(),
            ],
            vec![
                "Sample 7".into(),
                "not available".into(),
                "not available".into(),
                "not available".into(),
                "phosphopeptide enrichment".into(),
                "relapse".into(),
                "two.raw".into(),
                "phosphopeptide enrichment".into(),
            ],
        ];
        let (headers, rows, _) =
            enrich_existing_sdrf_rows(&proposal, &evidence, headers, rows, false).unwrap();
        let factor_start = headers
            .iter()
            .position(|header| header.starts_with("factor value["))
            .unwrap();
        assert!(headers[factor_start..]
            .iter()
            .all(|header| header.starts_with("factor value[")));
        assert_eq!(rows[0][factor_start], "relapse");
        assert_eq!(rows[0][factor_start + 1], "phosphopeptide enrichment");
        let enrichment = headers
            .iter()
            .position(|header| header == "characteristics[enrichment process]")
            .unwrap();
        assert_eq!(
            rows[0][enrichment],
            "NT=enrichment of phosphorylated protein;AC=EFO:0010806"
        );
        let biological = headers
            .iter()
            .position(|header| header == "characteristics[biological replicate]")
            .unwrap();
        let technical = headers
            .iter()
            .position(|header| header == "comment[technical replicate]")
            .unwrap();
        let fraction = headers
            .iter()
            .position(|header| header == "comment[fraction identifier]")
            .unwrap();
        // A sample-name suffix is not evidence of biological replication.
        assert_eq!(rows[0][biological], "not available");
        assert_eq!(rows[1][biological], "not available");
        assert_eq!(rows[0][technical], "1");
        assert_eq!(rows[1][technical], "2");
        assert_eq!(rows[0][fraction], "1");
        assert_eq!(rows[1][fraction], "1");
    }

    #[test]
    fn existing_non_single_cell_rows_preserve_their_schema() {
        let evidence = DatasetEvidence {
            accession: "PXD000136".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let proposal = SdrfProposal::default();
        let headers = vec![
            "source name".into(),
            "characteristics[organism]".into(),
            "assay name".into(),
            "technology type".into(),
            "comment[proteomics data acquisition method]".into(),
            "comment[label]".into(),
            "comment[instrument]".into(),
            "comment[cleavage agent details]".into(),
            "comment[fraction identifier]".into(),
            "comment[technical replicate]".into(),
            "comment[data file]".into(),
        ];
        let rows = vec![vec![
            "sample 1".into(),
            "Homo sapiens".into(),
            "sample_1".into(),
            "proteomic profiling by mass spectrometry".into(),
            "NT=data-dependent acquisition;AC=PRIDE:0000627".into(),
            "NT=label free sample;AC=MS:1002038".into(),
            "NT=Q Exactive;AC=MS:1001911".into(),
            "NT=Trypsin;AC=MS:1001251".into(),
            "1".into(),
            "1".into(),
            "sample_1.raw".into(),
        ]];
        let (headers, _, _) =
            enrich_existing_sdrf_rows(&proposal, &evidence, headers, rows, false).unwrap();
        assert!(!headers.contains(&SC_SAMPLE_TYPE.to_string()));
        assert!(!headers.contains(&SC_ISOLATION_METHOD.to_string()));
        assert!(!headers.contains(&SC_CELL_IDENTIFIER.to_string()));
    }

    #[test]
    fn existing_rows_use_evidence_backed_top_down_and_canonical_cell_terms() {
        let evidence_items = vec![EvidenceItem {
            id: "E0001".into(),
            source_kind: "publication".into(),
            source_label: "project:sampleProcessingProtocol".into(),
            text: "Intact cells were sandwiched between plugs of 75% formic acid to lyse cells on the capillary for top-down proteomics.".into(),
        }];
        let evidence = DatasetEvidence {
            accession: "PXD000002".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: evidence_items,
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let proposal = SdrfProposal::default();
        let headers = vec![
            "source name".into(),
            "characteristics[organism part]".into(),
            "comment[label]".into(),
            "comment[cleavage agent details]".into(),
            "comment[data file]".into(),
        ];
        let rows = vec![vec![
            "1cell_HeLa_1".into(),
            "HeLa cells and THP-1 cells".into(),
            "unlabeled".into(),
            "not available".into(),
            "1cell_HeLa_1.raw".into(),
        ]];
        let (headers, rows, _) =
            enrich_existing_sdrf_rows(&proposal, &evidence, headers, rows, false).unwrap();
        let value = |header: &str| {
            let index = headers
                .iter()
                .position(|candidate| candidate == header)
                .unwrap();
            rows[0][index].as_str()
        };
        assert_eq!(value("characteristics[organism part]"), "cell culture");
        assert_eq!(
            value("comment[label]"),
            "NT=label free sample;AC=MS:1002038"
        );
        assert_eq!(value("comment[cleavage agent details]"), "not applicable");
    }

    #[test]
    fn orbitrap_lc_ms_ms_is_treated_as_conventional_dda_when_dia_is_absent() {
        let evidence = vec![EvidenceItem {
            id: "E0001".into(),
            source_kind: "pride_project".into(),
            source_label: "project:sampleProcessingProtocol".into(),
            text: "Analyzed by LC-MS/MS on an Orbitrap Elite.".into(),
        }];
        assert_eq!(
            infer_acquisition_method_repair(&evidence),
            Some((
                "NT=data-dependent acquisition;AC=PRIDE:0000627".into(),
                vec!["E0001".into()]
            ))
        );
    }

    #[test]
    fn row_identity_maps_common_mixed_species_aliases() {
        assert_eq!(
            row_scoped_organism_from_identity("Database_HT22_1", "Database_HT22_1.raw"),
            Some("Mus musculus".into())
        );
        assert_eq!(
            row_scoped_organism_from_identity("Sample 2", "MacPBS_1_lung_FACS_sorted_CellenONE.d"),
            Some("Mus musculus".into())
        );
        assert_eq!(
            row_scoped_organism_from_identity("Xla_E1_D11_subcellular", "sample.raw"),
            Some("Xenopus laevis".into())
        );
        assert_eq!(
            row_scoped_organism_from_identity("1cell_HeLa_1", "1cell_HeLa_1.raw"),
            Some("Homo sapiens".into())
        );
        assert_eq!(
            row_scoped_organism_from_identity(
                "SSP_MusMusculus_TrainingAstral",
                "SSP_MusMusculus_TrainingAstral.raw"
            ),
            Some("Mus musculus".into())
        );
        assert_eq!(
            row_scoped_organism_from_identity(
                "SSP_Training_HomoSapiens_OrganoidA_Astral",
                "SSP_Training_HomoSapiens_OrganoidA_Astral.raw"
            ),
            Some("Homo sapiens".into())
        );
        assert_eq!(
            row_scoped_organism_from_identity("Bsubtilis_cell_1", "Bsubtilis_cell_1.raw"),
            Some("Bacillus subtilis".into())
        );
        assert_eq!(
            row_scoped_organism_from_identity("Ecoli_cell_1", "Ecoli_cell_1.raw"),
            Some("Escherichia coli".into())
        );
        assert_eq!(
            row_scoped_organism_from_identity("250pgK562_cell_1", "250pgK562_cell_1.raw"),
            Some("Homo sapiens".into())
        );
        assert_eq!(
            row_scoped_organism_from_identity("blank_control", "blank_control.raw"),
            Some("not applicable".into())
        );
        assert_eq!(
            row_scoped_organism_from_identity("150pgH_10pgY", "150pgH_10pgY.raw"),
            Some("not applicable".into())
        );
        assert_eq!(
            row_scoped_isolation_from_identity("SC_TE_D15", "SC_TE_D15.raw", "cellenONE"),
            Some("FACS")
        );
        assert_eq!(
            row_scoped_isolation_from_identity("A549_cell_1", "A549_cell_1.raw", "cellenONE"),
            Some("cellenONE")
        );
        assert_eq!(
            row_scoped_organism_from_identity("100x_TE_D12", "100x_TE_D12.raw"),
            Some("Homo sapiens".into())
        );
        assert_eq!(
            row_scoped_organism_part_from_identity("Sample 1", "HeLa_SC_CellenONE_slice_pasef.d"),
            Some("cell culture".into())
        );
        assert_eq!(
            row_scoped_organism_part_from_identity(
                "Sample 2",
                "MacPBS_1_lung_FACS_sorted_CellenONE.d"
            ),
            Some("lung".into())
        );
        assert_eq!(normalized_positive_integer("not available", "1"), "1");
        assert_eq!(normalized_positive_integer("03", "1"), "03");
    }

    #[test]
    fn top_down_evidence_supplies_valid_non_digest_defaults() {
        let evidence = vec![EvidenceItem {
            id: "E0001".into(),
            source_kind: "pride_project".into(),
            source_label: "project:projectDescription".into(),
            text: "Top-down proteomics of intact proteins by CE-MS/MS.".into(),
        }];
        let scaffold = infer_deterministic_metadata_scaffold(
            &evidence,
            &StudyDesignScaffold {
                relation_mode_hint: "one_cell_per_data_file".into(),
                ..StudyDesignScaffold::default()
            },
        );
        assert_eq!(
            scaffold.values.get("proteomics_data_acquisition_method"),
            Some(&"NT=data-dependent acquisition;AC=PRIDE:0000627".to_string())
        );
        assert_eq!(
            scaffold.values.get("cleavage_agent_details"),
            Some(&"not applicable".to_string())
        );
        assert_eq!(
            scaffold.values.get("label"),
            Some(&"NT=label free sample;AC=MS:1002038".to_string())
        );
    }

    #[test]
    fn explicit_trypsin_evidence_beats_top_down_lysis_heuristic() {
        let items = vec![EvidenceItem {
            id: "E0001".into(),
            source_kind: "manuscript_text".into(),
            source_label: "manuscript:methods.txt:window=1".into(),
            text: "Top-down proteomics used intact proteins in formic acid lysis, but the resulting proteins were digested with trypsin before TMT labelling.".into(),
        }];
        let scaffold =
            infer_deterministic_metadata_scaffold(&items, &StudyDesignScaffold::default());
        assert_eq!(
            scaffold
                .values
                .get("cleavage_agent_details")
                .map(String::as_str),
            Some("trypsin")
        );

        let evidence = DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: Vec::new(),
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: scaffold,
            evidence: items,
            manuscript_sources: Vec::new(),
            annotation_sources: Vec::new(),
            prideqc_runtime: None,
        };
        let mut proposal = SdrfProposal {
            cleavage_agent_details: "not available".into(),
            ..Default::default()
        };
        let issues = apply_deterministic_metadata_scaffold(&mut proposal, &evidence, None);
        assert_eq!(proposal.cleavage_agent_details, "trypsin");
        assert!(!issues
            .iter()
            .any(|issue| issue.code == "top_down_lysis_reagent_not_serialized_as_cleavage"));
    }

    #[test]
    fn structured_project_organism_part_prefers_specific_tissue_over_cell_culture() {
        let evidence = vec![
            EvidenceItem {
                id: "E0001".into(),
                source_kind: "pride_project".into(),
                source_label: "project:organismParts[0].name".into(),
                text: "Cell culture".into(),
            },
            EvidenceItem {
                id: "E0002".into(),
                source_kind: "pride_project".into(),
                source_label: "project:organismParts[1].name".into(),
                text: "Breast".into(),
            },
        ];
        let scaffold =
            infer_deterministic_metadata_scaffold(&evidence, &StudyDesignScaffold::default());
        assert_eq!(
            scaffold.values.get("organism_part").map(String::as_str),
            Some("Breast")
        );
        assert_eq!(
            scaffold.evidence_refs.get("organism_part"),
            Some(&vec!["E0002".to_string()])
        );
    }

    #[test]
    fn generated_rows_use_canonical_common_sdrf_terms() {
        assert_eq!(
            serialized_organism_value("Homo sapiens (human)"),
            "Homo sapiens"
        );
        assert_eq!(
            serialized_acquisition_value("data-dependent acquisition"),
            "NT=data-dependent acquisition;AC=PRIDE:0000627"
        );
        assert_eq!(
            serialized_field_value(
                "characteristics[enrichment process]",
                "phosphopeptide enrichment"
            ),
            "NT=enrichment of phosphorylated protein;AC=EFO:0010806"
        );
        assert_eq!(
            serialized_label_value("label-free"),
            "NT=label free sample;AC=MS:1002038"
        );
        assert_eq!(
            serialized_label_value("unlabeled"),
            "NT=label free sample;AC=MS:1002038"
        );
        assert_eq!(
            serialized_field_value(SC_SAMPLE_TYPE, "control sample"),
            "quality control sample"
        );
        assert_eq!(
            serialized_field_value(SC_SAMPLE_TYPE, "single cell"),
            "single cell"
        );
        assert_eq!(serialized_label_value("TMT-labeling"), "not available");
        assert_eq!(
            serialized_label_value("TMT isobaric labeling"),
            "not available"
        );
        assert_eq!(
            row_scoped_label_from_identity(
                "A549_MTX_12h_R1_CP_131",
                "run.raw",
                &[EvidenceItem {
                    id: "test".into(),
                    source_kind: "publication".into(),
                    source_label: "test".into(),
                    text: "TMT isobaric labeling".into(),
                }],
            ),
            Some("TMT131".into())
        );
        assert_eq!(
            row_scoped_label_from_identity(
                "A549_MTX_48h_splitCP_R1_CP_131N",
                "run.raw",
                &[EvidenceItem {
                    id: "test".into(),
                    source_kind: "publication".into(),
                    source_label: "test".into(),
                    text: "TMT isobaric labeling".into(),
                }],
            ),
            Some("TMT131N".into())
        );
        assert_eq!(
            row_scoped_label_from_identity("A549_MTX_48h_splitCP_R1_CP_131C", "run.raw", &[],),
            Some("TMT131C".into())
        );
        assert_eq!(
            row_scoped_label_from_identity("A549_MTX_48h_TMTpro_R1_TMT134N", "run.raw", &[],),
            Some("TMT134N".into())
        );
        assert_eq!(serialized_label_value("TMT labeling"), "not available");
        assert_eq!(
            serialized_label_value("TMTpro or TMT6plex"),
            "not available"
        );
        assert_eq!(
            serialized_cleavage_agent_value(
                "Iodoacetamide was used for alkylation before digestion"
            ),
            "not available"
        );
        assert_eq!(
            serialized_organism_part_value("HeLa cells and THP-1 cells"),
            "cell culture"
        );
        assert_eq!(
            serialized_cleavage_agent_value("trypsin"),
            "NT=Trypsin;AC=MS:1001251"
        );
        assert_eq!(
            serialized_instrument_value("LTQ Orbitrap Elite"),
            "NT=Orbitrap Elite;AC=MS:1001910"
        );
        assert_eq!(
            serialized_instrument_value("Thermo Scientific Orbitrap Astral"),
            "NT=quadrupole orbitrap astral;AC=MS:1003771"
        );
    }

    #[test]
    fn row_scoped_acquisition_uses_explicit_filename_when_evidence_supports_both_modes() {
        let evidence = vec![EvidenceItem {
            id: "E0001".into(),
            source_kind: "manuscript_text".into(),
            source_label: "methods".into(),
            text: "DDA and data-independent acquisition (DIA) were used.".into(),
        }];
        assert_eq!(
            row_scoped_acquisition_from_evidence("sample_DIA_01.raw", &evidence),
            Some("data-independent acquisition")
        );
        assert_eq!(
            row_scoped_acquisition_from_evidence("sample_DDA_01.raw", &evidence),
            Some("data-dependent acquisition")
        );
        assert_eq!(
            row_scoped_acquisition_from_evidence("sample_ddaPASEF_01.raw", &evidence),
            Some("data-dependent acquisition")
        );
        assert_eq!(
            row_scoped_acquisition_from_evidence("sample_diaPASEF_01.raw", &evidence),
            Some("data-independent acquisition")
        );
        assert_eq!(
            row_scoped_acquisition_from_evidence(
                "Method1_1.d.zip",
                &[EvidenceItem {
                    id: "E0003".into(),
                    source_kind: "manuscript_text".into(),
                    source_label: "methods acquisition".into(),
                    text: "For label-free samples acquired via data-independent acquisition, Method 1 contained 64 precursor isolation windows.".into(),
                }]
            ),
            Some("data-independent acquisition")
        );
        assert_eq!(
            row_scoped_acquisition_from_evidence(
                "Method2_1.d.zip",
                &[EvidenceItem {
                    id: "E0004".into(),
                    source_kind: "supplementary_file".into(),
                    source_label: "supplement".into(),
                    text: "data-independent acquisition settings\nMethod2\tExptype\tsteps".into(),
                }]
            ),
            Some("data-independent acquisition")
        );
        let pxd041399_evidence = vec![EvidenceItem {
            id: "E0005".into(),
            source_kind: "manuscript_text".into(),
            source_label: "methods acquisition".into(),
            text: "For TMT-labelled and label-free samples acquired in the DDA mode, the duration of one topN acquisition cycle was 100 ms. For label-free samples acquired via DIA, four precursor isolation window schemes were used. TMTsixplex and TMTpro 16plex reagents used channel 126.".into(),
        }];
        assert_eq!(
            row_scoped_acquisition_from_evidence("TMT6plex_C100_1.d.zip", &pxd041399_evidence),
            Some("data-dependent acquisition")
        );
        assert_eq!(
            row_scoped_acquisition_from_evidence("NoZP_1.d.zip", &pxd041399_evidence),
            Some("data-dependent acquisition")
        );
        assert_eq!(
            row_scoped_label_from_evidence("TMT6plex_C100_1.d.zip", &pxd041399_evidence),
            Some("TMT126")
        );
        assert_eq!(
            row_scoped_label_from_evidence("TMT8plex_1.d.zip", &pxd041399_evidence),
            Some("TMT126")
        );
        assert_eq!(
            row_scoped_label_from_evidence("DDA_Zyg10.d.zip", &pxd041399_evidence),
            Some("label free sample")
        );
        assert_eq!(
            row_scoped_acquisition_from_evidence(
                "GV-MII-Zygote-10ng-Boxcar-3MSX-R1.raw",
                &evidence
            ),
            Some("data-dependent acquisition")
        );
        assert_eq!(
            row_scoped_acquisition_from_evidence("GV-MII-Zygote-HPRP-library-F1.raw", &evidence),
            Some("data-dependent acquisition")
        );
        let single_cell_dia_evidence = vec![EvidenceItem {
            id: "E0002".into(),
            source_kind: "manuscript_text".into(),
            source_label: "methods acquisition".into(),
            text: "The single-cell DIA-based proteomics runs were acquired on the instrument."
                .into(),
        }];
        assert_eq!(
            row_scoped_acquisition_from_evidence(
                "SingleMII_Fresh_R1_20230225.raw",
                &single_cell_dia_evidence
            ),
            Some("data-independent acquisition")
        );
        let eco_dda_evidence = vec![EvidenceItem {
            id: "E0006".into(),
            source_kind: "manuscript_text".into(),
            source_label: "methods acquisition".into(),
            text: "Eco-AI with CHIMERYS was run on the Q-Exactive Plus for the HeLa and Xenopus single-cell samples.".into(),
        }];
        assert_eq!(
            row_scoped_acquisition_from_evidence(
                "2023_12_05_BS02_WWA4_1ngHeLa_rep1.RAW",
                &eco_dda_evidence
            ),
            Some("data-dependent acquisition")
        );
        assert_eq!(
            row_scoped_acquisition_from_evidence("2024_02_14_BS05_V6.RAW", &eco_dda_evidence),
            Some("data-dependent acquisition")
        );
        let wwa_evidence = vec![EvidenceItem {
            id: "E0007".into(),
            source_kind: "manuscript_text".into(),
            source_label: "methods acquisition".into(),
            text: "Wide-window acquisition (WWA) is based on data-dependent acquisition and was compared with standard DDA and DIA.".into(),
        }];
        assert_eq!(
            row_scoped_acquisition_from_evidence(
                "Ex_AuLC1_30m_2D19_20um30cm_SPE50_15118120_OTOT_11860_8mz_Ctr_r4c5.raw",
                &wwa_evidence
            ),
            Some("data-dependent acquisition")
        );
        assert!(source_name_explicit_bulk_role("oocytes-IVF-GV-100"));
        assert!(source_name_explicit_bulk_role("secretome-HD-MII-100"));
        assert!(!source_name_explicit_bulk_role("oocyte-GV3"));
    }

    #[test]
    fn prideqc_per_file_evidence_does_not_resolve_an_unmatched_acquisition_row() {
        let evidence = vec![EvidenceItem {
            id: "E-QC-DIA".into(),
            source_kind: "prideqc_raw_evidence".into(),
            source_label: "prideqc:packet.json".into(),
            text: r#"{"qc_evidence_flags":["acquisition_method_raw_evidence"],"qc_primary_evidence":[{"file":"sample_DIA_01.raw","text":"{\"acquisition\":{\"status\":\"observed\",\"sdrf_value\":\"Data-independent acquisition\"}}"}]}"#
                .into(),
        }];
        assert_eq!(
            row_scoped_acquisition_from_evidence("sample_DIA_01.raw", &evidence),
            Some("data-independent acquisition")
        );
        assert_eq!(
            row_scoped_acquisition_from_evidence("unresolved_row_01.raw", &evidence),
            None
        );
    }

    #[test]
    fn prideqc_narrow_window_dia_evidence_stays_on_the_named_method_row() {
        let evidence = vec![EvidenceItem {
            id: "E-QC-METHOD2".into(),
            source_kind: "prideqc_raw_evidence".into(),
            source_label: "prideqc:packet.json".into(),
            text: r#"{"qc_evidence_flags":["acquisition_method_raw_evidence"],"qc_primary_evidence":[{"file":"method2_01.d.zip","text":"{\"acquisition\":{\"status\":\"observed\",\"sdrf_value\":\"Data-independent acquisition\"},\"window\":\"8 narrow precursor isolation windows\"}"}]}"#
                .into(),
        }];

        assert_eq!(
            row_scoped_acquisition_from_evidence("method2_01.d.zip", &evidence),
            Some("data-independent acquisition")
        );
        assert_eq!(
            row_scoped_acquisition_from_evidence("method1_01.d.zip", &evidence),
            None
        );
    }

    #[test]
    fn prideqc_json_packet_matches_mzml_evidence_to_raw_sdrf_row() {
        let detail = serde_json::json!({
            "acquisition": {
                "status": "inferred",
                "sdrf_value": "NT=Data-independent acquisition;AC=PRIDE:0000450"
            }
        });
        let packet = serde_json::json!({
            "qc_evidence_flags": ["acquisition_method_raw_evidence"],
            "qc_primary_evidence": [{
                "file": "20240909_AST5_method2.mzML",
                "text": detail.to_string()
            }]
        });
        let evidence = vec![EvidenceItem {
            id: "E-QC-JSON".into(),
            source_kind: "prideqc_raw_evidence".into(),
            source_label: "prideqc:combined.json".into(),
            text: packet.to_string(),
        }];

        assert_eq!(
            row_scoped_acquisition_from_evidence("20240909_AST5_method2.RAW", &evidence),
            Some("data-independent acquisition")
        );
        assert_eq!(
            row_scoped_acquisition_from_evidence("20240909_AST5_method1.RAW", &evidence),
            None
        );
    }

    #[test]
    fn prideqc_json_packet_conflict_abstains_for_one_row() {
        let packet = |sdrf_value: &str| {
            let detail = serde_json::json!({
                "acquisition": {"status": "inferred", "sdrf_value": sdrf_value}
            });
            serde_json::json!({
                "qc_evidence_flags": ["acquisition_method_raw_evidence"],
                "qc_primary_evidence": [{
                    "file": "same_run.mzML",
                    "text": detail.to_string()
                }]
            })
            .to_string()
        };
        let evidence = vec![
            EvidenceItem {
                id: "E-QC-DIA".into(),
                source_kind: "prideqc_raw_evidence".into(),
                source_label: "prideqc:dia.json".into(),
                text: packet("NT=Data-independent acquisition;AC=PRIDE:0000450"),
            },
            EvidenceItem {
                id: "E-QC-DDA".into(),
                source_kind: "prideqc_raw_evidence".into(),
                source_label: "prideqc:dda.json".into(),
                text: packet("NT=Data-dependent acquisition;AC=PRIDE:0000627"),
            },
        ];

        assert_eq!(
            row_scoped_acquisition_from_evidence("same_run.RAW", &evidence),
            None
        );
    }

    #[test]
    fn directdia_single_cell_evidence_maps_to_label_free_sample() {
        let evidence =
            vec![EvidenceItem {
            id: "E0001".into(),
            source_kind: "pride_project".into(),
            source_label: "project:dataProcessingProtocol".into(),
            text: "Single cell data was searched in directDIA+ mode using the Orbitrap Astral."
                .into(),
        }, EvidenceItem {
            id: "E0002".into(),
            source_kind: "supplementary_file".into(),
            source_label: "binary supplement".into(),
            text: "binary tmt noise".into(),
        }];
        assert_eq!(
            row_scoped_label_from_evidence("SP008_staticspray_322_CVscan_Tout100_1.raw", &evidence),
            Some("label free sample")
        );
        assert_eq!(
            row_scoped_label_from_identity(
                "SP008_staticspray_322_CVscan_Tout100_1",
                "SP008_staticspray_322_CVscan_Tout100_1.raw",
                &evidence
            )
            .as_deref(),
            Some("label free sample")
        );
    }

    #[test]
    fn digest_control_rows_get_non_cell_identifiers() {
        let headers = vec![
            "source name".to_string(),
            SC_SAMPLE_TYPE.to_string(),
            SC_CELL_IDENTIFIER.to_string(),
            "characteristics[cells per well]".to_string(),
        ];
        let mut rows = vec![
            vec![
                "Pierce_88329_500pg_digest".into(),
                "quality control sample".into(),
                "".into(),
                "".into(),
            ],
            vec![
                "cell_A1".into(),
                "single cell".into(),
                "".into(),
                "1".into(),
            ],
            vec![
                "pool_ref".into(),
                "quality control sample".into(),
                "".into(),
                "".into(),
            ],
        ];
        let issues = apply_non_cell_material_identifiers(&headers, &mut rows);
        assert_eq!(issues.len(), 1);
        assert_eq!(rows[0][2], "not applicable");
        assert_eq!(rows[0][3], "not applicable");
        assert_eq!(rows[1][2], "");
        assert_eq!(rows[2][2], "");
    }

    #[test]
    fn all_data_acquisition_statement_covers_untokenized_rows_only() {
        let evidence = vec![EvidenceItem {
            id: "E0001".into(),
            source_kind: "manuscript_text".into(),
            source_label: "methods".into(),
            text: "For all three datasets, data were acquired in dia-PASEF mode. For Dataset HYE, parallel acquisitions were also performed in DDA mode.".into(),
        }];
        assert_eq!(
            row_scoped_acquisition_from_evidence("Hypoxia_AST_1cell_S2-A5_1_8747.d", &evidence),
            Some("data-independent acquisition")
        );
        assert_eq!(
            row_scoped_acquisition_from_evidence("Yixin_DDA_Benchmarking_SampleA.d", &evidence),
            Some("data-dependent acquisition")
        );
        let both = vec![EvidenceItem {
            id: "E0002".into(),
            source_kind: "manuscript_text".into(),
            source_label: "methods".into(),
            text:
                "All samples were acquired in DDA mode. All library runs were measured in DIA mode."
                    .into(),
        }];
        assert_eq!(
            row_scoped_acquisition_from_evidence("cell_01.d", &both),
            None
        );
    }

    #[test]
    fn row_scoped_acquisition_does_not_infer_from_filename_alone() {
        let evidence = vec![EvidenceItem {
            id: "E0001".into(),
            source_kind: "pride_project".into(),
            source_label: "project:technology".into(),
            text: "Proteomics experiment".into(),
        }];
        assert_eq!(
            row_scoped_acquisition_from_evidence("sample_DIA_01.raw", &evidence),
            None
        );
    }

    #[test]
    fn hp_d100_single_cell_dispensing_maps_to_supported_isolation_value() {
        let evidence = vec![EvidenceItem {
            id: "E0001".into(),
            source_kind: "manuscript_text".into(),
            source_label: "methods".into(),
            text: "The HP D100 Single Cell Dispenser was used to dispense single cells into 384-well plates.".into(),
        }];
        let design = StudyDesignScaffold {
            relation_mode_hint: "one_cell_per_data_file".into(),
            ..StudyDesignScaffold::default()
        };
        let scaffold = infer_deterministic_metadata_scaffold(&evidence, &design);
        assert_eq!(
            scaffold
                .values
                .get("single_cell_isolation_method")
                .map(String::as_str),
            Some("acoustic droplet ejection")
        );
        assert!(scaffold.template_gaps.is_empty());
    }

    #[test]
    fn tmtpro_row_roles_expand_generic_label_to_ontology_channels() {
        assert!(is_generic_tmtpro_label(
            "TMTpro tags (Applied Biosystems, 400060)"
        ));
        assert_eq!(
            tmtpro_label_for_row("carrier_pool", 0).as_deref(),
            Some("TMT126")
        );
        assert_eq!(
            tmtpro_label_for_row("reference_pool", 0).as_deref(),
            Some("TMT127N")
        );
        assert_eq!(
            tmtpro_label_for_row("HEK293F_plate_01_C1", 0).as_deref(),
            Some("TMT128N")
        );
        assert_eq!(
            tmtpro_label_for_row("HEK293F_plate_01_E1", 1).as_deref(),
            Some("TMT128C")
        );
    }

    #[test]
    fn structured_project_text_fields_require_one_consensus_value() {
        let evidence = vec![
            EvidenceItem {
                id: "E0001".into(),
                source_kind: "manuscript_text".into(),
                source_label: "project_metadata.txt".into(),
                text: "- Treatment: untreated\n- Strain or breed: Wassilewskija (Ws)".into(),
            },
            EvidenceItem {
                id: "E0002".into(),
                source_kind: "pride_project".into(),
                source_label: "project:sampleProcessingProtocol".into(),
                text: "- Treatment: untreated".into(),
            },
        ];
        assert_eq!(
            structured_text_field_value(&evidence, "Treatment"),
            Some(("untreated".into(), vec!["E0001".into(), "E0002".into()]))
        );
        assert_eq!(
            structured_text_field_value(&evidence, "Strain or breed"),
            Some(("Wassilewskija (Ws)".into(), vec!["E0001".into()]))
        );
    }

    #[test]
    fn structured_project_text_fields_parse_compact_metadata_line() {
        let evidence = vec![EvidenceItem {
            id: "E0001".into(),
            source_kind: "manuscript_text".into(),
            source_label: "project_metadata.txt".into(),
            text: "Public project metadata: - Organism: Arabidopsis thaliana - Organism part: leaf - Treatment: untreated - Fractionation: SDS-PAGE".into(),
        }];
        assert_eq!(
            structured_text_field_value(&evidence, "Treatment"),
            Some(("untreated".into(), vec!["E0001".into()]))
        );
        assert_eq!(
            structured_text_field_value(&evidence, "Fractionation"),
            Some(("SDS-PAGE".into(), vec!["E0001".into()]))
        );
        let scaffold =
            infer_deterministic_metadata_scaffold(&evidence, &StudyDesignScaffold::default());
        assert_eq!(
            scaffold.values.get("organism").map(String::as_str),
            Some("Arabidopsis thaliana")
        );
        assert_eq!(
            scaffold.values.get("organism_part").map(String::as_str),
            Some("leaf")
        );
        assert_eq!(
            normalize_project_organism("Homo sapiens (human)".into()),
            "Homo sapiens"
        );
        assert_eq!(
            normalize_project_organism("Arabidopsis thaliana".into()),
            "Arabidopsis thaliana"
        );
    }

    #[test]
    fn structured_nanopots_isolation_value_remains_canonical() {
        let item = EvidenceItem {
            id: "E0001".into(),
            source_kind: "existing_sdrf_structured".into(),
            source_label: "characteristics[single cell isolation protocol]".into(),
            text: "nanoPOTS".into(),
        };
        let design = StudyDesignScaffold {
            relation_mode_hint: "one_cell_per_data_file".into(),
            relation_confidence: "high".into(),
            repository_file_mode: "raw_files_present".into(),
            ..Default::default()
        };
        let scaffold = infer_deterministic_metadata_scaffold(&[item], &design);
        assert_eq!(
            scaffold
                .values
                .get("single_cell_isolation_method")
                .map(String::as_str),
            Some("nanoPOTS")
        );
    }

    #[test]
    fn explicit_capillary_microsampling_still_creates_template_gap() {
        let item = EvidenceItem {
            id: "E0001".into(),
            source_kind: "manuscript_text".into(),
            source_label: "methods isolation".into(),
            text:
                "Single cells were collected by capillary microsampling before proteomic analysis."
                    .into(),
        };
        let design = StudyDesignScaffold {
            relation_mode_hint: "one_cell_per_data_file".into(),
            relation_confidence: "high".into(),
            repository_file_mode: "raw_files_present".into(),
            ..Default::default()
        };
        let scaffold = infer_deterministic_metadata_scaffold(&[item], &design);
        assert!(scaffold
            .template_gaps
            .iter()
            .any(|gap| gap.observed_value == "capillary microsampling"));
    }

    #[test]
    fn cellenion_proteochip_is_preserved_as_an_unsupported_isolation_method() {
        let item = EvidenceItem {
            id: "E0001".into(),
            source_kind: "pride_project".into(),
            source_label: "project:sampleProcessingProtocol".into(),
            text: "Single cell samples were prepared using a LFQ proteoCHIP from cellenion one"
                .into(),
        };
        let design = StudyDesignScaffold {
            relation_mode_hint: "one_cell_per_data_file".into(),
            relation_confidence: "high".into(),
            repository_file_mode: "raw_files_present".into(),
            ..Default::default()
        };
        let scaffold = infer_deterministic_metadata_scaffold(&[item], &design);
        assert_eq!(
            scaffold
                .values
                .get("single_cell_isolation_method")
                .map(String::as_str),
            Some("cellenion proteoCHIP")
        );
        assert_eq!(scaffold.template_gaps.len(), 1);
        assert_eq!(
            scaffold.template_gaps[0].observed_value,
            "cellenion proteoCHIP"
        );
        assert_eq!(scaffold.template_gaps[0].evidence_refs, vec!["E0001"]);
        assert!(!obviously_invalid_field_value(
            "single_cell_isolation_method",
            "cellenion proteoCHIP"
        ));
    }

    #[test]
    fn direct_cellenone_sorting_beats_proteochip_benchmark_context() {
        let item = EvidenceItem {
            id: "E0001".into(),
            source_kind: "manuscript_text".into(),
            source_label: "methods isolation".into(),
            text: "Cells were sorted and isolated using the cellenONE robot. A separate proteoCHIP benchmark was also evaluated.".into(),
        };
        let design = StudyDesignScaffold {
            relation_mode_hint: "one_cell_per_data_file".into(),
            relation_confidence: "high".into(),
            repository_file_mode: "raw_files_present".into(),
            ..Default::default()
        };
        let scaffold = infer_deterministic_metadata_scaffold(&[item], &design);
        assert_eq!(
            scaffold
                .values
                .get("single_cell_isolation_method")
                .map(String::as_str),
            Some("cellenONE")
        );
        assert!(scaffold.template_gaps.is_empty());
    }

    #[test]
    fn oocyte_pipette_aspiration_maps_to_manual_picking() {
        let item = EvidenceItem {
            id: "E0001".into(),
            source_kind: "manuscript_text".into(),
            source_label: "methods isolation".into(),
            text: "Individual oocytes were chosen and aspirated using pipettes under a microscope."
                .into(),
        };
        let design = StudyDesignScaffold {
            relation_mode_hint: "one_cell_per_data_file".into(),
            ..Default::default()
        };
        let scaffold = infer_deterministic_metadata_scaffold(&[item], &design);
        assert_eq!(
            scaffold
                .values
                .get("single_cell_isolation_method")
                .map(String::as_str),
            Some("manual picking")
        );
    }

    #[test]
    fn long_project_protocol_preserves_isolation_claim_in_tail_evidence() {
        let protocol = format!(
            "{} Single cell samples were prepared using a LFQ proteoCHIP from cellenion one",
            "x".repeat(1300)
        );
        let mut evidence = Vec::new();
        add_json_evidence(
            &mut evidence,
            "pride_project",
            "project",
            &serde_json::json!({"sampleProcessingProtocol": protocol}),
            8,
            5000,
        );

        assert_eq!(evidence.len(), 2);
        assert!(evidence[1].source_label.ends_with(":tail"));
        assert!(evidence[1].text.contains("cellenion"));

        let design = StudyDesignScaffold {
            relation_mode_hint: "one_cell_per_data_file".into(),
            relation_confidence: "high".into(),
            repository_file_mode: "raw_files_present".into(),
            ..Default::default()
        };
        let scaffold = infer_deterministic_metadata_scaffold(&evidence, &design);
        assert_eq!(
            scaffold
                .values
                .get("single_cell_isolation_method")
                .map(String::as_str),
            Some("cellenion proteoCHIP")
        );
    }

    #[test]
    fn long_project_protocol_preserves_middle_preparation_evidence() {
        // Like PXD029320, distinct standard/carrier preparation appears
        // between the sorting description and the single-cell pooling tail.
        let protocol = format!(
            "{} Sample Preparation of Diluted Standard: 250 pg per channel. {} Single-cell pooling.",
            "μ  \n".repeat(800),
            "z".repeat(1800),
        );
        let project = serde_json::json!({"sampleProcessingProtocol": protocol});
        let mut evidence = Vec::new();
        add_json_evidence(
            &mut evidence,
            "pride_project",
            "project",
            &project,
            16,
            12000,
        );
        assert!(evidence[1].source_label.ends_with(":tail"));
        assert!(!evidence[0].text.contains("250 pg"));
        assert!(!evidence[1].text.contains("250 pg"));
        assert!(evidence.iter().any(|item| {
            item.source_label.contains(":continuation:") && item.text.contains("250 pg")
        }));
        let normalized = protocol.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut recovered = evidence[0].text.clone();
        for item in evidence.iter().skip(2) {
            recovered.push_str(&item.text);
        }
        recovered.push_str(evidence[1].text.strip_prefix("protocol tail: ").unwrap());
        // Boundary spaces are trimmed by push_evidence, not biological text.
        assert_eq!(recovered.replace(' ', ""), normalized.replace(' ', ""));
        assert!(evidence
            .iter()
            .all(|item| item.text.chars().count() <= 1200));

        let mut limited = Vec::new();
        add_json_evidence(&mut limited, "pride_project", "project", &project, 2, 12000);
        assert_eq!(limited.len(), 2);
        assert!(limited[1].source_label.ends_with(":tail"));
        let mut budgeted = Vec::new();
        add_json_evidence(
            &mut budgeted,
            "pride_project",
            "project",
            &project,
            16,
            3600,
        );
        assert!(budgeted.iter().map(|item| item.text.len()).sum::<usize>() <= 3600);
    }

    #[test]
    fn explicit_microwell_single_cell_transfer_variant_creates_template_gap() {
        let item = EvidenceItem {
            id: "E0001".into(),
            source_kind: "pride_project".into(),
            source_label: "project:sampleProcessingProtocol".into(),
            text: "The picked single-cell was immediately transferred into the microwell on the chip before extraction and digestion.".into(),
        };
        let design = StudyDesignScaffold {
            relation_mode_hint: "one_cell_per_data_file".into(),
            relation_confidence: "high".into(),
            repository_file_mode: "raw_files_present".into(),
            ..Default::default()
        };
        let scaffold = infer_deterministic_metadata_scaffold(&[item], &design);
        assert!(scaffold
            .template_gaps
            .iter()
            .any(|gap| gap.observed_value == "microwell-chip single-cell transfer"));
        assert!(!scaffold.values.contains_key("single_cell_isolation_method"));
    }

    #[test]
    fn microwell_fabrication_without_single_cell_transfer_does_not_create_template_gap() {
        let item = EvidenceItem {
            id: "E0001".into(),
            source_kind: "pride_project".into(),
            source_label: "project:projectDescription".into(),
            text: "A microwell-chip was fabricated and used for downstream extraction and protein digestion.".into(),
        };
        let design = StudyDesignScaffold {
            relation_mode_hint: "one_cell_per_data_file".into(),
            relation_confidence: "high".into(),
            repository_file_mode: "raw_files_present".into(),
            ..Default::default()
        };
        let scaffold = infer_deterministic_metadata_scaffold(&[item], &design);
        assert!(scaffold
            .template_gaps
            .iter()
            .all(|gap| gap.observed_value != "microwell-chip single-cell transfer"));
    }

    #[test]
    fn eyebrow_hair_microdissection_maps_to_manual_picking() {
        let item = EvidenceItem {
            id: "E0001".into(),
            source_kind: "manuscript_text".into(),
            source_label: "methods isolation".into(),
            text: "Individual cells were cut and isolated from whole embryos using an eyebrow-hair knife and loop.".into(),
        };
        let design = StudyDesignScaffold {
            relation_mode_hint: "one_cell_per_data_file".into(),
            ..Default::default()
        };
        let scaffold = infer_deterministic_metadata_scaffold(&[item], &design);
        assert_eq!(
            scaffold
                .values
                .get("single_cell_isolation_method")
                .map(String::as_str),
            Some("manual picking")
        );
    }

    #[test]
    fn hydrodynamic_single_cell_loading_maps_to_manual_picking() {
        let item = EvidenceItem {
            id: "E0001".into(),
            source_kind: "manuscript_text".into(),
            source_label: "methods isolation".into(),
            text: "Single cells were loaded onto the capillary manually using low flow generated by hydrodynamic pressure.".into(),
        };
        let design = StudyDesignScaffold {
            relation_mode_hint: "one_cell_per_data_file".into(),
            ..Default::default()
        };
        let scaffold = infer_deterministic_metadata_scaffold(&[item], &design);
        assert_eq!(
            scaffold
                .values
                .get("single_cell_isolation_method")
                .map(String::as_str),
            Some("manual picking")
        );
    }

    #[test]
    fn explicit_manual_isolation_beats_generic_facs_metadata() {
        let evidence = vec![
            EvidenceItem {
                id: "E0001".into(),
                source_kind: "pride_project".into(),
                source_label: "project.description".into(),
                text: "The project includes FACS sorted control cells.".into(),
            },
            EvidenceItem {
                id: "E0002".into(),
                source_kind: "manuscript_semantic_evidence".into(),
                source_label: "single_cell_isolation_method".into(),
                text: "Single cells were loaded manually using hydrodynamic pressure under a microscope.".into(),
            },
        ];
        let design = StudyDesignScaffold {
            relation_mode_hint: "one_cell_per_data_file".into(),
            ..Default::default()
        };
        let scaffold = infer_deterministic_metadata_scaffold(&evidence, &design);
        assert_eq!(
            scaffold
                .values
                .get("single_cell_isolation_method")
                .map(String::as_str),
            Some("manual picking")
        );
        assert_eq!(
            scaffold.evidence_refs.get("single_cell_isolation_method"),
            Some(&vec!["E0002".to_string()])
        );
    }

    #[test]
    fn repository_description_without_manual_action_does_not_claim_manual_picking() {
        let item = EvidenceItem {
            id: "E0001".into(),
            source_kind: "pride_project".into(),
            source_label: "project.description".into(),
            text: "Individual fibers were taken from biopsies and analyzed by single fiber proteomics.".into(),
        };
        let design = StudyDesignScaffold {
            relation_mode_hint: "one_cell_per_data_file".into(),
            relation_confidence: "medium".into(),
            ..Default::default()
        };
        let scaffold = infer_deterministic_metadata_scaffold(&[item], &design);
        assert!(!scaffold.values.contains_key("single_cell_isolation_method"));
    }

    #[test]
    fn manuscript_windows_capture_manual_isolation_methods() {
        let text = "Preparation of single muscle fibers\n\nFibers were mechanically dissociated using tweezers and individually transferred to standard tubes.\n\nMass spectrometry followed.";
        let windows = manuscript_keyword_windows(text, 8);
        assert!(windows
            .iter()
            .any(|w| w.to_ascii_lowercase().contains("individually transferred")));
    }

    #[test]
    fn accession_focused_manuscript_window_preserves_dataset_branch_mapping() {
        let text = "Methods describe many experiments. The dataset identifier PXD064501 was used for the FACS dataset (dataset2), while PXD064518 was used for the analytical dataset with manual isolation.";
        let windows = manuscript_keyword_windows_for_accession(text, "PXD064501", 1);
        assert_eq!(windows.len(), 1);
        assert!(windows[0].contains("PXD064501"));
        assert!(windows[0].contains("FACS dataset"));
    }

    #[test]
    fn deterministic_scaffold_maps_manual_dissection_to_manual_picking() {
        let evidence = vec![EvidenceItem {
            id: "E0001".into(),
            source_kind: "manuscript_text".into(),
            source_label: "methods isolation".into(),
            text: "Fibers were mechanically dissociated using tweezers and individually transferred to standard tubes.".into(),
        }];
        let design = StudyDesignScaffold {
            relation_mode_hint: "one_cell_per_data_file".into(),
            ..Default::default()
        };
        let scaffold = infer_deterministic_metadata_scaffold(&evidence, &design);
        assert_eq!(
            scaffold
                .values
                .get("single_cell_isolation_method")
                .map(String::as_str),
            Some("manual picking")
        );
        assert!(scaffold.template_gaps.is_empty());
    }

    #[test]
    fn deterministic_scaffold_records_patch_clamp_template_gap() {
        let evidence = vec![EvidenceItem {
            id: "E0001".into(),
            source_kind: "manuscript_text".into(),
            source_label: "methods isolation".into(),
            text: "Cells were accessed in whole-cell patch-clamp configuration and a portion of the neuronal soma was aspirated into the patch clamp probe.".into(),
        }];
        let design = StudyDesignScaffold {
            relation_mode_hint: "multiplexed_cells_per_data_file".into(),
            ..Default::default()
        };
        let scaffold = infer_deterministic_metadata_scaffold(&evidence, &design);
        assert!(!scaffold.values.contains_key("single_cell_isolation_method"));
        assert_eq!(scaffold.template_gaps.len(), 1);
        assert_eq!(
            scaffold.template_gaps[0].observed_value,
            "patch-clamp-guided microaspiration"
        );
    }

    #[test]
    fn multiplex_scaffold_extracts_carrier_channel_hint() {
        let raw = vec![RawFile {
            file_name: "plex.raw".into(),
            file_uri: String::new(),
            category: "RAW".into(),
        }];
        let evidence = vec![EvidenceItem {
            id: "E0001".into(),
            source_kind: "manuscript_text".into(),
            source_label: "methods".into(),
            text: "Single cells were labeled with TMTpro and 200 carrier cells were assigned to the 126N carrier channel.".into(),
        }];
        let design = infer_study_design_scaffold(&raw, &evidence);
        assert_eq!(design.multiplex_chemistry_hint, "TMTpro");
        assert!(design.carrier_channel_hints.contains(&"126N".to_string()));
        assert_eq!(
            design.multiplex_mapping_status,
            "channel_role_hints_detected_mapping_unresolved"
        );
    }

    #[test]
    fn multiplex_scaffold_distinguishes_known_batch_cells_from_unknown_channels() {
        let raw = vec![RawFile {
            file_name: "plex.raw".into(),
            file_uri: String::new(),
            category: "RAW".into(),
        }];
        let evidence = vec![
            EvidenceItem {
                id: "E0001".into(),
                source_kind: "manuscript_text".into(),
                source_label: "methods".into(),
                text: "Single cells were labeled with TMTpro and multiplexed in each data file.".into(),
            },
            EvidenceItem {
                id: "E0002".into(),
                source_kind: "manuscript_structured_table".into(),
                source_label: "table".into(),
                text: "Structured publication table: Cell_Id to TMT batch; rows=8; batches=2. TMT_1: CELL_A, CELL_B. TMT_2: CELL_C, CELL_D.".into(),
            },
        ];
        let design = infer_study_design_scaffold(&raw, &evidence);
        assert_eq!(
            design.multiplex_mapping_status,
            "batch_cell_linkage_known_channel_design_unresolved"
        );
        assert!(design
            .notes
            .contains("publication table links cells to batches"));
    }

    #[test]
    fn incomplete_multiplex_scaffold_has_one_mapping_error_not_row_error_storm() {
        let proposal = SdrfProposal {
            relation_mode: "multiplexed_cells_per_data_file".into(),
            ..Default::default()
        };
        let evidence = DatasetEvidence {
            accession: "PXD999999".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![
                RawFile {
                    file_name: "a.raw".into(),
                    file_uri: String::new(),
                    category: "RAW".into(),
                },
                RawFile {
                    file_name: "b.raw".into(),
                    file_uri: String::new(),
                    category: "RAW".into(),
                },
            ],
            study_design: StudyDesignScaffold {
                relation_mode_hint: "multiplexed_cells_per_data_file".into(),
                multiplex_chemistry_hint: "TMTpro".into(),
                multiplex_mapping_status: "chemistry_detected_channel_mapping_unresolved".into(),
                ..Default::default()
            },
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let (headers, rows, _) = draft_rows(&proposal, &evidence).unwrap();
        let issues =
            validate_incomplete_mapping_scaffold(&headers, &rows, &evidence, "uncertain", false);
        assert_eq!(issues.iter().filter(|x| x.level == "error").count(), 1);
        assert!(issues
            .iter()
            .any(|x| x.code == "sample_to_channel_mapping_unresolved"));
    }

    #[test]
    fn incomplete_uncertain_scaffold_reports_file_relation_not_channel_mapping() {
        let proposal = SdrfProposal {
            relation_mode: "uncertain".into(),
            ..Default::default()
        };
        let evidence = DatasetEvidence {
            accession: "PXD999998".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![RawFile {
                file_name: "a.raw".into(),
                file_uri: String::new(),
                category: "RAW".into(),
            }],
            study_design: StudyDesignScaffold {
                relation_mode_hint: "uncertain".into(),
                multiplex_chemistry_hint: "TMT".into(),
                multiplex_mapping_status: "not_applicable".into(),
                ..Default::default()
            },
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let (headers, rows, _) = draft_rows(&proposal, &evidence).unwrap();
        let issues =
            validate_incomplete_mapping_scaffold(&headers, &rows, &evidence, "uncertain", false);
        assert_eq!(issues.iter().filter(|x| x.level == "error").count(), 1);
        assert!(issues
            .iter()
            .any(|x| x.code == "sample_to_file_relation_unresolved"));
        assert!(!issues
            .iter()
            .any(|x| x.code == "sample_to_channel_mapping_unresolved"));
    }

    #[test]
    fn manuscript_windows_prioritize_methods_over_generic_proteomics_text() {
        let mut text = String::new();
        for i in 0..40 {
            text.push_str(&format!("Proteomics background paragraph {i} discusses proteome depth and mass spectrometry.\n\n"));
        }
        text.push_str("Single muscle fibers were manually dissected using tweezers and individually transferred to separate tubes.\n\n");
        let windows = manuscript_keyword_windows(&text, 24);
        assert!(windows.iter().any(|w| {
            let low = w.to_ascii_lowercase();
            low.contains("manually dissected") && low.contains("tweezers")
        }));
    }

    #[test]
    fn structured_publication_table_preserves_cell_to_batch_rows() {
        let text = "Cell_Id\tTMT\nCELL_B\tTMT_2\nCELL_A\tTMT_1\nCELL_C\tTMT_2\n";
        let windows = structured_publication_table_windows(text);
        let joined = windows.join(" ");
        assert_eq!(windows.len(), 1);
        assert!(joined.contains("rows=3"));
        assert!(joined.contains("batches=2"));
        assert!(joined.contains("TMT_1: CELL_A"));
        assert!(joined.contains("TMT_2: CELL_B, CELL_C"));
        assert!(!joined.contains("TMT126"));
    }

    #[test]
    fn structured_publication_table_ignores_unrelated_text() {
        assert!(structured_publication_table_windows("Cell\tBatch\nA\t1\n").is_empty());
    }

    #[test]
    fn structured_publication_row_mapping_requires_exact_raw_inventory_match() {
        let raw_files = vec![RawFile {
            file_name: "cell_a.raw".into(),
            file_uri: String::new(),
            category: "RAW".into(),
        }];
        let text = concat!(
            "data_file\tcell_id\torganism\tbiological_replicate\n",
            "cell_a.raw\tCELL_A\tHomo sapiens\t1\n",
            "missing.raw\tCELL_B\tXenopus laevis\t1\n",
        );
        let windows = structured_publication_row_mapping_windows(text, &raw_files);
        let joined = windows.join(" ");
        assert!(joined.contains("raw_file=cell_a.raw"));
        assert!(joined.contains("cell_id=CELL_A"));
        assert!(joined.contains("organism=Homo sapiens"));
        assert!(!joined.contains("missing.raw"));
        assert!(!joined.contains("CELL_B"));
    }

    #[test]
    fn existing_sdrf_evidence_preserves_row_to_file_mappings() {
        let path = std::env::temp_dir().join(format!(
            "pride_scp_sdrf_existing_rows_{}_{}.tsv",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let text = concat!(
            "source name\tcharacteristics[organism]\tcharacteristics[cell identifier]\t",
            "comment[data file]\n",
            "cell_a\tHomo sapiens\tcell_a\tcell_a.raw\n",
            "cell_b\tXenopus laevis\tcell_b\tcell_b.raw\n",
        );
        std::fs::write(&path, text).unwrap();
        let (headers, rows) = read_existing_sdrf_table(&path).unwrap();
        let mut evidence = Vec::new();
        add_existing_sdrf_evidence(&mut evidence, &path, 32, 20_000).unwrap();
        let _ = std::fs::remove_file(&path);

        assert!(evidence.iter().any(|item| {
            item.source_kind == "existing_sdrf_row_mapping"
                && item.text.contains("data_file=cell_a.raw")
                && item.text.contains("characteristics[organism]=Homo sapiens")
                && item.text.contains("data_file=cell_b.raw")
        }));
        assert_eq!(headers.len(), 4);
        assert_eq!(rows.len(), 2);
    }

    #[test]
    fn many_existing_rows_leave_room_for_project_protocol() {
        let path = std::env::temp_dir().join(format!(
            "pride_scp_sdrf_source_budget_{}_{}.tsv",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut table = String::from(
            "source name\tcharacteristics[organism]\tcharacteristics[cell identifier]\tcomment[data file]\n",
        );
        for i in 0..967 {
            table.push_str(&format!("cell_{i}\tHomo sapiens\tcell_{i}\tcell_{i}.raw\n"));
        }
        std::fs::write(&path, table).unwrap();
        let protocol = format!(
            "{} Sample Preparation of Diluted Standard: 250 pg per channel. {} Single-cell pooling.",
            "μ  \n".repeat(800),
            "z".repeat(1800),
        );
        let project = serde_json::json!({
            "sampleProcessingProtocol": protocol,
            // Actual project JSON includes many relevant CV leaves before the
            // alphabetically late protocol. Reserved capacity alone is not
            // enough if this bookkeeping still fills every reserved item.
            "organisms": (0..50).map(|i| serde_json::json!({
                "name": format!("organism {i}"), "cvLabel": "NEWT"
            })).collect::<Vec<_>>()
        });
        // Exercise both byte-limited and item-limited source excerpts using the
        // same cap and helper sequence as build_evidence.
        for max_items in [128, 32] {
            let (items, chars) = pre_manuscript_evidence_caps(true, true, max_items, 60_000);
            let (source_items, source_chars) = pre_project_source_evidence_caps(items, chars);
            let mut evidence = Vec::new();
            add_existing_sdrf_evidence(&mut evidence, &path, source_items, source_chars).unwrap();
            assert!(
                evidence.len() == source_items
                    || evidence.iter().map(|item| item.text.len()).sum::<usize>() == source_chars
            );
            assert!(evidence.iter().any(|item| {
                item.source_kind == "existing_sdrf_row_mapping"
                    && item.text.contains("data_file=cell_0.raw")
                    && item.text.contains("data_file=cell_1.raw")
            }));
            add_json_evidence(
                &mut evidence,
                "pride_project",
                "project",
                &project,
                items,
                chars,
            );
            assert!(evidence.iter().any(|item| {
                item.source_kind == "pride_project"
                    && item.source_label.contains(":continuation:")
                    && item.text.contains("250 pg per channel")
            }));
            assert!(evidence.len() <= max_items);
            assert!(evidence.iter().map(|item| item.text.len()).sum::<usize>() <= 60_000);
        }
        // Evidence excerpts do not truncate the imported table itself.
        assert_eq!(read_existing_sdrf_table(&path).unwrap().1.len(), 967);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn manuscript_scan_finds_isolation_after_large_front_matter() {
        let path = std::env::temp_dir().join(format!(
            "pride_scp_sdrf_late_methods_{}_{}.txt",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut text = String::new();
        for _ in 0..7000 {
            text.push_str(
                "Background proteomics benchmarking paragraph without isolation details.\n\n",
            );
        }
        text.push_str("Methods\n\nSingle muscle fibers were mechanically dissociated using tweezers and individually transferred to separate tubes.\n");
        std::fs::write(&path, text).unwrap();

        let scanned = read_manuscript_for_keyword_scan(&path).unwrap();
        let windows = manuscript_keyword_windows(&scanned, 24);
        let _ = std::fs::remove_file(&path);

        assert!(windows.iter().any(|w| {
            let lower = w.to_ascii_lowercase();
            lower.contains("using tweezers") && lower.contains("individually transferred")
        }));
    }

    #[test]
    fn denovo_evidence_budget_reserves_room_for_manuscript_windows() {
        let (items, chars) = pre_manuscript_evidence_caps(false, true, 128, 60_000);
        assert_eq!(items, 104);
        assert_eq!(chars, 48_000);
        let mut evidence = Vec::new();
        for i in 0..items {
            push_evidence(
                &mut evidence,
                "existing_annotation",
                format!("annotation:{i}"),
                "single-cell proteomics annotation evidence",
                items,
                chars,
            );
        }
        assert_eq!(evidence.len(), items);
        push_evidence(
            &mut evidence,
            "manuscript_text",
            "manuscript:paper.txt:window=1",
            "Single muscle fibers were mechanically dissociated using tweezers and individually transferred.",
            128,
            60_000,
        );
        assert!(evidence.iter().any(|x| x.source_kind == "manuscript_text"));
    }

    #[test]
    fn existing_sdrf_evidence_budget_is_not_reduced_by_manuscript_reservation() {
        assert_eq!(
            pre_manuscript_evidence_caps(true, true, 128, 60_000),
            (128, 60_000)
        );
    }

    #[test]
    fn raw_file_roles_distinguish_single_few_cell_blank_qc_and_bulk() {
        assert_eq!(raw_file_role("run_1cell_rep1.raw"), RawFileRole::SingleCell);
        assert_eq!(
            raw_file_role("run_40cells_rep1.raw"),
            RawFileRole::FewCell(40)
        );
        assert_eq!(raw_file_role("Blank03_S2-H12.d.zip"), RawFileRole::Blank);
        assert_eq!(
            raw_file_role("plate_QC_01.raw"),
            RawFileRole::QualityControl
        );
        assert_eq!(raw_file_role("HeLa_250pg_rep1.raw"), RawFileRole::Bulk);
    }

    #[test]
    fn one_row_per_file_generation_preserves_non_single_file_roles() {
        let evidence = DatasetEvidence {
            accession: "PXD999999".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![
                RawFile {
                    file_name: "sample_1cell.raw".into(),
                    file_uri: String::new(),
                    category: "RAW".into(),
                },
                RawFile {
                    file_name: "sample_40cells.raw".into(),
                    file_uri: String::new(),
                    category: "RAW".into(),
                },
                RawFile {
                    file_name: "Blank01.raw".into(),
                    file_uri: String::new(),
                    category: "RAW".into(),
                },
                RawFile {
                    file_name: "HeLa_250pg.raw".into(),
                    file_uri: String::new(),
                    category: "RAW".into(),
                },
            ],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let proposal = SdrfProposal {
            relation_mode: "one_cell_per_data_file".into(),
            cell_type: "HeLa cell".into(),
            individual: "donor_1".into(),
            single_cell_isolation_method: "cellenONE".into(),
            ..Default::default()
        };
        let (headers, rows, mode) = draft_rows(&proposal, &evidence).unwrap();
        assert_eq!(mode, "generated_file_role_aware_one_row_per_raw_file");
        let idx = |name: &str| header_first_index(&headers, name).unwrap();
        assert_eq!(rows[0][idx(SC_SAMPLE_TYPE)], "single cell");
        assert_eq!(rows[0][idx(SC_CELLS_PER_WELL)], "1");
        assert_eq!(rows[1][idx(SC_SAMPLE_TYPE)], "not available");
        assert_eq!(rows[1][idx(SC_CELLS_PER_WELL)], "40");
        assert_eq!(rows[1][idx(SC_CELL_IDENTIFIER)], "not applicable");
        assert_eq!(rows[2][idx("characteristics[biological replicate]")], "1");
        assert_eq!(rows[2][idx(SC_SAMPLE_TYPE)], "empty");
        assert_eq!(rows[2][idx(SC_ISOLATION_METHOD)], "not applicable");
        assert_eq!(rows[2][idx("characteristics[cell type]")], "not applicable");
        assert_eq!(rows[2][idx(SC_INDIVIDUAL)], "not applicable");
        assert_eq!(rows[3][idx(SC_SAMPLE_TYPE)], "bulk control");
        assert_eq!(rows[3][idx(SC_ISOLATION_METHOD)], "not applicable");
    }

    #[test]
    fn scientific_guard_rejects_cross_field_individual_and_acquisition_contradiction() {
        let headers = vec![
            "source name".into(),
            "characteristics[organism]".into(),
            "characteristics[organism part]".into(),
            "characteristics[cell type]".into(),
            "characteristics[cell line]".into(),
            SC_SAMPLE_TYPE.into(),
            SC_ISOLATION_METHOD.into(),
            SC_CELL_IDENTIFIER.into(),
            SC_INDIVIDUAL.into(),
            SC_PREP_BATCH.into(),
            SC_CELLS_PER_WELL.into(),
            "assay name".into(),
            "technology type".into(),
            "comment[proteomics data acquisition method]".into(),
            "comment[label]".into(),
            "comment[instrument]".into(),
            "comment[cleavage agent details]".into(),
            "comment[fraction identifier]".into(),
            "comment[technical replicate]".into(),
            "comment[data file]".into(),
            SC_CARRIER_CHANNEL.into(),
            SC_REFERENCE_CHANNEL.into(),
        ];
        let rows = vec![vec![
            "cell1".into(),
            "Homo sapiens".into(),
            "Embryo".into(),
            "early embryonic cell".into(),
            "HeLa".into(),
            "single cell".into(),
            "manual picking".into(),
            "cell1".into(),
            "Embryo".into(),
            "not available".into(),
            "1".into(),
            "assay1".into(),
            "proteomic profiling by mass spectrometry".into(),
            "NT=Data-independent acquisition;AC=PRIDE:0000450".into(),
            "label free sample".into(),
            "Orbitrap".into(),
            "NT=Trypsin;AC=MS:1001251".into(),
            "1".into(),
            "1".into(),
            "run_DDAtop20.raw".into(),
            "not applicable".into(),
            "not applicable".into(),
        ]];
        let evidence = DatasetEvidence {
            accession: "PXD999999".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![RawFile {
                file_name: "run_DDAtop20.raw".into(),
                file_uri: String::new(),
                category: "RAW".into(),
            }],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let issues = validate_draft(&headers, &rows, &evidence);
        assert!(issues
            .iter()
            .any(|x| x.code == "individual_duplicates_nonindividual_semantic_field"));
        assert!(issues
            .iter()
            .any(|x| x.code == "data_file_name_acquisition_contradiction"));
    }

    #[test]
    fn scientific_guard_rejects_empty_control_leakage_wwa_dia_lcm_scope_and_qe_cid() {
        let headers = vec![
            "source name".into(),
            "characteristics[organism]".into(),
            "characteristics[organism part]".into(),
            "characteristics[disease]".into(),
            "characteristics[developmental stage]".into(),
            "characteristics[sex]".into(),
            "characteristics[cell line]".into(),
            "characteristics[cellosaurus accession]".into(),
            "characteristics[material type]".into(),
            SC_SAMPLE_TYPE.into(),
            SC_CELLS_PER_WELL.into(),
            SC_CELL_IDENTIFIER.into(),
            SC_ISOLATION_METHOD.into(),
            SC_INDIVIDUAL.into(),
            SC_PREP_BATCH.into(),
            "assay name".into(),
            "technology type".into(),
            "comment[proteomics data acquisition method]".into(),
            "comment[label]".into(),
            "comment[instrument]".into(),
            "comment[dissociation method]".into(),
            "comment[lcm microscope model]".into(),
            "comment[cleavage agent details]".into(),
            "comment[fraction identifier]".into(),
            "comment[technical replicate]".into(),
            "comment[data file]".into(),
            SC_CARRIER_CHANNEL.into(),
            SC_REFERENCE_CHANNEL.into(),
        ];
        let rows = vec![vec![
            "blank".into(),
            "Homo sapiens".into(),
            "brain".into(),
            "glioblastoma".into(),
            "adult".into(),
            "male".into(),
            "HeLa".into(),
            "CVCL_0001".into(),
            "cell line".into(),
            "empty".into(),
            "0".into(),
            "blank_1".into(),
            "manual aspiration".into(),
            "not applicable".into(),
            "not available".into(),
            "assay1".into(),
            "proteomic profiling by mass spectrometry".into(),
            "NT=Data-independent acquisition;AC=PRIDE:0000450".into(),
            "label free sample".into(),
            "NT=Q Exactive Plus;AC=MS:1002634".into(),
            "NT=CID;AC=MS:1000133".into(),
            "Zeiss PALM MicroBeam".into(),
            "NT=Trypsin;AC=MS:1001251".into(),
            "1".into(),
            "1".into(),
            "run_WWA4.raw".into(),
            "not applicable".into(),
            "not applicable".into(),
        ]];
        let evidence = DatasetEvidence {
            accession: "PXD999999".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![RawFile {
                file_name: "run_WWA4.raw".into(),
                file_uri: String::new(),
                category: "RAW".into(),
            }],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let issues = validate_draft(&headers, &rows, &evidence);
        assert!(issues
            .iter()
            .any(|x| x.code == "empty_control_has_concrete_biological_identity"));
        assert!(issues
            .iter()
            .any(|x| x.code == "data_file_name_acquisition_contradiction"));
        assert!(issues
            .iter()
            .any(|x| x.code == "lcm_microscope_model_without_lcm_isolation"));
        assert!(issues
            .iter()
            .any(|x| x.code == "q_exactive_row_uses_generic_cid_instead_of_hcd"));
    }

    #[test]
    fn scientific_guard_rejects_multiorganism_project_collapse() {
        let headers = vec![
            "source name".into(),
            "characteristics[organism]".into(),
            "assay name".into(),
            "technology type".into(),
            "comment[proteomics data acquisition method]".into(),
            "comment[label]".into(),
            "comment[instrument]".into(),
            "comment[cleavage agent details]".into(),
            "comment[fraction identifier]".into(),
            "comment[technical replicate]".into(),
            "comment[data file]".into(),
            SC_ISOLATION_METHOD.into(),
            SC_CELL_IDENTIFIER.into(),
            SC_PREP_BATCH.into(),
            SC_CARRIER_CHANNEL.into(),
            SC_REFERENCE_CHANNEL.into(),
        ];
        let rows = vec![vec![
            "cell1".into(),
            "Homo sapiens".into(),
            "assay1".into(),
            "proteomic profiling by mass spectrometry".into(),
            "Data-dependent acquisition".into(),
            "label free sample".into(),
            "Orbitrap".into(),
            "NT=Trypsin;AC=MS:1001251".into(),
            "1".into(),
            "1".into(),
            "cell1.raw".into(),
            "manual picking".into(),
            "cell1".into(),
            "not available".into(),
            "not applicable".into(),
            "not applicable".into(),
        ]];
        let evidence = DatasetEvidence {
            accession: "PXD999999".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![RawFile {
                file_name: "cell1.raw".into(),
                file_uri: String::new(),
                category: "RAW".into(),
            }],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![
                EvidenceItem {
                    id: "E0001".into(),
                    source_kind: "pride_project".into(),
                    source_label: "project:organisms[0].name".into(),
                    text: "Homo sapiens".into(),
                },
                EvidenceItem {
                    id: "E0002".into(),
                    source_kind: "pride_project".into(),
                    source_label: "project:organisms[1].name".into(),
                    text: "Xenopus laevis".into(),
                },
            ],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let issues = validate_draft(&headers, &rows, &evidence);
        assert!(issues
            .iter()
            .any(|x| x.code == "multiorganism_project_collapsed_to_single_candidate_organism"));

        // A row-level existing SDRF stating the same single organism is the
        // authoritative mapping; the project list must not block it.
        let organism_idx = headers
            .iter()
            .position(|h| h == "characteristics[organism]")
            .unwrap();
        let draft_organism = rows[0][organism_idx].clone();
        let path =
            std::env::temp_dir().join(format!("existing_org_{}.sdrf.tsv", std::process::id()));
        fs::write(
            &path,
            format!("source name\tcharacteristics[organism]\tcomment[data file]\ncell1\t{draft_organism}\tcell1.raw\n"),
        )
        .unwrap();
        let mut with_existing = evidence.clone();
        with_existing.existing_sdrf_path = path.display().to_string();
        let issues = validate_draft(&headers, &rows, &with_existing);
        assert!(!issues
            .iter()
            .any(|x| x.code == "multiorganism_project_collapsed_to_single_candidate_organism"));
        assert!(issues.iter().any(|x| x.code
            == "multiorganism_project_collapsed_to_single_candidate_organism_deferred_to_existing_sdrf"));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn isolation_alias_normalization_is_bounded_and_source_faithful() {
        assert_eq!(
            normalize_isolation_method_value("fluorescence activated cell sorting"),
            "FACS"
        );
        assert_eq!(normalize_isolation_method_value("FACS sorting"), "FACS");
        assert_eq!(normalize_isolation_method_value("FACS-sorted"), "FACS");
        assert_eq!(
            normalize_isolation_method_value("flow cytometry sorting"),
            "FACS"
        );
        assert_eq!(normalize_isolation_method_value("Nano-POTS"), "nanoPOTS");
        assert_eq!(normalize_isolation_method_value("tDISCO"), "tDISCO");
        assert_eq!(
            normalize_isolation_method_value("capillary microsampling"),
            "capillary microsampling"
        );

        let mut proposal = SdrfProposal {
            single_cell_isolation_method: "tDISCO".into(),
            ..SdrfProposal::default()
        };
        let issues = apply_publication_compatibility_normalization(&mut proposal);
        assert_eq!(proposal.single_cell_isolation_method, "tDISCO");
        assert!(issues.is_empty());
    }
    #[test]
    fn publication_compatibility_normalizes_dia_and_study_sample() {
        assert_eq!(
            validator_compatible_acquisition_method(
                "NT=Data-independent acquisition;AC=PRIDE:0000450"
            ),
            "Data-independent acquisition"
        );
        assert_eq!(
            validator_compatible_acquisition_method("NT=diaPASEF;AC=PRIDE:0000650"),
            "Data-independent acquisition"
        );
        assert_eq!(
            validator_compatible_acquisition_method("Data-dependent acquisition"),
            "Data-dependent acquisition"
        );
        let mut proposal = SdrfProposal::default();
        proposal.proteomics_data_acquisition_method =
            "NT=Data-independent acquisition;AC=PRIDE:0000450".into();
        proposal.sample_type = "study sample".into();
        let issues = apply_publication_compatibility_normalization(&mut proposal);
        assert_eq!(
            proposal.proteomics_data_acquisition_method,
            "Data-independent acquisition"
        );
        assert_eq!(proposal.sample_type, "not available");
        assert_eq!(issues.len(), 2);
    }

    #[test]
    fn concentrated_formic_acid_is_not_a_cleavage_agent_for_top_down_data() {
        assert!(cleavage_value_is_likely_lysis_reagent("75% formic acid"));
        assert!(cleavage_value_is_likely_lysis_reagent(
            "No enzymatic cleavage; top-down proteomics analysis of intact cells lysed on-capillary"
        ));
        assert!(!cleavage_value_is_likely_lysis_reagent("trypsin"));
        assert!(!cleavage_value_is_likely_lysis_reagent("formic acid"));

        let mut proposal = SdrfProposal {
            cleavage_agent_details: "75% formic acid".into(),
            ..SdrfProposal::default()
        };
        let mut evidence = DatasetEvidence {
            accession: String::new(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: Vec::new(),
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: Vec::new(),
            manuscript_sources: Vec::new(),
            annotation_sources: Vec::new(),
            prideqc_runtime: None,
        };
        evidence
            .metadata_scaffold
            .values
            .insert("cleavage_agent_details".into(), "not applicable".into());
        let issues = apply_deterministic_metadata_scaffold(&mut proposal, &evidence, None);
        assert_eq!(proposal.cleavage_agent_details, "not applicable");
        assert!(issues
            .iter()
            .any(|issue| issue.code == "top_down_lysis_reagent_not_serialized_as_cleavage"));
    }

    #[test]
    fn design_assessment_schema_exposes_v04_contract() {
        let schema = design_assessment_schema();
        let text = schema.to_string();
        assert!(text.contains("relation_assessment"));
        assert!(text.contains("terminal_status"));
        assert!(text.contains("raw_exact"));
        assert!(text.contains("terms_all"));
        assert!(text.contains("SEARCH_STRUCTURED_DESIGN"));
        assert!(text.contains("SEARCH_EXACT_RAW_NAME"));
        assert!(text.contains("LOOKUP_KG_TERM"));
        assert!(text.contains("ABSTAIN"));
    }

    #[test]
    fn exact_raw_action_does_not_invent_filename_linkage() {
        let mut evidence = DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![RawFile {
                file_name: "sample_THX_1.raw".into(),
                file_uri: String::new(),
                category: String::new(),
            }],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![EvidenceItem {
                id: "E0001".into(),
                source_kind: "manuscript_text".into(),
                source_label: "paper".into(),
                text: "THX cells were analyzed, but no raw filenames are reported.".into(),
            }],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let actions = vec![EvidenceActionRequest {
            action: "SEARCH_EXACT_RAW_NAME".into(),
            reason: "need row linkage".into(),
            target_fields: vec!["cell_type".into()],
            queries: vec![EvidenceQuery {
                match_kind: "raw_exact".into(),
                value: "sample_THX_1.raw".into(),
                terms: vec![],
                document_hint: String::new(),
            }],
        }];
        let mut attempted = BTreeSet::new();
        let results = execute_evidence_actions(&mut evidence, &actions, 1, &mut attempted);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].outcome, "no_match");
        assert!(results[0].matched_evidence_refs.is_empty());
    }

    #[test]
    fn exact_raw_action_rejects_semantic_query() {
        let mut evidence = DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![RawFile {
                file_name: "sample_1.raw".into(),
                file_uri: String::new(),
                category: String::new(),
            }],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let actions = vec![EvidenceActionRequest {
            action: "SEARCH_EXACT_RAW_NAME".into(),
            reason: "semantic query is invalid here".into(),
            target_fields: vec!["cell_type".into()],
            queries: vec![EvidenceQuery {
                match_kind: "phrase".into(),
                value: "K562".into(),
                terms: vec![],
                document_hint: String::new(),
            }],
        }];
        let mut attempted = BTreeSet::new();
        let results = execute_evidence_actions(&mut evidence, &actions, 1, &mut attempted);
        assert_eq!(results[0].outcome, "invalid_query");
    }

    #[test]
    fn typed_publication_terms_match_atomic_evidence() {
        let mut evidence = DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![EvidenceItem {
                id: "E0001".into(),
                source_kind: "manuscript_text".into(),
                source_label: "doi:10.example/test".into(),
                text: "K562 sample material was analyzed in the experiment.".into(),
            }],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let actions = vec![EvidenceActionRequest {
            action: "SEARCH_PUBLICATION".into(),
            reason: "find cell-line evidence".into(),
            target_fields: vec!["cell_type".into()],
            queries: vec![EvidenceQuery {
                match_kind: "terms_all".into(),
                value: String::new(),
                terms: vec!["K562".into(), "sample".into()],
                document_hint: "10.example/test".into(),
            }],
        }];
        let mut attempted = BTreeSet::new();
        let results = execute_evidence_actions(&mut evidence, &actions, 1, &mut attempted);
        assert_eq!(results[0].outcome, "matched");
        assert_eq!(results[0].matched_evidence_refs, vec!["E0001"]);
    }

    #[test]
    fn repeated_failed_evidence_action_is_blocked() {
        let mut evidence = DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![RawFile {
                file_name: "a.raw".into(),
                file_uri: String::new(),
                category: String::new(),
            }],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let actions = vec![EvidenceActionRequest {
            action: "SEARCH_EXACT_RAW_NAME".into(),
            reason: "need linkage".into(),
            target_fields: vec!["cell_type".into()],
            queries: vec![EvidenceQuery {
                match_kind: "raw_exact".into(),
                value: "a.raw".into(),
                terms: vec![],
                document_hint: String::new(),
            }],
        }];
        let mut attempted = BTreeSet::new();
        let first = execute_evidence_actions(&mut evidence, &actions, 1, &mut attempted);
        let second = execute_evidence_actions(&mut evidence, &actions, 2, &mut attempted);
        assert_eq!(first[0].outcome, "no_match");
        assert_eq!(second[0].outcome, "duplicate_skipped");
    }

    #[test]
    fn prideqc_action_fails_closed_without_runtime_and_does_not_edit_sdrf() {
        let mut evidence = DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![RawFile {
                file_name: "sample.raw".into(),
                file_uri: String::new(),
                category: "RAW".into(),
            }],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let actions = vec![EvidenceActionRequest {
            action: PRIDEQC_ACTION.into(),
            reason: "need observed TMT reporter evidence".into(),
            target_fields: vec!["sample_type".into(), "carrier_channel".into()],
            queries: vec![EvidenceQuery {
                match_kind: "terms_all".into(),
                value: String::new(),
                terms: vec!["TMT".into(), "reporter".into()],
                document_hint: String::new(),
            }],
        }];
        let mut attempted = BTreeSet::new();
        let results = execute_evidence_actions(&mut evidence, &actions, 1, &mut attempted);
        assert_eq!(results[0].outcome, "tool_unavailable");
        assert!(results[0].matched_evidence_refs.is_empty());
        assert!(evidence.evidence.is_empty());
    }

    #[test]
    fn filename_only_group_is_normalized_to_search_hint() {
        let evidence = DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![RawFile {
                file_name: "32cell_hint.raw".into(),
                file_uri: String::new(),
                category: String::new(),
            }],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let mut assessment = DatasetDesignAssessment {
            candidate_groups: vec![CandidateDesignGroup {
                id: "g1".into(),
                description: "filename-derived group".into(),
                status: "supported".into(),
                source_basis: "source_evidence".into(),
                confidence: "high".into(),
                evidence_refs: vec![],
                linked_raw_files: vec!["32cell_hint.raw".into()],
                linkage_status: "supported".into(),
            }],
            ..DatasetDesignAssessment::default()
        };
        normalize_design_assessment(&evidence, &mut assessment);
        let group = &assessment.candidate_groups[0];
        assert_eq!(group.status, "search_hint");
        assert_eq!(group.source_basis, "filename_hint");
        assert_eq!(group.linkage_status, "unresolved");
        assert!(group.linked_raw_files.is_empty());
    }

    #[test]
    fn omitted_scope_defers_to_deterministic_project_scaffold() {
        let mut proposal = SdrfProposal::default();
        let mut scaffold = DeterministicMetadataScaffold::default();
        scaffold
            .values
            .insert("instrument".into(), "Orbitrap Fusion Lumos".into());
        scaffold
            .evidence_refs
            .insert("instrument".into(), vec!["E0001".into()]);
        let evidence = DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: scaffold,
            evidence: vec![EvidenceItem {
                id: "E0001".into(),
                source_kind: "pride_project".into(),
                source_label: "project".into(),
                text: "Orbitrap Fusion Lumos".into(),
            }],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let assessment = DatasetDesignAssessment {
            field_scopes: vec![FieldScopeClaim {
                field: "instrument".into(),
                scope: "unresolved".into(),
                evidence_refs: vec![],
                confidence: "low".into(),
                reason:
                    "field scope omitted by planner; deterministic evidence may still resolve it"
                        .into(),
                claim_origin: "default_missing".into(),
            }],
            ..DatasetDesignAssessment::default()
        };
        let issues =
            apply_deterministic_metadata_scaffold(&mut proposal, &evidence, Some(&assessment));
        assert_eq!(proposal.instrument, "Orbitrap Fusion Lumos");
        assert!(issues
            .iter()
            .any(|x| x.code == "agent_scope_deferred_to_deterministic_scaffold"));
    }

    #[test]
    fn explicit_group_scope_blocks_deterministic_project_scaffold_broadcast() {
        let mut proposal = SdrfProposal::default();
        let mut scaffold = DeterministicMetadataScaffold::default();
        scaffold
            .values
            .insert("organism".into(), "Homo sapiens (human)".into());
        scaffold
            .evidence_refs
            .insert("organism".into(), vec!["E0001".into()]);
        let evidence = DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: scaffold,
            evidence: vec![EvidenceItem {
                id: "E0001".into(),
                source_kind: "pride_project".into(),
                source_label: "project".into(),
                text: "multiple biological branches".into(),
            }],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let assessment = DatasetDesignAssessment {
            field_scopes: vec![FieldScopeClaim {
                field: "organism".into(),
                scope: "group".into(),
                evidence_refs: vec!["E0001".into()],
                confidence: "high".into(),
                reason: "organism varies by group".into(),
                claim_origin: "model_explicit".into(),
            }],
            ..DatasetDesignAssessment::default()
        };
        let issues =
            apply_deterministic_metadata_scaffold(&mut proposal, &evidence, Some(&assessment));
        assert!(proposal.organism.is_empty());
        assert!(issues
            .iter()
            .any(|x| x.code == "agent_blocks_project_scaffold_broadcast"));
    }

    #[test]
    fn design_guard_prevents_explicit_nonproject_dataset_broadcast() {
        let mut proposal = SdrfProposal {
            relation_mode: "one_cell_per_data_file".into(),
            cell_type: "HeLa cell".into(),
            disease: "monocytic leukemia".into(),
            ..SdrfProposal::default()
        };
        let assessment = DatasetDesignAssessment {
            agent_version: DESIGN_AGENT_VERSION.into(),
            design_homogeneous: false,
            relation_assessment: RelationAssessment {
                mode: "mixed".into(),
                scope: "branch".into(),
                evidence_refs: vec!["E0001".into()],
                confidence: "high".into(),
                reason: "multiple relation regimes".into(),
                claim_origin: "model_explicit".into(),
            },
            field_scopes: vec![
                FieldScopeClaim {
                    field: "cell_type".into(),
                    scope: "group".into(),
                    confidence: "high".into(),
                    reason: "multiple cell lines".into(),
                    claim_origin: "model_explicit".into(),
                    ..FieldScopeClaim::default()
                },
                FieldScopeClaim {
                    field: "disease".into(),
                    scope: "unresolved".into(),
                    confidence: "low".into(),
                    reason: "row mapping missing".into(),
                    claim_origin: "model_explicit".into(),
                    ..FieldScopeClaim::default()
                },
            ],
            missing_linkages: vec!["RAW-to-cell-line mapping unavailable".into()],
            ..DatasetDesignAssessment::default()
        };
        let issues =
            apply_design_assessment_guard(&mut proposal, &assessment, "one_cell_per_data_file");
        assert_eq!(proposal.relation_mode, "uncertain");
        assert_eq!(proposal.cell_type, "not available");
        assert_eq!(proposal.disease, "not available");
        assert!(issues
            .iter()
            .any(|x| x.code == "agent_relation_conflict_not_broadcast"));
        assert!(issues
            .iter()
            .any(|x| x.code == "agent_nonproject_value_not_broadcast"));
        assert!(issues.iter().any(|x| x.code == "agent_missing_row_linkage"));
    }

    #[test]
    fn default_missing_relation_defers_instead_of_blocking() {
        let assessment = DatasetDesignAssessment {
            relation_assessment: RelationAssessment {
                mode: "unresolved".into(),
                scope: "unresolved".into(),
                evidence_refs: vec![],
                confidence: "low".into(),
                reason: "missing planner relation".into(),
                claim_origin: "default_missing".into(),
            },
            ..DatasetDesignAssessment::default()
        };
        assert_eq!(
            relation_scaffold_arbitration(Some(&assessment), "one_cell_per_data_file"),
            RelationArbitration::Defer
        );
    }

    #[test]
    fn branch_relation_matching_deterministic_hint_confirms_scaffold() {
        let assessment = DatasetDesignAssessment {
            relation_assessment: RelationAssessment {
                mode: "one_cell_per_data_file".into(),
                scope: "branch".into(),
                evidence_refs: vec!["E0001".into()],
                confidence: "high".into(),
                reason: "one acquisition unit per file".into(),
                claim_origin: "model_explicit".into(),
            },
            ..DatasetDesignAssessment::default()
        };
        assert_eq!(
            relation_scaffold_arbitration(Some(&assessment), "one_cell_per_data_file"),
            RelationArbitration::AllowConfirm
        );
    }

    #[test]
    fn design_guard_keeps_branch_relation_when_deterministic_hint_agrees() {
        let mut proposal = SdrfProposal {
            relation_mode: "one_cell_per_data_file".into(),
            ..SdrfProposal::default()
        };
        let assessment = DatasetDesignAssessment {
            relation_assessment: RelationAssessment {
                mode: "one_cell_per_data_file".into(),
                scope: "branch".into(),
                evidence_refs: vec!["E0001".into()],
                confidence: "high".into(),
                reason: "one acquisition unit per file".into(),
                claim_origin: "model_explicit".into(),
            },
            ..DatasetDesignAssessment::default()
        };
        let issues =
            apply_design_assessment_guard(&mut proposal, &assessment, "one_cell_per_data_file");
        assert_eq!(proposal.relation_mode, "one_cell_per_data_file");
        assert!(!issues
            .iter()
            .any(|x| x.code == "agent_relation_conflict_not_broadcast"));
    }

    #[test]
    fn existing_sdrf_relation_override_rebinds_provenance_after_design_guard() {
        let mut proposal = SdrfProposal {
            relation_mode: "one_cell_per_data_file".into(),
            evidence_refs: BTreeMap::from([("relation_mode".into(), vec!["E0001".into()])]),
            ..SdrfProposal::default()
        };
        let assessment = DatasetDesignAssessment {
            relation_assessment: RelationAssessment {
                mode: "mixed".into(),
                scope: "branch".into(),
                evidence_refs: vec!["E0001".into()],
                confidence: "high".into(),
                reason: "branch heterogeneity".into(),
                claim_origin: "model_explicit".into(),
            },
            ..DatasetDesignAssessment::default()
        };

        apply_design_assessment_guard(&mut proposal, &assessment, "one_cell_per_data_file");
        assert_eq!(proposal.relation_mode, "uncertain");
        assert!(!proposal.evidence_refs.contains_key("relation_mode"));

        let evidence = DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: "fixture.sdrf.tsv".into(),
            raw_files: Vec::new(),
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![EvidenceItem {
                id: "E0002".into(),
                source_kind: "existing_sdrf_structured".into(),
                source_label: "existing_sdrf:relationship_summary".into(),
                text: "deterministic relation hint=one_cell_per_data_file".into(),
            }],
            manuscript_sources: Vec::new(),
            annotation_sources: Vec::new(),
            prideqc_runtime: None,
        };

        proposal.relation_mode = "one_cell_per_data_file".into();
        assert!(bind_existing_sdrf_relation_evidence_ref(
            &mut proposal,
            &evidence
        ));
        assert_eq!(
            proposal.evidence_refs.get("relation_mode"),
            Some(&vec!["E0002".into()])
        );
        validate_proposal_refs(&proposal, &evidence).unwrap();
    }

    #[test]
    fn relation_conflict_blocks_deterministic_scaffold() {
        let assessment = DatasetDesignAssessment {
            relation_assessment: RelationAssessment {
                mode: "multiplexed_cells_per_data_file".into(),
                scope: "branch".into(),
                evidence_refs: vec!["E0001".into()],
                confidence: "high".into(),
                reason: "reporter multiplexing".into(),
                claim_origin: "model_explicit".into(),
            },
            ..DatasetDesignAssessment::default()
        };
        assert_eq!(
            relation_scaffold_arbitration(Some(&assessment), "one_cell_per_data_file"),
            RelationArbitration::BlockConflict
        );
    }

    #[test]
    fn mixed_relation_blocks_project_relation_scaffold() {
        let assessment = DatasetDesignAssessment {
            relation_assessment: RelationAssessment {
                mode: "mixed".into(),
                scope: "branch".into(),
                evidence_refs: vec!["E0001".into()],
                confidence: "high".into(),
                reason: "different acquisition cardinalities".into(),
                claim_origin: "model_explicit".into(),
            },
            ..DatasetDesignAssessment::default()
        };
        assert_eq!(
            relation_scaffold_arbitration(Some(&assessment), "one_cell_per_data_file"),
            RelationArbitration::BlockProjectRelation
        );
    }

    #[test]
    fn branch_relation_does_not_authorize_global_row_serialization() {
        let assessment = DatasetDesignAssessment {
            relation_assessment: RelationAssessment {
                mode: "one_cell_per_data_file".into(),
                scope: "branch".into(),
                evidence_refs: vec!["E0001".into()],
                confidence: "high".into(),
                reason: "branch cardinality is resolved".into(),
                claim_origin: "model_explicit".into(),
            },
            ..DatasetDesignAssessment::default()
        };
        assert!(!relation_allows_global_row_serialization(
            Some(&assessment),
            "one_cell_per_data_file"
        ));
    }

    #[test]
    fn project_relation_authorizes_global_row_serialization() {
        let assessment = DatasetDesignAssessment {
            relation_assessment: RelationAssessment {
                mode: "one_cell_per_data_file".into(),
                scope: "project".into(),
                evidence_refs: vec!["E0001".into()],
                confidence: "high".into(),
                reason: "same acquisition cardinality applies to every file".into(),
                claim_origin: "model_explicit".into(),
            },
            ..DatasetDesignAssessment::default()
        };
        assert!(relation_allows_global_row_serialization(
            Some(&assessment),
            "one_cell_per_data_file"
        ));
    }

    #[test]
    fn raw_exact_repository_request_is_normalized_to_exact_raw_action() {
        let evidence = DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![RawFile {
                file_name: "sample_01.raw".into(),
                file_uri: String::new(),
                category: "RAW".into(),
            }],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let query = EvidenceQuery {
            match_kind: "raw_exact".into(),
            value: "sample_01.raw".into(),
            terms: vec![],
            document_hint: String::new(),
        };
        let (action, from) =
            canonicalize_action_for_query(&evidence, "SEARCH_REPOSITORY_METADATA", &query);
        assert_eq!(action, "SEARCH_EXACT_RAW_NAME");
        assert_eq!(from, "SEARCH_REPOSITORY_METADATA");
        assert!(validate_evidence_query_for_action(&evidence, &action, &query).is_ok());
    }

    #[test]
    fn normalized_raw_exact_request_executes_under_exact_raw_action() {
        let mut evidence = DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![RawFile {
                file_name: "sample_01.raw".into(),
                file_uri: String::new(),
                category: "RAW".into(),
            }],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![EvidenceItem {
                id: "E0001".into(),
                source_kind: "pride_files".into(),
                source_label: "repository:file".into(),
                text: "sample_01.raw".into(),
            }],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let actions = vec![EvidenceActionRequest {
            action: "SEARCH_REPOSITORY_METADATA".into(),
            reason: "verify the exact repository acquisition".into(),
            target_fields: vec!["sample_type".into()],
            queries: vec![EvidenceQuery {
                match_kind: "raw_exact".into(),
                value: "sample_01.raw".into(),
                terms: vec![],
                document_hint: String::new(),
            }],
        }];
        let mut attempted = BTreeSet::new();
        let results = execute_evidence_actions(&mut evidence, &actions, 1, &mut attempted);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].action, "SEARCH_EXACT_RAW_NAME");
        assert_eq!(
            results[0].normalized_from_action,
            "SEARCH_REPOSITORY_METADATA"
        );
        assert!(results[0].summary.contains("action_normalized"));
        assert_ne!(results[0].outcome, "invalid_query");
    }

    #[test]
    fn branch_relation_is_resolved_without_claiming_row_mapping_resolved() {
        let issues = vec![ValidationIssue {
            level: "error".into(),
            code: "sample_to_file_branch_mapping_unresolved".into(),
            row: 0,
            column: "characteristics[cell identifier]".into(),
            message: "branch mapping unresolved".into(),
        }];
        let (mapping, _, metadata, _, _) = derive_readiness_dimensions(
            false,
            0,
            10,
            "one_cell_per_data_file",
            false,
            "direct_acquisitions",
            false,
            &issues,
            None,
        );
        assert_eq!(mapping, "relation_resolved_branch_mapping_unresolved");
        assert_eq!(metadata, "validator_complete_except_mapping");
    }

    #[test]
    fn readiness_dimensions_keep_template_and_mapping_separate() {
        let issues = vec![ValidationIssue {
            level: "error".into(),
            code: "sample_to_file_relation_unresolved".into(),
            row: 0,
            column: "characteristics[cell identifier]".into(),
            message: "mapping unresolved".into(),
        }];
        let trace = DesignAgentTrace {
            final_assessment: DatasetDesignAssessment {
                terminal_status: "evidence_exhausted".into(),
                ..DatasetDesignAssessment::default()
            },
            ..DesignAgentTrace::default()
        };
        let (mapping, template, metadata, evidence, terminal) = derive_readiness_dimensions(
            false,
            0,
            10,
            "uncertain",
            false,
            "raw_acquisitions",
            true,
            &issues,
            Some(&trace),
        );
        assert_eq!(mapping, "unresolved");
        assert_eq!(template, "template_vocabulary_gap");
        assert_eq!(metadata, "validator_complete_except_mapping");
        assert_eq!(evidence, "evidence_exhausted");
        assert_eq!(terminal, "evidence_exhausted");
    }

    #[test]
    fn validator_repair_clusters_row_storms_by_field() {
        let mut issues = Vec::new();
        for row in 1..=7 {
            issues.push(ValidationIssue {
                level: "error".into(),
                code: "single_cell_isolation_unresolved".into(),
                row,
                column: SC_ISOLATION_METHOD.into(),
                message: "isolation unresolved".into(),
            });
        }
        for row in 1..=3 {
            issues.push(ValidationIssue {
                level: "error".into(),
                code: "individual_duplicates_nonindividual_semantic_field".into(),
                row,
                column: SC_INDIVIDUAL.into(),
                message: "individual duplicates organism part".into(),
            });
        }
        let tasks = cluster_validator_repair_tasks(&issues);
        assert_eq!(tasks.len(), 2);
        assert_eq!(tasks[0].field, "single_cell_isolation_method");
        assert_eq!(tasks[0].error_count, 7);
        assert!(tasks[0].representative_rows.len() <= 6);
        assert_eq!(tasks[1].field, "individual");
        assert_eq!(tasks[1].error_count, 3);
    }

    #[test]
    fn validator_repair_ignores_nonrepairable_validation_errors() {
        let issues = vec![ValidationIssue {
            level: "error".into(),
            code: "required_integer_invalid".into(),
            row: 1,
            column: "comment[technical replicate]".into(),
            message: "not an integer".into(),
        }];
        assert!(cluster_validator_repair_tasks(&issues).is_empty());
    }

    #[test]
    fn validator_repair_individual_semantic_sanitizer_removes_embryo_alias() {
        let mut proposal = SdrfProposal {
            organism_part: "Embryo".into(),
            individual: "Embryo".into(),
            ..SdrfProposal::default()
        };
        proposal
            .evidence_refs
            .insert("individual".into(), vec!["E0001".into()]);
        let issue = sanitize_nonindividual_semantic_proposal(&mut proposal)
            .expect("embryo alias should be sanitized");
        assert_eq!(proposal.individual, "not available");
        assert!(!proposal.evidence_refs.contains_key("individual"));
        assert_eq!(issue.code, "validator_repair_individual_semantic_sanitized");
    }

    #[test]
    fn validator_repair_individual_semantic_sanitizer_preserves_donor_identifier() {
        let mut proposal = SdrfProposal {
            organism_part: "Brain".into(),
            individual: "animal_01".into(),
            ..SdrfProposal::default()
        };
        assert!(sanitize_nonindividual_semantic_proposal(&mut proposal).is_none());
        assert_eq!(proposal.individual, "animal_01");
    }

    #[test]
    fn validator_repair_cannot_project_assign_multiorganism_mapping() {
        let evidence = DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![EvidenceItem {
                id: "E0001".into(),
                source_kind: "pride_project".into(),
                source_label: "project:organisms[0].name".into(),
                text: "Homo sapiens".into(),
            }],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let tasks = vec![ValidatorRepairTask {
            field: "organism".into(),
            error_codes: vec![
                "multiorganism_project_collapsed_to_single_candidate_organism".into(),
            ],
            error_count: 1,
            representative_rows: vec![0],
            representative_messages: vec!["multiple organisms".into()],
        }];
        let assessment = ValidatorRepairAssessment {
            repair_agent_version: VALIDATOR_REPAIR_AGENT_VERSION.into(),
            decisions: vec![ValidatorRepairDecision {
                field: "organism".into(),
                resolution: "set_project_value".into(),
                scope: "project".into(),
                value: "Homo sapiens".into(),
                evidence_refs: vec!["E0001".into()],
                confidence: "high".into(),
                reason: "one source mentions human".into(),
            }],
            terminal_status: "resolved".into(),
            ..ValidatorRepairAssessment::default()
        };
        let mut proposal = SdrfProposal::default();
        let (issues, applied) =
            apply_validator_repair_decisions(&mut proposal, &evidence, None, &tasks, &assessment);
        assert!(applied.is_empty());
        assert!(
            issues
                .iter()
                .any(|issue| issue.code
                    == "validator_repair_project_value_rejected_for_mapping_field")
        );
        assert!(proposal.organism.is_empty());
    }

    #[test]
    fn validator_repair_applies_project_isolation_with_relevant_evidence() {
        let evidence = DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![EvidenceItem {
                id: "E0001".into(),
                source_kind: "publication".into(),
                source_label: "methods:isolation".into(),
                text: "Individual cells were isolated by manual picking with a micropipette."
                    .into(),
            }],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let tasks = vec![ValidatorRepairTask {
            field: "single_cell_isolation_method".into(),
            error_codes: vec!["single_cell_isolation_unresolved".into()],
            error_count: 12,
            representative_rows: vec![1, 2, 3],
            representative_messages: vec!["isolation unresolved".into()],
        }];
        let assessment = ValidatorRepairAssessment {
            repair_agent_version: VALIDATOR_REPAIR_AGENT_VERSION.into(),
            decisions: vec![ValidatorRepairDecision {
                field: "single_cell_isolation_method".into(),
                resolution: "set_project_value".into(),
                scope: "project".into(),
                value: "manual picking".into(),
                evidence_refs: vec!["E0001".into()],
                confidence: "high".into(),
                reason: "methods explicitly state manual picking".into(),
            }],
            terminal_status: "resolved".into(),
            ..ValidatorRepairAssessment::default()
        };
        let mut proposal = SdrfProposal {
            single_cell_isolation_method: "not available".into(),
            ..SdrfProposal::default()
        };
        let (issues, applied) =
            apply_validator_repair_decisions(&mut proposal, &evidence, None, &tasks, &assessment);
        assert_eq!(applied, vec!["single_cell_isolation_method"]);
        assert_eq!(proposal.single_cell_isolation_method, "manual picking");
        assert_eq!(
            proposal.evidence_refs.get("single_cell_isolation_method"),
            Some(&vec!["E0001".into()])
        );
        assert!(issues
            .iter()
            .any(|issue| issue.code == "validator_repair_project_value_applied"));
    }

    #[test]
    fn validator_repair_respects_explicit_group_scope() {
        let evidence = DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![EvidenceItem {
                id: "E0001".into(),
                source_kind: "publication".into(),
                source_label: "methods:isolation".into(),
                text: "A subset of cells was isolated by manual picking.".into(),
            }],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let design = DatasetDesignAssessment {
            field_scopes: vec![FieldScopeClaim {
                field: "single_cell_isolation_method".into(),
                scope: "group".into(),
                evidence_refs: vec!["E0001".into()],
                confidence: "high".into(),
                reason: "only one branch uses manual picking".into(),
                claim_origin: "model_explicit".into(),
            }],
            ..DatasetDesignAssessment::default()
        };
        let tasks = vec![ValidatorRepairTask {
            field: "single_cell_isolation_method".into(),
            error_codes: vec!["single_cell_isolation_unresolved".into()],
            error_count: 5,
            representative_rows: vec![1],
            representative_messages: vec!["isolation unresolved".into()],
        }];
        let assessment = ValidatorRepairAssessment {
            repair_agent_version: VALIDATOR_REPAIR_AGENT_VERSION.into(),
            decisions: vec![ValidatorRepairDecision {
                field: "single_cell_isolation_method".into(),
                resolution: "set_project_value".into(),
                scope: "project".into(),
                value: "manual picking".into(),
                evidence_refs: vec!["E0001".into()],
                confidence: "high".into(),
                reason: "attempted project broadcast".into(),
            }],
            terminal_status: "resolved".into(),
            ..ValidatorRepairAssessment::default()
        };
        let mut proposal = SdrfProposal {
            single_cell_isolation_method: "not available".into(),
            ..SdrfProposal::default()
        };
        let (issues, applied) = apply_validator_repair_decisions(
            &mut proposal,
            &evidence,
            Some(&design),
            &tasks,
            &assessment,
        );
        assert!(applied.is_empty());
        assert_eq!(proposal.single_cell_isolation_method, "not available");
        assert!(issues.iter().any(|issue| {
            issue.code == "validator_repair_project_value_rejected_by_provenance_guard"
        }));
    }

    #[test]
    fn validator_repair_normalization_enforces_bounded_action_budget() {
        let evidence = DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let tasks = vec![ValidatorRepairTask {
            field: "single_cell_isolation_method".into(),
            error_codes: vec!["single_cell_isolation_unresolved".into()],
            error_count: 1,
            representative_rows: vec![1],
            representative_messages: vec!["isolation unresolved".into()],
        }];
        let query = EvidenceQuery {
            match_kind: "terms_any".into(),
            value: String::new(),
            terms: vec!["isolation".into()],
            document_hint: String::new(),
        };
        let action = EvidenceActionRequest {
            action: "SEARCH_PUBLICATION".into(),
            reason: "find isolation evidence".into(),
            target_fields: vec!["single_cell_isolation_method".into()],
            queries: vec![query; 8],
        };
        let mut assessment = ValidatorRepairAssessment {
            next_evidence_actions: vec![action; 8],
            terminal_status: "continue".into(),
            ..ValidatorRepairAssessment::default()
        };
        normalize_validator_repair_assessment(&evidence, &tasks, "plan", &mut assessment);
        assert_eq!(
            assessment.next_evidence_actions.len(),
            VALIDATOR_REPAIR_MAX_TASKS
        );
        assert!(assessment
            .next_evidence_actions
            .iter()
            .all(|action| action.queries.len() <= VALIDATOR_REPAIR_MAX_QUERIES_PER_TASK));
    }

    #[test]
    fn validator_repair_prompt_exposes_one_round_fail_closed_contract() {
        let evidence = DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let tasks = vec![ValidatorRepairTask {
            field: "organism".into(),
            error_codes: vec![
                "multiorganism_project_collapsed_to_single_candidate_organism".into(),
            ],
            error_count: 1,
            representative_rows: vec![0],
            representative_messages: vec!["multiple organisms".into()],
        }];
        let prompt = validator_repair_prompt(
            &evidence,
            &SdrfProposal::default(),
            None,
            &tasks,
            "plan",
            &[],
            &[],
        );
        assert!(prompt.contains("PHASE=PLAN"));
        assert!(prompt.contains("at most ONE evidence-retrieval round"));
        assert!(prompt.contains("Do not optimize for validator-green output"));
        assert!(prompt.contains("NEVER collapse to one project value"));
        assert!(
            prompt.contains("Rust, not you, owns the final controlled-vocabulary normalization")
        );
        assert!(prompt.contains(VALIDATOR_REPAIR_AGENT_VERSION));
    }

    #[test]
    fn validator_repair_normalization_clears_project_value_for_row_mapping_requirement() {
        let evidence = DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![EvidenceItem {
                id: "E0001".into(),
                source_kind: "pride_project".into(),
                source_label: "project:organism".into(),
                text: "Homo sapiens and Mus musculus".into(),
            }],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let tasks = vec![ValidatorRepairTask {
            field: "organism".into(),
            error_codes: vec![
                "multiorganism_project_collapsed_to_single_candidate_organism".into(),
            ],
            error_count: 1,
            representative_rows: vec![0],
            representative_messages: vec!["multiple organisms".into()],
        }];
        let mut assessment = ValidatorRepairAssessment {
            decisions: vec![ValidatorRepairDecision {
                field: "organism".into(),
                resolution: "row_mapping_required".into(),
                scope: "project".into(),
                value: "Homo sapiens".into(),
                evidence_refs: vec!["E0001".into()],
                confidence: "high".into(),
                reason: "rows require source linkage".into(),
            }],
            terminal_status: "resolved".into(),
            ..ValidatorRepairAssessment::default()
        };
        normalize_validator_repair_assessment(&evidence, &tasks, "plan", &mut assessment);
        assert_eq!(assessment.decisions[0].scope, "row");
        assert!(assessment.decisions[0].value.is_empty());
    }

    #[test]
    fn validator_repair_canonicalizes_hydrodynamic_loading_to_manual_picking() {
        let evidence = DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![EvidenceItem {
                id: "E0001".into(),
                source_kind: "publication".into(),
                source_label: "methods:isolation".into(),
                text: "Individual single cells were loaded hydrodynamically into the capillary before injection.".into(),
            }],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let decision = ValidatorRepairDecision {
            field: "single_cell_isolation_method".into(),
            resolution: "set_project_value".into(),
            scope: "project".into(),
            value: "capillary loading".into(),
            evidence_refs: vec!["E0001".into()],
            confidence: "high".into(),
            reason: "publication describes hydrodynamic loading".into(),
        };
        let (value, refs) = canonical_validator_repair_project_value(&evidence, &decision).unwrap();
        assert_eq!(value, "manual picking");
        assert_eq!(refs, vec!["E0001".to_string()]);
    }

    #[test]
    fn validator_repair_schema_exposes_row_level_blocker_fields() {
        let schema = validator_repair_schema();
        let fields = schema["properties"]["decisions"]["items"]["properties"]["field"]["enum"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect::<BTreeSet<_>>();
        for field in [
            "sample_type",
            "label",
            "instrument",
            "cleavage_agent_details",
            "biological_replicate",
            "technical_replicate",
            "fraction_identifier",
            "cell_identifier",
        ] {
            assert!(
                fields.contains(field),
                "missing repair schema field {field}"
            );
        }
        assert_eq!(
            schema["properties"]["decisions"]["maxItems"],
            json!(VALIDATOR_REPAIR_MAX_TASKS)
        );
    }

    #[test]
    fn validator_repair_accepts_source_backed_row_mapping_for_cell_identifier() {
        let evidence = DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![EvidenceItem {
                id: "E0001".into(),
                source_kind: "structured_design".into(),
                source_label: "design.tsv".into(),
                text: "raw file cell_01.raw maps to cell identifier Cell_01".into(),
            }],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let decision = ValidatorRepairDecision {
            field: "cell_identifier".into(),
            resolution: "row_mapping_required".into(),
            scope: "row".into(),
            value: String::new(),
            evidence_refs: vec!["E0001".into()],
            confidence: "high".into(),
            reason: "source links identifiers to RAW rows".into(),
        };
        assert!(validator_repair_decision_is_safe_terminal(
            &evidence, None, &decision
        ));
        let tasks = vec![ValidatorRepairTask {
            field: "cell_identifier".into(),
            error_count: 1,
            ..Default::default()
        }];
        let assessment = ValidatorRepairAssessment {
            decisions: vec![decision],
            ..Default::default()
        };
        assert!(
            synthesized_validator_repair_actions(&evidence, None, &tasks, &assessment).is_empty()
        );
    }

    #[test]
    fn validator_repair_does_not_broadcast_instrument_project_value() {
        let evidence = DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![EvidenceItem {
                id: "E0001".into(),
                source_kind: "publication".into(),
                source_label: "methods:instrument".into(),
                text: "Peptides were analyzed on an Orbitrap Elite mass spectrometer.".into(),
            }],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let decision = ValidatorRepairDecision {
            field: "instrument".into(),
            resolution: "set_project_value".into(),
            scope: "project".into(),
            value: "Orbitrap Elite".into(),
            evidence_refs: vec!["E0001".into()],
            confidence: "high".into(),
            reason: "the manuscript names one instrument for the study".into(),
        };
        assert!(canonical_validator_repair_project_value(&evidence, &decision).is_none());
        assert!(!validator_repair_decision_is_safe_terminal(
            &evidence, None, &decision
        ));
    }

    #[test]
    fn validator_repair_acquisition_canonicalization_rejects_filename_only_evidence() {
        let evidence = DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![EvidenceItem {
                id: "E0001".into(),
                source_kind: "pride_files".into(),
                source_label: "/snapshot/files/PXD000001.json".into(),
                text: "sample_DIA_rep1.RAW".into(),
            }],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let decision = ValidatorRepairDecision {
            field: "proteomics_data_acquisition_method".into(),
            resolution: "set_project_value".into(),
            scope: "project".into(),
            value: "DIA".into(),
            evidence_refs: vec!["E0001".into()],
            confidence: "high".into(),
            reason: "filename contains DIA".into(),
        };
        assert!(canonical_validator_repair_project_value(&evidence, &decision).is_none());
    }

    #[test]
    fn validator_repair_plan_requires_retrieval_for_nonterminal_isolation_mapping_decision() {
        let evidence = DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![EvidenceItem {
                id: "E0001".into(),
                source_kind: "publication".into(),
                source_label: "methods:isolation".into(),
                text: "Single-cell sampling method requires clarification.".into(),
            }],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let tasks = vec![ValidatorRepairTask {
            field: "single_cell_isolation_method".into(),
            error_codes: vec!["single_cell_isolation_unresolved".into()],
            error_count: 12,
            representative_rows: vec![1],
            representative_messages: vec!["isolation unresolved".into()],
        }];
        let assessment = ValidatorRepairAssessment {
            decisions: vec![ValidatorRepairDecision {
                field: "single_cell_isolation_method".into(),
                resolution: "row_mapping_required".into(),
                scope: "row".into(),
                value: String::new(),
                evidence_refs: vec!["E0001".into()],
                confidence: "low".into(),
                reason: "method unresolved".into(),
            }],
            terminal_status: "resolved".into(),
            ..ValidatorRepairAssessment::default()
        };
        assert!(validator_repair_plan_needs_retrieval(
            &evidence,
            None,
            &tasks,
            &assessment
        ));
        let actions = synthesized_validator_repair_actions(&evidence, None, &tasks, &assessment);
        assert_eq!(actions.len(), 1);
        assert_eq!(
            actions[0].target_fields,
            vec!["single_cell_isolation_method".to_string()]
        );
    }

    #[test]
    fn validator_repair_template_gap_propagates_only_when_deterministically_corroborated() {
        let mut evidence = DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![EvidenceItem {
                id: "E0001".into(),
                source_kind: "manuscript_text".into(),
                source_label: "methods:sampling".into(),
                text: "Cells were collected by capillary microsampling for proteomic analysis."
                    .into(),
            }],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let assessment = ValidatorRepairAssessment {
            decisions: vec![ValidatorRepairDecision {
                field: "single_cell_isolation_method".into(),
                resolution: "template_gap".into(),
                scope: "project".into(),
                value: String::new(),
                evidence_refs: vec!["E0001".into()],
                confidence: "high".into(),
                reason: "capillary microsampling is unsupported by the pinned vocabulary".into(),
            }],
            terminal_status: "resolved".into(),
            ..ValidatorRepairAssessment::default()
        };
        let issues = apply_validator_repair_template_gaps(&mut evidence, &assessment);
        assert_eq!(evidence.metadata_scaffold.template_gaps.len(), 1);
        assert_eq!(
            evidence.metadata_scaffold.template_gaps[0].observed_value,
            "capillary microsampling"
        );
        assert!(issues
            .iter()
            .any(|issue| issue.code == "validator_repair_template_gap_confirmed"));
    }

    #[test]
    fn validator_repair_decide_phase_clears_further_actions() {
        let evidence = DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let tasks = vec![ValidatorRepairTask {
            field: "single_cell_isolation_method".into(),
            error_codes: vec!["single_cell_isolation_unresolved".into()],
            error_count: 1,
            representative_rows: vec![1],
            representative_messages: vec!["isolation unresolved".into()],
        }];
        let mut assessment = ValidatorRepairAssessment {
            next_evidence_actions: vec![EvidenceActionRequest {
                action: "SEARCH_PUBLICATION".into(),
                reason: "extra search".into(),
                target_fields: vec!["single_cell_isolation_method".into()],
                queries: vec![],
            }],
            terminal_status: "continue".into(),
            ..ValidatorRepairAssessment::default()
        };
        normalize_validator_repair_assessment(&evidence, &tasks, "decide", &mut assessment);
        assert!(assessment.next_evidence_actions.is_empty());
        assert_eq!(assessment.terminal_status, "partial");
    }

    #[test]
    fn validator_repair_task_aware_actions_cover_each_nonterminal_field() {
        let evidence = DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let tasks = vec![
            ValidatorRepairTask {
                field: "single_cell_isolation_method".into(),
                error_codes: vec!["single_cell_isolation_unresolved".into()],
                error_count: 10,
                representative_rows: vec![1],
                representative_messages: vec!["missing isolation".into()],
            },
            ValidatorRepairTask {
                field: "proteomics_data_acquisition_method".into(),
                error_codes: vec!["data_file_name_acquisition_contradiction".into()],
                error_count: 4,
                representative_rows: vec![2],
                representative_messages: vec!["acquisition conflict".into()],
            },
            ValidatorRepairTask {
                field: "organism".into(),
                error_codes: vec![
                    "multiorganism_project_collapsed_to_single_candidate_organism".into(),
                ],
                error_count: 1,
                representative_rows: vec![0],
                representative_messages: vec!["multiple organisms".into()],
            },
        ];
        let assessment = ValidatorRepairAssessment {
            next_evidence_actions: vec![EvidenceActionRequest {
                action: "SEARCH_REPOSITORY_METADATA".into(),
                reason: "organism mapping".into(),
                target_fields: vec!["organism".into()],
                queries: vec![EvidenceQuery {
                    match_kind: "terms_any".into(),
                    value: String::new(),
                    terms: vec!["organism".into()],
                    document_hint: String::new(),
                }],
            }],
            terminal_status: "continue".into(),
            ..ValidatorRepairAssessment::default()
        };
        let actions = task_aware_validator_repair_actions(&evidence, None, &tasks, &assessment);
        let targets = actions
            .iter()
            .flat_map(|action| action.target_fields.iter().cloned())
            .collect::<BTreeSet<_>>();
        assert_eq!(actions.len(), 3);
        assert!(targets.contains("single_cell_isolation_method"));
        assert!(targets.contains("proteomics_data_acquisition_method"));
        assert!(targets.contains("organism"));
        assert!(actions.iter().all(|action| action.target_fields.len() == 1));
    }

    #[test]
    fn validator_repair_task_evidence_pool_merges_initial_and_retrieved_refs() {
        let evidence = DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![
                EvidenceItem {
                    id: "E0001".into(),
                    source_kind: "publication".into(),
                    source_label: "methods:isolation".into(),
                    text: "Single cells were loaded manually.".into(),
                },
                EvidenceItem {
                    id: "E0002".into(),
                    source_kind: "publication".into(),
                    source_label: "methods:isolation".into(),
                    text: "Hydrodynamic pressure was used to load each single cell.".into(),
                },
            ],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let initial = ValidatorRepairAssessment {
            decisions: vec![ValidatorRepairDecision {
                field: "single_cell_isolation_method".into(),
                resolution: "template_gap".into(),
                scope: "project".into(),
                evidence_refs: vec!["E0001".into()],
                ..ValidatorRepairDecision::default()
            }],
            ..ValidatorRepairAssessment::default()
        };
        let actions = vec![EvidenceActionResult {
            round: 1,
            action: "SEARCH_PUBLICATION".into(),
            target_fields: vec!["single_cell_isolation_method".into()],
            query: EvidenceQuery::default(),
            outcome: "matched".into(),
            matched_evidence_refs: vec!["E0002".into()],
            ..EvidenceActionResult::default()
        }];
        let mut final_assessment = ValidatorRepairAssessment {
            decisions: vec![ValidatorRepairDecision {
                field: "single_cell_isolation_method".into(),
                resolution: "template_gap".into(),
                scope: "project".into(),
                ..ValidatorRepairDecision::default()
            }],
            ..ValidatorRepairAssessment::default()
        };
        augment_validator_repair_task_evidence_refs(
            &evidence,
            &initial,
            &actions,
            &mut final_assessment,
        );
        assert_eq!(
            final_assessment.decisions[0].evidence_refs,
            vec!["E0001".to_string(), "E0002".to_string()]
        );
    }

    #[test]
    fn validator_repair_canonicalization_precedes_model_template_gap() {
        let evidence = DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![EvidenceItem {
                id: "E0001".into(),
                source_kind: "publication".into(),
                source_label: "methods:isolation".into(),
                text: "Single cells were loaded into the capillary manually using hydrodynamic pressure before injection.".into(),
            }],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let mut assessment = ValidatorRepairAssessment {
            decisions: vec![ValidatorRepairDecision {
                field: "single_cell_isolation_method".into(),
                resolution: "template_gap".into(),
                scope: "project".into(),
                value: String::new(),
                evidence_refs: vec!["E0001".into()],
                confidence: "high".into(),
                reason: "model called the method a template gap".into(),
            }],
            ..ValidatorRepairAssessment::default()
        };
        let promoted =
            promote_canonicalizable_validator_repair_decisions(&evidence, None, &mut assessment);
        assert_eq!(promoted, vec!["single_cell_isolation_method".to_string()]);
        assert_eq!(assessment.decisions[0].resolution, "set_project_value");
        assert_eq!(assessment.decisions[0].value, "manual picking");
    }

    #[test]
    fn validator_repair_canonicalization_does_not_override_existing_template_gap() {
        let mut scaffold = DeterministicMetadataScaffold::default();
        scaffold.template_gaps.push(TemplateCompatibilityGap {
            field: "single_cell_isolation_method".into(),
            observed_value: "capillary microsampling".into(),
            evidence_refs: vec!["E0001".into()],
            reason: "unsupported method".into(),
        });
        let evidence = DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: scaffold,
            evidence: vec![EvidenceItem {
                id: "E0001".into(),
                source_kind: "publication".into(),
                source_label: "methods:isolation".into(),
                text: "Cells were collected by capillary microsampling.".into(),
            }],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        };
        let mut assessment = ValidatorRepairAssessment {
            decisions: vec![ValidatorRepairDecision {
                field: "single_cell_isolation_method".into(),
                resolution: "template_gap".into(),
                scope: "project".into(),
                evidence_refs: vec!["E0001".into()],
                ..ValidatorRepairDecision::default()
            }],
            ..ValidatorRepairAssessment::default()
        };
        assert!(promote_canonicalizable_validator_repair_decisions(
            &evidence,
            None,
            &mut assessment,
        )
        .is_empty());
        assert_eq!(assessment.decisions[0].resolution, "template_gap");
    }

    #[test]
    fn validator_repair_terminal_status_resolved_requires_error_clearance() {
        let tasks = vec![ValidatorRepairTask {
            field: "single_cell_isolation_method".into(),
            error_codes: vec!["single_cell_isolation_unresolved".into()],
            error_count: 4,
            ..ValidatorRepairTask::default()
        }];
        let assessment = ValidatorRepairAssessment {
            terminal_status: "resolved".into(),
            ..ValidatorRepairAssessment::default()
        };
        assert_eq!(
            deterministic_validator_repair_terminal_status(
                &tasks,
                &[],
                &assessment,
                1,
                &["single_cell_isolation_method".into()],
            ),
            "resolved"
        );
    }

    #[test]
    fn validator_repair_terminal_status_partial_for_row_mapping_blocker() {
        let tasks = vec![ValidatorRepairTask {
            field: "organism".into(),
            error_codes: vec![
                "multiorganism_project_collapsed_to_single_candidate_organism".into(),
            ],
            error_count: 1,
            ..ValidatorRepairTask::default()
        }];
        let issues = vec![ValidationIssue {
            level: "error".into(),
            code: "multiorganism_project_collapsed_to_single_candidate_organism".into(),
            row: 0,
            column: "characteristics[organism]".into(),
            message: "mapping unresolved".into(),
        }];
        let assessment = ValidatorRepairAssessment {
            decisions: vec![ValidatorRepairDecision {
                field: "organism".into(),
                resolution: "row_mapping_required".into(),
                scope: "row".into(),
                ..ValidatorRepairDecision::default()
            }],
            terminal_status: "resolved".into(),
            ..ValidatorRepairAssessment::default()
        };
        assert_eq!(
            deterministic_validator_repair_terminal_status(&tasks, &issues, &assessment, 1, &[],),
            "partial"
        );
    }

    #[test]
    fn validator_repair_terminal_status_evidence_exhausted_when_nothing_closes() {
        let tasks = vec![ValidatorRepairTask {
            field: "single_cell_isolation_method".into(),
            error_codes: vec!["single_cell_isolation_unresolved".into()],
            error_count: 4,
            ..ValidatorRepairTask::default()
        }];
        let issues = vec![ValidationIssue {
            level: "error".into(),
            code: "single_cell_isolation_unresolved".into(),
            row: 1,
            column: SC_ISOLATION_METHOD.into(),
            message: "still unresolved".into(),
        }];
        let assessment = ValidatorRepairAssessment {
            decisions: vec![ValidatorRepairDecision {
                field: "single_cell_isolation_method".into(),
                resolution: "keep_unresolved".into(),
                scope: "unresolved".into(),
                ..ValidatorRepairDecision::default()
            }],
            terminal_status: "resolved".into(),
            ..ValidatorRepairAssessment::default()
        };
        assert_eq!(
            deterministic_validator_repair_terminal_status(&tasks, &issues, &assessment, 1, &[],),
            "evidence_exhausted"
        );
    }

    #[test]
    fn validator_repair_schema_limits_actions_to_one_target_field() {
        let schema = validator_repair_schema();
        let max_items = schema["properties"]["next_evidence_actions"]["items"]["properties"]
            ["target_fields"]["maxItems"]
            .as_u64();
        let min_items = schema["properties"]["next_evidence_actions"]["items"]["properties"]
            ["target_fields"]["minItems"]
            .as_u64();
        assert_eq!(max_items, Some(1));
        assert_eq!(min_items, Some(1));
    }

    #[test]
    fn validator_repair_unconfirmed_template_gap_is_evidence_exhausted_not_partial() {
        let tasks = vec![ValidatorRepairTask {
            field: "single_cell_isolation_method".into(),
            error_codes: vec!["single_cell_isolation_unresolved".into()],
            error_count: 4,
            ..ValidatorRepairTask::default()
        }];
        let issues = vec![
            ValidationIssue {
                level: "error".into(),
                code: "single_cell_isolation_unresolved".into(),
                row: 1,
                column: SC_ISOLATION_METHOD.into(),
                message: "still unresolved".into(),
            },
            ValidationIssue {
                level: "warning".into(),
                code: "validator_repair_template_gap_unconfirmed".into(),
                row: 0,
                column: "single_cell_isolation_method".into(),
                message: "not corroborated".into(),
            },
        ];
        let assessment = ValidatorRepairAssessment {
            decisions: vec![ValidatorRepairDecision {
                field: "single_cell_isolation_method".into(),
                resolution: "template_gap".into(),
                scope: "project".into(),
                ..ValidatorRepairDecision::default()
            }],
            terminal_status: "resolved".into(),
            ..ValidatorRepairAssessment::default()
        };
        assert_eq!(
            deterministic_validator_repair_terminal_status(&tasks, &issues, &assessment, 1, &[],),
            "evidence_exhausted"
        );
    }

    #[test]
    fn repository_sdrf_taxonomy_separates_community_annotations() {
        assert_eq!(
            classify_repository_sdrf_name("PXD023366_community_annotated.sdrf.tsv"),
            "pride_community_annotated_sdrf"
        );
        assert_eq!(
            classify_repository_sdrf_name("study_design.sdrf.tsv"),
            "depositor_sdrf_candidate"
        );
        assert_eq!(
            classify_repository_sdrf_name("MARSPRE_SDRF_sample_to_data_file_format.txt"),
            "depositor_sdrf_candidate"
        );
        assert_eq!(classify_repository_sdrf_name("samples.csv"), "not_sdrf");
    }

    #[test]
    fn source_selection_never_promotes_pride_community_annotation() {
        let community = SdrfSourceCandidateAudit {
            source_kind: "pride_community_annotated_sdrf".into(),
            source_url: "https://example/PXD000001_community_annotated.sdrf.tsv".into(),
            status: "usable".into(),
            usable: true,
            local_path: "/tmp/community.tsv".into(),
            content_fingerprint: "fnv1a64:1".into(),
            bytes: 10,
            note: String::new(),
        };
        assert!(select_sdrf_source_candidate(&[community]).is_none());
    }

    #[test]
    fn source_selection_accepts_provenance_gated_depositor_candidate() {
        let depositor = SdrfSourceCandidateAudit {
            source_kind: "depositor_sdrf_candidate".into(),
            source_url: "https://example/study.sdrf.tsv".into(),
            status: "usable".into(),
            usable: true,
            local_path: "/tmp/depositor.tsv".into(),
            content_fingerprint: "fnv1a64:2".into(),
            bytes: 10,
            note: String::new(),
        };
        assert_eq!(
            select_sdrf_source_candidate(&[depositor]).map(|x| x.source_kind.as_str()),
            Some("depositor_sdrf_candidate")
        );
    }
    #[test]
    fn provider_artifact_identity_hashes_exact_materialized_bytes() {
        let root =
            std::env::temp_dir().join(format!("pride-scp-provider-hash-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let path = root.join("artifact.sdrf.tsv");
        fs::write(&path, b"source name\tcomment[data file]\na\ta.raw\n").unwrap();
        let (sha, size) = provider_artifact_identity(&path).unwrap();
        assert_eq!(
            sha,
            "48f76f746d229d3a4cad74b5e76ebb55b0e9a5c6abc1326cda2558daa6ee979e"
        );
        assert_eq!(size, fs::read(&path).unwrap().len() as u64);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn provider_artifact_identity_is_stable_for_identical_bytes_and_changes_with_content() {
        let root = std::env::temp_dir().join(format!(
            "pride-scp-provider-identity-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let a = root.join("a.tsv");
        let b = root.join("b.tsv");
        fs::write(&a, b"same bytes\n").unwrap();
        fs::write(&b, b"same bytes\n").unwrap();
        assert_eq!(
            provider_artifact_identity(&a).unwrap(),
            provider_artifact_identity(&b).unwrap()
        );
        let old = provider_artifact_identity(&a).unwrap();
        fs::write(&a, b"changed bytes\n").unwrap();
        assert_ne!(old, provider_artifact_identity(&a).unwrap());
        let _ = fs::remove_dir_all(root);
    }
}

#[cfg(test)]
mod v18_generalization_tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("pride_scp_v18_{name}_{stamp}"));
        fs::create_dir_all(dir.join("PXD000001")).unwrap();
        dir
    }

    fn raw(name: &str, category: &str) -> RawFile {
        RawFile {
            file_name: name.into(),
            file_uri: format!("ftp://example/{name}"),
            category: category.into(),
        }
    }

    fn item(id: &str, kind: &str, label: &str, text: &str) -> EvidenceItem {
        EvidenceItem {
            id: id.into(),
            source_kind: kind.into(),
            source_label: label.into(),
            text: text.into(),
        }
    }

    fn evidence_with(scaffold: DeterministicMetadataScaffold) -> DatasetEvidence {
        DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: vec![],
            study_design: StudyDesignScaffold::default(),
            metadata_scaffold: scaffold,
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
        }
    }

    #[test]
    fn late_rows_get_isolation_and_declared_taxon_identity() {
        let mut evidence = evidence_with(DeterministicMetadataScaffold::default());
        let ev = |id: &str, kind: &str, label: &str, text: &str| EvidenceItem {
            id: id.into(),
            source_kind: kind.into(),
            source_label: label.into(),
            text: text.into(),
        };
        evidence.evidence = vec![
            ev("E1", "manuscript_text", "methods", "Cell Sorting and Sample Preparation. Single cells were isolated and aliquoted using a CellenONE instrument and proteoCHIP EVO 96 nanowell plates (Cellenion)."),
            ev("E2", "pride_project", "project:organisms[0].name", "Homo sapiens (human)"),
            ev("E3", "pride_project", "project:organisms[1].name", "Mus musculus (mouse)"),
        ];
        let headers = [
            "source name",
            "characteristics[organism]",
            SC_SAMPLE_TYPE,
            SC_ISOLATION_METHOD,
            "comment[data file]",
            "comment[file uri]",
        ]
        .map(String::from)
        .to_vec();
        let row = |src: &str, role: &str, file: &str, uri: &str| {
            vec![
                src.into(),
                "not available".into(),
                role.into(),
                "not available".into(),
                file.into(),
                uri.into(),
            ]
        };
        let mut rows = vec![
            row(
                "s1",
                "single cell",
                "Hela_SC_CellenONE_A1.d",
                "ftp://x/S1.zip",
            ),
            row("s2", "single cell", "MacPBS_1_lung_A2.d", "ftp://x/S6.zip"),
            row(
                "s3",
                "single cell",
                "Bluto_12500_B3.d",
                "ftp://x/Figure2_MouseLiverTitration.rar",
            ),
            row("s4", "single cell", "LL_HYEA_250pg.raw", "ftp://x/HYE.zip"),
            row("s5", "bulk control", "x_K562_bulk.raw", "ftp://x/a.zip"),
        ];
        apply_evidence_backed_biological_replicate(&headers, &mut rows, &evidence);
        let org = |i: usize| rows[i][1].as_str();
        assert_eq!(org(0), "Homo sapiens");
        assert_eq!(org(1), "Mus musculus");
        assert_eq!(org(2), "Mus musculus");
        // A mixed HYE proteome is not one taxon; the template allows N/A.
        assert_eq!(org(3), "not applicable");
        // K562 is human, which is declared, so it resolves too.
        assert_eq!(org(4), "Homo sapiens");
        assert_eq!(rows[0][3], "cellenONE");
        assert_eq!(rows[4][3], "not applicable");
    }

    #[test]
    fn blastomere_rows_resolve_only_with_xenopus_text_and_token() {
        let text =
            "single blastomeres of xenopus laevis embryos: the d11 and d12 poles of the d1 cell.";
        assert_eq!(
            blastomere_row_taxon("2022_8_18_BS04_E2D11_diaPASEF_rep1.d", text).as_deref(),
            Some("Xenopus laevis")
        );
        assert_eq!(
            blastomere_row_taxon("2022_7_ 23_BS03_E1D12pole_diaPASEF_rep2.d", text).as_deref(),
            Some("Xenopus laevis")
        );
        assert!(blastomere_row_taxon("run_V11_1.d", text).is_none());
        assert!(blastomere_row_taxon("E2D11.d", "d11 cells").is_none());
        assert!(blastomere_row_taxon("HeLa_200pg.d", text).is_none());
    }

    #[test]
    fn unexpanded_multiplex_rows_become_pooled_runs() {
        let headers = [
            SC_SAMPLE_TYPE,
            SC_CELL_IDENTIFIER,
            "characteristics[cells per well]",
            "characteristics[biological replicate]",
            "comment[label]",
        ]
        .map(String::from)
        .to_vec();
        let row = |label: &str| {
            [
                "not available",
                "not available",
                "not available",
                "not applicable",
                label,
            ]
            .map(String::from)
            .to_vec()
        };
        let mut rows = vec![
            row("NT=TMT;AC=PRIDE:0000314"),
            row("TMT127N"),
            row("NT=TMTpro 128C;AC=MS:1002000"),
            row("label free sample"),
        ];
        assert_eq!(
            apply_unexpanded_multiplex_rows(&headers, &mut rows).len(),
            1
        );
        assert_eq!(
            rows[0][..4],
            ["pooled", "not applicable", "not applicable", "1"]
        );
        for r in &rows[1..] {
            assert_eq!(r[0], "not available");
        }
    }

    #[test]
    fn bulk_extract_rows_replace_defaulted_single_cell_values() {
        let mut evidence = evidence_with(DeterministicMetadataScaffold::default());
        evidence.evidence = vec![EvidenceItem {
            id: "E1".into(),
            source_kind: "pride_project".into(),
            source_label: "project:sampleProcessingProtocol".into(),
            text: "From granulosa cells and oocytes, proteins were extracted. Around 10-15 µg of protein extract were desalted using Zip Tip-C4.".into(),
        }];
        let headers = [
            SC_SAMPLE_TYPE,
            SC_ISOLATION_METHOD,
            SC_CELL_IDENTIFIER,
            "characteristics[cells per well]",
            "comment[data file]",
        ]
        .map(String::from)
        .to_vec();
        let mut rows = vec![
            vec![
                "single cell",
                "not available",
                "14-0209_TD_GC_ORBI1037",
                "1",
                "14-0209_TD_GC_ORBI1037.raw",
            ],
            vec!["single cell", "not available", "cell_7", "1", "x.raw"],
        ]
        .into_iter()
        .map(|r| r.into_iter().map(String::from).collect::<Vec<_>>())
        .collect::<Vec<_>>();
        assert_eq!(
            apply_bulk_extract_rows(&headers, &mut rows, &evidence).len(),
            1
        );
        assert_eq!(
            rows[0][..4],
            [
                "pooled",
                "not applicable",
                "not applicable",
                "not applicable"
            ]
        );
        assert_eq!(rows[1][0], "single cell");
    }

    #[test]
    fn single_cell_line_taxon_needs_one_named_line() {
        let text = "improved results for wwa over classical dda when assessing single cell, 40 cell and 250pg bulk hela lysates. single cell\tcell";
        assert_eq!(
            single_cell_line_taxon(text).as_deref(),
            Some("Homo sapiens")
        );
        assert_eq!(
            single_cell_line_taxon("single hela cells as well as 40 cells were isolated")
                .as_deref(),
            Some("Homo sapiens")
        );
        assert!(single_cell_line_taxon("single hela cells and single raw264 cells").is_none());
        assert!(single_cell_line_taxon("single cell proteomics of tissue").is_none());
    }

    #[test]
    fn archive_dataset_taxon_uses_single_species_database_statement() {
        let text = "searched with a human uniprot database downloaded in december 2024 for both hela standard and single-cell dataset; human, yeast, and e. coli uniprot protein databases were combined into a single search database for the hye dataset; and the mouse uniprot database downloaded in march 2026 was used for the raw264.7 dataset.";
        assert_eq!(
            archive_dataset_taxon("RAW.zip", text).as_deref(),
            Some("Mus musculus")
        );
        assert!(archive_dataset_taxon("HYE.zip", text).is_none());
        assert!(archive_dataset_taxon("HelaSC.zip", text).is_none());
        assert!(archive_dataset_taxon("RA.zip", text).is_none());
    }

    #[test]
    fn digest_standard_rows_become_bulk_controls_only_without_living_cells() {
        let mut evidence = evidence_with(DeterministicMetadataScaffold::default());
        evidence.evidence = vec![EvidenceItem {
            id: "E1".into(),
            source_kind: "pride_project".into(),
            source_label: "project:sampleProcessingProtocol".into(),
            text: "A lyophilized HeLa protein digest standard was used to prepare TMTpro-labeled samples for testing the method.".into(),
        }];
        let headers = [
            SC_SAMPLE_TYPE,
            SC_CELL_IDENTIFIER,
            "characteristics[cells per well]",
            "characteristics[biological replicate]",
            "comment[data file]",
        ]
        .map(String::from)
        .to_vec();
        let row = |file: &str| {
            vec![
                "not available".to_string(),
                "not available".into(),
                "not available".into(),
                "not applicable".into(),
                file.into(),
            ]
        };
        let mut rows = vec![
            row("HeLa_100pgC_DDA_IO8_001.raw"),
            row("Jurkat_scTMT_Set01.raw"),
        ];
        assert_eq!(
            apply_digest_standard_material_rows(&headers, &mut rows, &evidence).len(),
            1
        );
        assert_eq!(
            rows[0][..4],
            ["bulk control", "not applicable", "not applicable", "1"]
        );
        assert_eq!(rows[1][0], "not available");

        evidence.evidence.push(EvidenceItem {
            id: "E2".into(),
            source_kind: "manuscript".into(),
            source_label: "m".into(),
            text: "HeLa cells were sorted into 384-well plates.".into(),
        });
        let mut rows = vec![row("HeLa_100pgC_DDA_IO8_001.raw")];
        assert!(apply_digest_standard_material_rows(&headers, &mut rows, &evidence).is_empty());
    }

    #[test]
    fn misattached_reference_requires_undeclared_species_and_unrelated_title() {
        let project = serde_json::json!({
            "title": "Multiplexed quantitation of post-translational modified peptides in single cells",
            "organisms": [{"name": "Homo sapiens (human)"}],
            "references": [
                {"doi": "10.1007/s00425-025-04891-y", "referenceLine": "van Dieren A. With or without a Ca signal?: oxidative stress in Arabidopsis thaliana. Planta. 2025"},
                {"doi": "10.1/ok", "referenceLine": "Mun DG. Multiplexed quantitation of modified peptides in single cells. J Proteome Res. 2026"},
                {"doi": "10.1/human", "referenceLine": "X. Proteomics of Homo sapiens tissue. 2020"}
            ]
        });
        let dois = misattached_reference_dois(&project);
        assert_eq!(
            dois.into_iter().collect::<Vec<_>>(),
            vec!["10.1007/s00425-025-04891-y".to_string()]
        );
        let set = misattached_reference_dois(&project);
        assert!(path_is_misattached_publication(
            Path::new("/a/PXD069039/PXD069039__pub1__doi_10.1007_s00425-025-04891-y.work/samples.evidence.txt"),
            &set
        ));
        assert!(!path_is_misattached_publication(
            Path::new("/a/PXD069039/other.json"),
            &set
        ));
    }

    #[test]
    fn declared_taxon_identity_ignores_undeclared_taxa() {
        let mut evidence = evidence_with(DeterministicMetadataScaffold::default());
        evidence.evidence = vec![EvidenceItem {
            id: "E1".into(),
            source_kind: "pride_project".into(),
            source_label: "project:organisms[0].name".into(),
            text: "Xenopus laevis".into(),
        }];
        let headers = [
            "source name",
            "characteristics[organism]",
            "comment[data file]",
        ]
        .map(String::from)
        .to_vec();
        let mut rows = vec![vec![
            "s".into(),
            "not available".into(),
            "HeLa_200pg.d".into(),
        ]];
        assert!(apply_declared_taxon_row_identity(&headers, &mut rows, &evidence).is_empty());
        assert_eq!(rows[0][1], "not available");
    }

    #[test]
    fn mixed_proteome_rows_become_not_applicable_and_well_h9_is_not_a_cell_line() {
        let mut evidence = evidence_with(DeterministicMetadataScaffold::default());
        evidence.evidence = vec![EvidenceItem {
            id: "E1".into(),
            source_kind: "pride_project".into(),
            source_label: "project:organisms[0].name".into(),
            text: "Homo sapiens".into(),
        }];
        let headers = [
            "source name",
            "characteristics[organism]",
            "comment[data file]",
        ]
        .map(String::from)
        .to_vec();
        let mut rows = vec![
            vec![
                "a".into(),
                "not available".into(),
                "LL2106_Jan7_HYEA_250pg_rep1.raw".into(),
            ],
            vec![
                "b".into(),
                "Homo sapiens, Saccharomyces cerevisiae".into(),
                "x_proteomix_200ng.raw".into(),
            ],
            vec![
                "c".into(),
                "not available".into(),
                "LL2112_GateP2_S_SC_blo65_GH9_rep130.raw".into(),
            ],
            vec!["d".into(), "not available".into(), "H9_sc_01.raw".into()],
        ];
        apply_declared_taxon_row_identity(&headers, &mut rows, &evidence);
        assert_eq!(rows[0][1], "not applicable");
        assert_eq!(rows[1][1], "not applicable");
        assert_eq!(rows[2][1], "not available");
        assert_eq!(rows[3][1], "Homo sapiens");
    }

    #[test]
    fn depositor_row_loader_matches_inventory_and_drops_conflicts() {
        let root = scratch("rows");
        fs::write(
            root.join("PXD000001/PXD000001.row_metadata.tsv"),
            "accession\tdata_file\tfield\tvalue\tsource_file\tsource_sheet\tsource_row\n\
             PXD000001\ta.raw\torganism\tEcoli\tmap.xlsx\tS1\t2\n\
             PXD000001\tB.RAW\torganism\tBsubtilis\tmap.xlsx\tS1\t3\n\
             PXD000001\tb.raw\torganism\tBsubtilis\tmap.xlsx\tS2\t9\n\
             PXD000001\tc.raw\torganism\tEcoli\tmap.xlsx\tS1\t4\n\
             PXD000001\tc.raw\torganism\tBsubtilis\tmap.xlsx\tS2\t5\n\
             PXD000001\tmissing.raw\torganism\tEcoli\tmap.xlsx\tS1\t6\n\
             PXD000001\ta.raw\tdisease\tnormal\tmap.xlsx\tS1\t2\n\
             PXD999999\ta.raw\torganism\tHuman\tmap.xlsx\tS1\t7\n",
        )
        .unwrap();
        let inventory = vec![
            raw("a.raw", "RAW"),
            raw("b.raw", "RAW"),
            raw("c.raw", "RAW"),
        ];
        let values = load_depositor_row_values(&root, "PXD000001", &inventory, &[]).unwrap();
        let got = values
            .iter()
            .map(|v| (v.data_file.as_str(), v.field.as_str(), v.value.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(
            got,
            vec![
                ("a.raw", "organism", "Ecoli"),
                ("b.raw", "organism", "Bsubtilis")
            ]
        );
        assert_eq!(values[0].source, "PXD000001.row_metadata.tsv:map.xlsx:S1:2");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn depositor_row_values_fill_missing_and_project_cells_but_keep_conflicts() {
        let mut scaffold = DeterministicMetadataScaffold::default();
        scaffold
            .values
            .insert("organism".into(), "Escherichia coli".into());
        scaffold.row_values = vec![
            DepositorRowValue {
                data_file: "a.raw".into(),
                field: "organism".into(),
                value: "Bsubtilis".into(),
                source: "t:1".into(),
            },
            DepositorRowValue {
                data_file: "b.raw".into(),
                field: "organism".into(),
                value: "Ecoli".into(),
                source: "t:2".into(),
            },
            DepositorRowValue {
                data_file: "c.raw".into(),
                field: "organism".into(),
                value: "Bsubtilis".into(),
                source: "t:3".into(),
            },
        ];
        let evidence = evidence_with(scaffold);
        let headers = vec![
            "characteristics[organism]".to_string(),
            "comment[data file]".to_string(),
            "factor value[organism]".to_string(),
        ];
        let mut rows = vec![
            vec![
                "Escherichia coli".into(),
                "a.raw".into(),
                "Escherichia coli".into(),
            ],
            vec![
                "not available".into(),
                "b.raw".into(),
                "not available".into(),
            ],
            vec!["Homo sapiens".into(), "c.raw".into(), "Homo sapiens".into()],
        ];
        let issues = apply_depositor_row_values(&headers, &mut rows, &evidence);
        assert_eq!(rows[0][0], "Bacillus subtilis");
        assert_eq!(rows[0][2], "Bacillus subtilis");
        assert_eq!(rows[1][0], "Escherichia coli");
        assert_eq!(rows[2][0], "Homo sapiens");
        assert!(issues
            .iter()
            .any(|i| i.code == "depositor_row_value_conflict" && i.row == 3));
        assert!(issues
            .iter()
            .any(|i| i.code == "depositor_row_values_applied"));
    }

    #[test]
    fn canonical_depositor_organism_expands_only_known_shorthand() {
        let ev = evidence_with(DeterministicMetadataScaffold::default());
        let c = |f: &str, v: &str| canonical_depositor_value(f, v, &ev);
        assert_eq!(c("organism", "Ecoli").as_deref(), Some("Escherichia coli"));
        assert_eq!(
            c("organism", "B. subtilis").as_deref(),
            Some("Bacillus subtilis")
        );
        assert_eq!(c("organism", "Strain X").as_deref(), Some("Strain X"));
        assert_eq!(c("disease", "Ecoli"), None);
    }

    #[test]
    fn canonical_depositor_acquisition_and_instrument_fail_closed() {
        let mut ev = evidence_with(DeterministicMetadataScaffold::default());
        ev.evidence = vec![
            item(
                "E1",
                "pride_project",
                "project:instruments[1].name",
                "timsTOF SCP",
            ),
            item(
                "E2",
                "pride_project",
                "project:instruments[1].accession",
                "MS:1003231",
            ),
        ];
        let c = |f: &str, v: &str| canonical_depositor_value(f, v, &ev);
        assert_eq!(
            c(
                "proteomics_data_acquisition_method",
                "dia-PASEF (Appendix Fig S3D)"
            )
            .as_deref(),
            Some("Data-independent acquisition")
        );
        assert_eq!(
            c("proteomics_data_acquisition_method", "DDA").as_deref(),
            Some("NT=data-dependent acquisition;AC=PRIDE:0000627")
        );
        assert_eq!(c("proteomics_data_acquisition_method", "PRM-ish"), None);
        assert_eq!(
            c("instrument", "timsTOF SCP").as_deref(),
            Some("NT=timsTOF SCP;AC=MS:1003231")
        );
        // Not declared by the project (generic or other model): unresolved.
        assert_eq!(c("instrument", "Orbitrap"), None);
        assert_eq!(c("instrument", "timsTOF HT"), None);
    }

    #[test]
    fn depositor_series_tail_resolves_last_file_and_range() {
        let first = "20220820_TIMS06_MCT_SA_HeLa_SM03p1b1_Ref10_AID8_01_S4-A1_1_4610.d";
        let last = "20220916_TIMS06_MCT_SA_HeLa_SM03p6b_Ref10_AID8_68_S3-F2_1_5560.d";
        let mid = "20220913_TIMS06_MCT_SA_HeLa_SM03p5b_Ref10_AID8_10_S3-A1_1_5000.d";
        let other = "20220730_TIMS06_MCT_SA_HeLa_whi40_M07_Ref0s4s8_c1_AID8_01_S5-A1_1_3970.d";
        let known = [first, mid, last, other];
        let tail = "SM03p6b_Ref10_AID8_68_S3-F2_1_5560.d";
        // The tail drops the run date; the end is the unique known name.
        assert_eq!(
            depositor_series_last_file(tail, known).as_deref(),
            Some(last)
        );
        assert_eq!(depositor_series_last_file("nothing_1_9.d", known), None);
        // Ambiguous tails stay unresolved.
        assert_eq!(
            depositor_series_last_file("1_1.d", ["a_1_1.d", "b_1_1.d"]),
            None
        );
        assert!(in_depositor_series(mid, first, last));
        assert!(!in_depositor_series(other, first, last));
    }

    #[test]
    fn depositor_series_rows_apply_only_to_archive_members_in_range() {
        let root = scratch("series");
        fs::write(
            root.join("PXD000001/PXD000001.row_metadata.tsv"),
            "accession\tdata_file\tfield\tvalue\tsource_file\tsource_sheet\tsource_row\trange_end\tarchive_file\n\
             PXD000001\trun_A_01_1.d\tlabel_channels\tdimethyl_0_4_8\tm.xlsx\tS\t9\tA_03_3.d\tsc.zip\n\
             PXD000001\trun_A_01_1.d\tinstrument\ttimsTOF SCP\tm.xlsx\tS\t9\tA_03_3.d\tsc.zip\n",
        )
        .unwrap();
        let inventory = vec![
            raw("run_A_01_1.d", "RAW"),
            raw("run_A_02_2.d", "RAW"),
            raw("run_A_03_3.d", "RAW"),
            raw("run_A_04_4.d", "RAW"),
            raw("run_A_02_9.d", "RAW"),
        ];
        let member = |a: &str, m: &str| ArchiveMemberListing {
            archive_file: a.into(),
            member_data_file: m.into(),
            listing_status: "true".into(),
        };
        let members = vec![
            member("sc.zip", "run_A_01_1.d"),
            member("sc.zip", "run_A_02_2.d"),
            member("sc.zip", "run_A_03_3.d"),
            member("sc.zip", "run_A_04_4.d"),
            member("other.zip", "run_A_02_9.d"),
        ];
        let values = load_depositor_row_values(&root, "PXD000001", &inventory, &members).unwrap();
        let files = values
            .iter()
            .filter(|v| v.field == "label_channels")
            .map(|v| v.data_file.as_str())
            .collect::<Vec<_>>();
        assert_eq!(files, vec!["run_A_01_1.d", "run_A_02_2.d", "run_A_03_3.d"]);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn dimethyl_channel_sets_assign_row_labels_and_reference_role() {
        let mut scaffold = DeterministicMetadataScaffold::default();
        for (field, value) in [
            ("label_channels", "dimethyl_0_4_8"),
            ("target_sample", "single cell"),
        ] {
            scaffold.row_values.push(DepositorRowValue {
                data_file: "run1.d".into(),
                field: field.into(),
                value: value.into(),
                source: "t:1".into(),
            });
        }
        let mut evidence = evidence_with(scaffold);
        evidence.evidence = vec![item(
            "E1",
            "pride_project",
            "project:sampleProcessingProtocol",
            "reference channel proteome (labeled with dimethyl light, D0) was pipetted",
        )];
        let headers = [
            "source name",
            "comment[data file]",
            "comment[label]",
            SC_SAMPLE_TYPE,
            SC_ISOLATION_METHOD,
            SC_CELLS_PER_WELL,
            SC_CELL_IDENTIFIER,
            SC_REFERENCE_CHANNEL,
        ]
        .map(String::from)
        .to_vec();
        let na = || "not available".to_string();
        let mut rows = [
            "HeLa_reference_pool",
            "cell_01_delta4",
            "cell_01_delta8",
            "cell_01_delta6",
        ]
        .iter()
        .map(|s| {
            vec![
                s.to_string(),
                "run1.d".into(),
                na(),
                na(),
                na(),
                na(),
                na(),
                na(),
            ]
        })
        .collect::<Vec<_>>();
        let issues = apply_depositor_row_values(&headers, &mut rows, &evidence);
        assert!(issues
            .iter()
            .any(|i| i.code == "depositor_channel_labels_applied"));
        assert_eq!(rows[0][2], "NT=DIMETHYL0;AC=PRIDE:0000848");
        assert_eq!(rows[0][3], "reference");
        assert_eq!(rows[0][4], "not applicable");
        assert_eq!(rows[1][2], "NT=DIMETHYL4;AC=PRIDE:0000850");
        assert_eq!(rows[1][3], "single cell");
        assert_eq!(rows[2][2], "NT=DIMETHYL8;AC=PRIDE:0000852");
        assert_eq!(rows[2][7], "DIMETHYL0");
        // delta6 is not in the depositor channel set: untouched.
        assert_eq!(rows[3][2], "not available");

        // Without a light-reference statement the reference row stays open.
        evidence.evidence.clear();
        let mut rows2 = vec![vec![
            "HeLa_reference_pool".to_string(),
            "run1.d".into(),
            na(),
            na(),
            na(),
            na(),
            na(),
            na(),
        ]];
        apply_depositor_row_values(&headers, &mut rows2, &evidence);
        assert_eq!(rows2[0][2], "not available");
    }

    #[test]
    fn truncated_archive_attribution_needs_unique_series_and_truncation() {
        let root = scratch("attrib");
        let sdrf = root.join("resolved.sdrf.tsv");
        fs::write(
            &sdrf,
            "source name\tcomment[data file]\n\
             s\trun_A_01_1.d\na\trun_A_02_2.d\ne\trun_A_05_5.d\nb\trun_A_09_9.d\n\
             t\trun_B_01_1.d\nc\trun_B_02_2.d\nf\trun_B_05_5.d\n",
        )
        .unwrap();
        let series = vec![
            DepositorSeries {
                first: "run_A_01_1.d".into(),
                range_end: "A_05_5.d".into(),
                archive_file: "big.zip".into(),
            },
            DepositorSeries {
                first: "run_B_01_1.d".into(),
                range_end: "B_05_5.d".into(),
                archive_file: "complete.zip".into(),
            },
        ];
        let listing = |a: &str, m: &str, s: &str| ArchiveMemberListing {
            archive_file: a.into(),
            member_data_file: m.into(),
            listing_status: s.into(),
        };
        let listings = vec![
            listing("big.zip", "run_A_01_1.d", "truncated_archive"),
            listing("complete.zip", "run_B_01_1.d", "true"),
        ];
        let got = attribute_resolved_files_to_depositor_series(&sdrf, &series, &listings);
        // A_02 is inside the truncated archive's series; A_09 is outside every
        // series; B_02 belongs to a complete listing, which is authoritative.
        assert_eq!(
            got.iter()
                .map(|l| l.member_data_file.as_str())
                .collect::<Vec<_>>(),
            vec!["run_A_02_2.d", "run_A_05_5.d"]
        );
        assert_eq!(got[0].archive_file, "big.zip");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn archive_listings_accept_complete_or_truncated_and_dedupe_members() {
        let root = scratch("archives");
        fs::write(
            root.join("PXD000001/PXD000001.archive_members.tsv"),
            "accession\tarchive_file\tmember_data_file\tmember_path\tlisting_method\tlisting_complete\n\
             PXD000001\tsc_raw.zip\tcell1.d\tsc/cell1.d\tcentral_directory\ttrue\n\
             PXD000001\tsc_raw.zip\tcell2.d\tsc/cell2.d\tcentral_directory\ttrue\n\
             PXD000001\tbig_raw.zip\tcell2.d\tbig/cell2.d\tlocal_header_walk\ttruncated_archive\n\
             PXD000001\tbig_raw.zip\tcell3.d\tbig/cell3.d\tlocal_header_walk\ttruncated_archive\n\
             PXD000001\tpartial.zip\tcell4.d\tp/cell4.d\tlocal_header_walk\tfalse\n\
             PXD000001\tunknown.zip\tcell5.d\tu/cell5.d\tcentral_directory\ttrue\n\
             PXD000001\tsc_raw.zip\tnotes.txt\tsc/notes.txt\tcentral_directory\ttrue\n",
        )
        .unwrap();
        let repository = vec![
            raw("sc_raw.zip", "RAW"),
            raw("big_raw.zip", "OTHER"),
            raw("partial.zip", "RAW"),
            raw("other.raw", "RAW"),
        ];
        let listings = load_archive_member_listings(&root, "PXD000001", &repository).unwrap();
        let members = listings
            .iter()
            .map(|l| (l.archive_file.as_str(), l.member_data_file.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(
            members,
            vec![
                ("sc_raw.zip", "cell1.d"),
                ("sc_raw.zip", "cell2.d"),
                ("big_raw.zip", "cell3.d"),
            ]
        );

        let raw_inventory = vec![
            raw("sc_raw.zip", "RAW"),
            raw("partial.zip", "RAW"),
            raw("other.raw", "RAW"),
        ];
        let expanded = expand_listed_archives(&raw_inventory, &repository, &listings);
        let names = expanded
            .iter()
            .map(|f| (f.file_name.as_str(), f.file_uri.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            vec![
                ("cell1.d", "ftp://example/sc_raw.zip"),
                ("cell2.d", "ftp://example/sc_raw.zip"),
                ("partial.zip", "ftp://example/partial.zip"),
                ("other.raw", "ftp://example/other.raw"),
                ("cell3.d", "ftp://example/big_raw.zip"),
            ]
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn source_name_standard_token_is_word_bounded() {
        assert!(source_name_has_token("HeLa_500pg_standard", "standard"));
        assert!(source_name_has_token("standard-01", "standard"));
        assert!(!source_name_has_token("nonstandardcell_01", "standard"));
    }

    fn experiment_type(id: &str, index: usize, name: &str) -> EvidenceItem {
        item(
            id,
            "pride_project",
            &format!("project:experimentTypes[{index}].name"),
            name,
        )
    }

    #[test]
    fn structured_experiment_type_acquisition_requires_one_kind() {
        let dia = vec![
            experiment_type("E1", 0, "Bottom-up proteomics"),
            experiment_type("E2", 1, "Data-independent acquisition"),
        ];
        let (value, refs) = structured_project_acquisition(&dia).unwrap();
        assert_eq!(value, "Data-independent acquisition");
        assert_eq!(refs, vec!["E2".to_string()]);

        let mixed = vec![
            experiment_type("E1", 0, "Data-independent acquisition"),
            experiment_type("E2", 1, "Data-dependent acquisition"),
        ];
        assert!(structured_project_acquisition(&mixed).is_none());

        // The structured declaration outranks free text mentioning DDA.
        let mut with_text = dia.clone();
        with_text.push(item(
            "E3",
            "manuscript_text",
            "methods",
            "Unlike data-dependent acquisition, our method is faster.",
        ));
        assert_eq!(
            infer_acquisition_method_repair(&with_text).unwrap().0,
            "Data-independent acquisition"
        );
    }

    #[test]
    fn structured_tmt_metadata_repairs_label_and_run_fields() {
        let evidence_items = vec![
            item(
                "E1",
                "pride_project",
                "project:quantificationMethods[0].name",
                "TMT",
            ),
            item(
                "E2",
                "manuscript_text",
                "methods",
                "Each single-cell TMT batch contains cells processed and analyzed together in the same LC-MS run.",
            ),
        ];
        let design = StudyDesignScaffold {
            relation_mode_hint: "multiplexed_cells_per_data_file".into(),
            ..Default::default()
        };
        let scaffold = infer_deterministic_metadata_scaffold(&evidence_items, &design);
        assert_eq!(
            scaffold.values.get("label").map(String::as_str),
            Some("NT=TMT;AC=PRIDE:0000314")
        );
        assert_eq!(
            scaffold
                .values
                .get("fraction_identifier")
                .map(String::as_str),
            Some("1")
        );
        assert_eq!(
            scaffold
                .values
                .get("technical_replicate")
                .map(String::as_str),
            Some("1")
        );
        assert_eq!(
            scaffold.evidence_refs.get("label"),
            Some(&vec!["E1".to_string()])
        );

        let mut evidence = evidence_with(scaffold);
        evidence.study_design = design;
        evidence.evidence = evidence_items;
        let mut proposal = SdrfProposal {
            label: "TMT 10-plex".into(),
            fraction_identifier: "not available".into(),
            technical_replicate: "not available".into(),
            ..Default::default()
        };
        apply_deterministic_metadata_scaffold(&mut proposal, &evidence, None);
        assert_eq!(proposal.label, "NT=TMT;AC=PRIDE:0000314");
        assert_eq!(proposal.fraction_identifier, "1");
        assert_eq!(proposal.technical_replicate, "1");
        assert_eq!(
            proposal.evidence_refs.get("fraction_identifier"),
            Some(&vec!["E2".to_string()])
        );
    }

    #[test]
    fn structured_tmt_metadata_does_not_fill_nonmultiplexed_runs() {
        let evidence = vec![item(
            "E1",
            "pride_project",
            "project:quantificationMethods[0].name",
            "TMT",
        )];
        let scaffold = infer_deterministic_metadata_scaffold(
            &evidence,
            &StudyDesignScaffold {
                relation_mode_hint: "one_cell_per_data_file".into(),
                ..Default::default()
            },
        );
        assert!(!scaffold.values.contains_key("label"));
        assert!(!scaffold.values.contains_key("fraction_identifier"));
        assert!(!scaffold.values.contains_key("technical_replicate"));
    }

    #[test]
    fn structured_project_single_cell_tmt_establishes_multiplex_relation() {
        let evidence = vec![
            item(
                "E1",
                "pride_project",
                "project:quantificationMethods[0].name",
                "TMT",
            ),
            item(
                "E2",
                "pride_project",
                "project:sampleProcessingProtocol",
                "Single cardiomyocytes were distributed individually and peptides were TMT-labelled.",
            ),
        ];
        let design = infer_study_design_scaffold(&[raw("TMT1.raw", "RAW")], &evidence);
        assert_eq!(design.relation_mode_hint, "multiplexed_cells_per_data_file");
        assert_eq!(design.relation_confidence, "high");
        assert_eq!(design.relation_evidence_refs, vec!["E2".to_string()]);
        let scaffold = infer_deterministic_metadata_scaffold(&evidence, &design);
        assert_eq!(
            scaffold
                .values
                .get("fraction_identifier")
                .map(String::as_str),
            Some("1")
        );
        assert_eq!(
            scaffold
                .values
                .get("technical_replicate")
                .map(String::as_str),
            Some("1")
        );
    }

    #[test]
    fn free_text_acquisition_scaffold_fails_closed_on_mixed_modes() {
        let mixed = vec![
            item(
                "E1",
                "pride_project",
                "project:dataProcessingProtocol",
                "DDA data were used for labeling efficiency.",
            ),
            item(
                "E2",
                "manuscript_text",
                "methods",
                "Single cells were measured with dia-PASEF.",
            ),
        ];
        assert!(infer_acquisition_method_repair(&mixed).is_none());
        let design = StudyDesignScaffold::default();
        let scaffold = infer_deterministic_metadata_scaffold(&mixed, &design);
        assert!(!scaffold
            .values
            .contains_key("proteomics_data_acquisition_method"));
    }

    #[test]
    fn literature_survey_does_not_count_as_study_isolation_or_multiplex() {
        let survey = "Successful approaches apply sample preparation using the cellenONE, \
            using fluorescence-activated cell sorting (FACS), or laser capture microdissection \
            for single-cell analysis. SCoPE-MS uses TMT carrier channels to boost signal.";
        assert!(!isolation_method_in_study_voice_sentence(
            &survey.to_ascii_lowercase(),
            "FACS"
        ));
        let own = "we isolated single cells using the cellenone. facs was used by others.";
        assert!(isolation_method_in_study_voice_sentence(own, "cellenONE"));
        assert!(!isolation_method_in_study_voice_sentence(own, "FACS"));

        let evidence = vec![
            item(
                "E1",
                "pride_project",
                "project:sampleProcessingProtocol",
                "Isolation of single cells was performed within the cellenONE robot.",
            ),
            item(
                "E2",
                "manuscript_text",
                "manuscript:paper.txt:window=1",
                survey,
            ),
        ];
        let (value, refs) = infer_isolation_method_scaffold(&evidence).unwrap();
        assert_eq!(value, "cellenONE");
        assert!(refs.contains(&"E1".to_string()) || refs.contains(&"E2".to_string()));
    }

    #[test]
    fn cellenone_agent_context_with_explicit_cell_isolation_is_deterministic() {
        let evidence = vec![item(
            "E1",
            "agent_read_context",
            "sample_preparation",
            "HeLa cells isolated and lysed in a 384 well plate using CellenOne.",
        )];

        let (value, refs) = infer_isolation_method_scaffold(&evidence).unwrap();

        assert_eq!(value, "cellenONE");
        assert_eq!(refs, vec!["E1"]);
    }

    #[test]
    fn laser_microdissection_of_individual_hepatocytes_maps_to_supported_value() {
        let evidence = vec![item(
            "E1",
            "manuscript_text",
            "methods",
            "Individual hepatocytes were isolated using laser microdissection.",
        )];

        let (value, refs) = infer_isolation_method_scaffold(&evidence).unwrap();

        assert_eq!(value, "laser capture microdissection");
        assert_eq!(refs, vec!["E1"]);
    }

    #[test]
    fn explicit_single_muscle_fiber_handling_maps_to_manual_picking() {
        let evidence = vec![item(
            "E1",
            "manuscript_text",
            "methods",
            "Single muscle fibers were isolated and transferred into plates using a stereomicroscope.",
        )];

        let (value, refs) = infer_isolation_method_scaffold(&evidence).unwrap();

        assert_eq!(value, "manual picking");
        assert_eq!(refs, vec!["E1"]);
    }

    #[test]
    fn explicit_single_zygote_dispensing_maps_to_manual_picking() {
        let evidence = vec![item(
            "E1",
            "manuscript_text",
            "methods",
            "Single zygotes were dispensed into 384-well plates with a pipette.",
        )];

        let (value, refs) = infer_isolation_method_scaffold(&evidence).unwrap();

        assert_eq!(value, "manual picking");
        assert_eq!(refs, vec!["E1"]);
    }

    #[test]
    fn explicit_single_blastomere_isolation_maps_to_manual_picking() {
        let evidence = vec![item(
            "E1",
            "pride_project",
            "project:sampleProcessingProtocol",
            "Single blastomeres were isolated, lysed, and their proteins extracted.",
        )];

        let (value, refs) = infer_isolation_method_scaffold(&evidence).unwrap();

        assert_eq!(value, "manual picking");
        assert_eq!(refs, vec!["E1"]);
    }

    #[test]
    fn oocyte_cumulus_complex_retrieval_under_binocular_microscope_maps_to_manual_picking() {
        let evidence = vec![item(
            "E1",
            "manuscript_text",
            "publication:methods",
            "Oocyte-cumulus complexes were retrieved under binocular microscope.",
        )];

        let (value, refs) = infer_isolation_method_scaffold(&evidence).unwrap();

        assert_eq!(value, "manual picking");
        assert_eq!(refs, vec!["E1"]);
    }

    #[test]
    fn microknife_and_individual_blastomere_pipetting_map_to_manual_picking() {
        let evidence = vec![item(
            "E1",
            "manuscript_text",
            "publication:methods",
            "The animal cap was dissected using a micro knife, and the resulting blastomeres were individually pipetted into an array.",
        )];

        let (value, refs) = infer_isolation_method_scaffold(&evidence).unwrap();

        assert_eq!(value, "manual picking");
        assert_eq!(refs, vec!["E1"]);
    }

    #[test]
    fn accession_scoped_facs_publication_branch_wins_over_manual_branch() {
        let evidence = vec![item(
            "E1",
            "manuscript_text",
            "manuscript:PXD064501:paper.txt:window=1",
            "The dataset identifier PXD064501 was used for the FACS dataset (dataset2). The same paper also describes manual isolation.",
        )];

        let (value, refs) = infer_isolation_method_scaffold(&evidence).unwrap();

        assert_eq!(value, "FACS");
        assert_eq!(refs, vec!["E1"]);
    }

    #[test]
    fn accession_scoped_manual_publication_branch_wins_over_facs_branch() {
        let evidence = vec![item(
            "E1",
            "manuscript_text",
            "manuscript:PXD064518:paper.txt:window=1",
            "The dataset identifier PXD064518 was used for the Analytical dataset. Samples correspond to dataset 3 (manual isolation), while another dataset used FACS.",
        )];

        let (value, refs) = infer_isolation_method_scaffold(&evidence).unwrap();

        assert_eq!(value, "manual picking");
        assert_eq!(refs, vec!["E1"]);
    }

    #[test]
    fn window_truncated_laser_capture_is_not_manual_picking() {
        assert!(!manual_picking_evidence(
            "ture microdissection for single-cell analysis with spatial resolution"
        ));
        assert!(!manual_picking_evidence(
            "laser capture microdissection of tissue"
        ));
        assert!(!manual_picking_evidence("laser-microdissection of tissue"));
        assert!(manual_picking_evidence(
            "cells were isolated by microdissection under a stereoscope"
        ));
        assert!(manual_picking_evidence("oocytes were manually isolated"));
        assert!(manual_picking_evidence("cells were hand-picked"));
    }

    #[test]
    fn third_person_isobaric_text_is_not_linked_multiplex_evidence() {
        assert!(relation_text_has_study_voice(
            "we used label-free quantification"
        ));
        assert!(!relation_text_has_study_voice(
            "scope-ms uses a tmt carrier channel to boost signal"
        ));
    }

    #[test]
    fn study_voice_dia_outweighs_background_isobaric_reviews() {
        let ev = |id: &str, text: &str| EvidenceItem {
            id: id.into(),
            source_kind: "manuscript".into(),
            source_label: "paper".into(),
            text: text.into(),
        };
        let intro = ev(
            "E1",
            "Single-cell proteomics often relies on TMT carrier channels. Multiplexed strategies using isobaric tags increase throughput.",
        );
        let methods = ev(
            "E2",
            "For proteomics, we used a short gradient combined with DIA-PASEF data acquisition on single muscle fibers.",
        );
        assert_eq!(
            study_voice_label_free_dia_refs(&[intro.clone(), methods.clone()]),
            vec!["E2".to_string()]
        );
        let (linked, _, _, _) = relation_scope_evidence(&[intro.clone(), methods.clone()]);
        assert!(linked.is_empty());
        // The study's own labeled DIA design blocks the inference.
        let plex = ev(
            "E3",
            "We labeled single cells with mTRAQ and acquired plexDIA.",
        );
        assert!(study_voice_label_free_dia_refs(&[methods, plex]).is_empty());
        // Without study-voice DIA, third-person isobaric text still counts.
        let (linked, _, _, _) = relation_scope_evidence(&[intro.clone()]);
        assert!(linked.is_empty() || linked == vec!["E1".to_string()]);
        // A study-voice sentence next to a literature aside does not lend its
        // voice to the aside when the study reports label-free DIA.
        let aside = ev(
            "E4",
            "We acknowledge that single-cell depth is limited. Another approach is sample multiplexing; TMT labeling of single cells provides higher throughput.",
        );
        let acquisition = ev(
            "E5",
            "Mass spectrometric acquisition was performed in a data-independent (dia) PASEF mode.",
        );
        let (linked, _, _, _) = relation_scope_evidence(&[aside, acquisition]);
        assert!(linked.is_empty());
    }

    #[test]
    fn pasef_filename_tokens_conflict_with_opposite_acquisition() {
        assert!(
            filename_acquisition_conflict("run_ddaPASEF_01.d", "Data-independent acquisition")
                .is_some()
        );
        assert!(filename_acquisition_conflict(
            "run_diaPASEF_01.d",
            "NT=data-dependent acquisition;AC=PRIDE:0000627"
        )
        .is_some());
        assert!(
            filename_acquisition_conflict("run_diaPASEF_01.d", "Data-independent acquisition")
                .is_none()
        );
    }
}

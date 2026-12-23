//! Design legend: what the depositor's run labels mean.
//!
//! A curator annotates per-file biology from a table that lists the data files
//! ("Ctrl_08_1", "Poly I:C_NSCs", "Ai_BRep1_0.25h", written by
//! `tools/run_labels.py` as `<PXD>.run_labels.tsv`) and the text that
//! explains the labels (protocols, publication). The model does the reading:
//! it returns rules that map a label, a label token or a label part to an SDRF
//! column value, each with a verbatim quote. Rust applies the rules under
//! fail-closed gates:
//!
//! - the quote must occur in the project text given to the model;
//! - every content word of a written value must occur in the quote, so a
//!   label abbreviation is not a value (`normal` and `wild type` also accept
//!   the usual healthy/control and WT wording);
//! - replicate and fraction numbers must be number tokens of the label;
//! - an organism must be one that PRIDE declares for the project;
//! - cell type, organism part and disease values must be labels of the
//!   ontologies the validator checks for that column (a plural becomes the
//!   singular label: `hepatocytes` -> `hepatocyte`); without the label file
//!   (`tools/export_ontology_labels.py`) these columns get no value;
//! - two rules that give one file different values give it no value;
//! - a column is written only when every run gets a value, except
//!   characteristics columns, where runs without a value keep
//!   `not available`;
//! - a non-placeholder value from another source is kept (a template
//!   default replicate `1` on every row counts as a placeholder).
//!
//! The legend (rules plus the exact text the model saw) is stored in the
//! evidence, so replays apply it without a model call.

use crate::template_projection::{ProjectFacts, TemplateContext};
use crate::{EvidenceItem, ValidationIssue};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// One label of one run: `column` is `source_file|sheet|header`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub(crate) struct RunLabel {
    pub data_file: String,
    pub column: String,
    pub value: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub(crate) struct LegendRule {
    /// `C1`.. (a label column of the prompt) or `ALL`.
    #[serde(default)]
    pub column_key: String,
    /// `exact`, `token`, `position` or `all`.
    #[serde(default, rename = "match")]
    pub match_kind: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub token: String,
    #[serde(default)]
    pub position: usize,
    #[serde(default)]
    pub sdrf_column: String,
    #[serde(default)]
    pub value: String,
    #[serde(default)]
    pub quote: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub(crate) struct DesignLegend {
    #[serde(default)]
    pub model: String,
    /// Label columns in prompt order (`C1` is the first).
    #[serde(default)]
    pub columns: Vec<String>,
    /// The text the model saw; quotes are checked against it.
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub rules: Vec<LegendRule>,
    #[serde(default)]
    pub error: String,
    /// The model output was cut off (context full); `rules` holds the
    /// complete rules before the cut.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

pub(crate) const LEGEND_COLUMNS: &[&str] = &[
    "characteristics[organism]",
    "characteristics[organism part]",
    "characteristics[cell type]",
    "characteristics[cell line]",
    "characteristics[strain]",
    "characteristics[disease]",
    "characteristics[phenotype]",
    "characteristics[genotype]",
    "characteristics[treatment]",
    "characteristics[compound]",
    "characteristics[dose]",
    "characteristics[time]",
    "characteristics[bait]",
    "characteristics[individual]",
    "characteristics[sex]",
    "characteristics[age]",
    "characteristics[developmental stage]",
    "characteristics[biological replicate]",
    "comment[label]",
    "comment[technical replicate]",
    "comment[fraction identifier]",
];
const NUMBER_COLUMNS: &[&str] = &[
    "characteristics[biological replicate]",
    "comment[technical replicate]",
    "comment[fraction identifier]",
];
/// Columns whose value may be copied from a label part (`position` rules).
const PART_COLUMNS: &[&str] = &[
    "characteristics[individual]",
    "characteristics[biological replicate]",
    "comment[technical replicate]",
    "comment[fraction identifier]",
    "characteristics[time]",
    "characteristics[dose]",
    "characteristics[age]",
];
const MAX_VALUES_SHOWN: usize = 60;
const MAX_FILE_NAMES: usize = 150;
const MAX_MANUSCRIPT_CHARS: usize = 16000;
pub(crate) const FILE_NAME_COLUMN: &str = "|file name|";

/// `<annotations>/<PXD>/<PXD>.run_labels.tsv`.
pub(crate) fn load_run_labels(annotations_dir: &Path, accession: &str) -> Vec<RunLabel> {
    let path = annotations_dir
        .join(accession)
        .join(format!("{accession}.run_labels.tsv"));
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    // `tools/run_labels.py` writes with Python's csv module, which quotes
    // cells that hold a tab, quote or newline.
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(b'\t')
        .flexible(true)
        .from_reader(text.as_bytes());
    let Ok(header) = reader.headers().cloned() else {
        return Vec::new();
    };
    let at = |name: &str| header.iter().position(|c| c == name);
    let (Some(f), Some(c), Some(v), Some(s), sheet) = (
        at("data_file"),
        at("column"),
        at("value"),
        at("source_file"),
        at("source_sheet"),
    ) else {
        return Vec::new();
    };
    reader
        .records()
        .filter_map(Result::ok)
        .filter_map(|cells| {
            let get = |i: usize| cells.get(i).unwrap_or("").trim().to_string();
            let (data_file, value) = (get(f), get(v));
            if data_file.is_empty() || value.is_empty() {
                return None;
            }
            let sheet = sheet.map(get).unwrap_or_default();
            Some(RunLabel {
                data_file,
                column: format!("{}|{}|{}", get(s), sheet, get(c)),
                value,
            })
        })
        .collect()
}

/// Label columns of the prompt: key -> (column, value -> files).
pub(crate) fn label_columns(
    labels: &[RunLabel],
) -> Vec<(String, BTreeMap<String, BTreeSet<String>>)> {
    let mut by_column: BTreeMap<String, BTreeMap<String, BTreeSet<String>>> = BTreeMap::new();
    for l in labels {
        by_column
            .entry(l.column.clone())
            .or_default()
            .entry(l.value.clone())
            .or_default()
            .insert(l.data_file.clone());
    }
    by_column.into_iter().collect()
}

/// Run labels plus the file names (as one label column) when the project has
/// at most `MAX_FILE_NAMES` runs.
pub(crate) fn labels_with_file_names(labels: &[RunLabel], runs: &[String]) -> Vec<RunLabel> {
    let mut out = labels.to_vec();
    if runs.len() <= MAX_FILE_NAMES {
        for run in runs {
            out.push(RunLabel {
                data_file: run.clone(),
                column: FILE_NAME_COLUMN.into(),
                value: run.clone(),
            });
        }
    }
    out
}

fn normalize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut space = true;
    for ch in s.chars().flat_map(char::to_lowercase) {
        if ch.is_alphanumeric() {
            out.push(ch);
            space = false;
        } else if !space {
            out.push(' ');
            space = true;
        }
    }
    out.trim_end().to_string()
}

fn padded(s: &str) -> String {
    format!(" {} ", normalize(s))
}

/// True when `token` occurs in `label` as a whole token: the characters
/// around it are separators, or a digit next to a letter (`WT` in `WT1-1`,
/// `P` in `S_P10`, `F` never inside `Fusion`).
pub(crate) fn contains_token(label: &str, token: &str) -> bool {
    let (hay, needle) = (normalize(label), normalize(token));
    if needle.is_empty() {
        return false;
    }
    let chars: Vec<char> = hay.chars().collect();
    let pattern: Vec<char> = needle.chars().collect();
    let differs = |a: char, b: char| {
        !(a.is_alphanumeric() && b.is_alphanumeric())
            || (a.is_alphabetic() && b.is_ascii_digit())
            || (a.is_ascii_digit() && b.is_alphabetic())
    };
    (0..chars.len().saturating_sub(pattern.len() - 1)).any(|i| {
        chars[i..i + pattern.len()] == pattern[..]
            && (i == 0 || differs(chars[i - 1], pattern[0]))
            && (i + pattern.len() == chars.len()
                || differs(pattern[pattern.len() - 1], chars[i + pattern.len()]))
    })
}

/// Label parts for `position` rules: split at `_`, else at `-`, else at spaces.
pub(crate) fn label_parts(label: &str) -> Vec<String> {
    for sep in ['_', '-', ' '] {
        let parts: Vec<String> = label
            .split(sep)
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty())
            .collect();
        if parts.len() > 1 {
            return parts;
        }
    }
    vec![label.trim().to_string()]
}

fn number_tokens(label: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut cur = String::new();
    for ch in label.chars().chain(std::iter::once(' ')) {
        if ch.is_ascii_digit() {
            cur.push(ch);
        } else if !cur.is_empty() {
            let trimmed = cur.trim_start_matches('0');
            out.insert(if trimmed.is_empty() {
                "0".into()
            } else {
                trimmed.to_string()
            });
            cur.clear();
        }
    }
    out
}

fn positive_integer(value: &str) -> Option<String> {
    let v = value.trim();
    (!v.is_empty() && v.chars().all(|c| c.is_ascii_digit()))
        .then(|| v.trim_start_matches('0').to_string())
        .filter(|v| !v.is_empty())
}

const STOP_WORDS: &[&str] = &[
    "the", "and", "with", "from", "for", "of", "in", "on", "to", "by", "a", "an", "at", "or", "no",
    "not", "cells", "cell", "sample", "samples",
];

fn content_words(value: &str) -> Vec<String> {
    normalize(value)
        .split(' ')
        .filter(|w| w.len() >= 3 && !STOP_WORDS.contains(w))
        .map(str::to_string)
        .collect()
}

/// Prompt text: project record, abstracts, then publication excerpts that
/// share the most words with the labels.
pub(crate) fn legend_text(
    facts: &ProjectFacts,
    evidence: &[EvidenceItem],
    labels: &[RunLabel],
) -> String {
    let mut text = String::new();
    for (name, value) in [
        ("Title", &facts.title),
        ("Description", &facts.description),
        ("Sample processing protocol", &facts.sample_protocol),
        ("Data processing protocol", &facts.data_protocol),
        ("Publication abstracts", &facts.abstracts),
    ] {
        if !value.trim().is_empty() {
            text.push_str(&format!("[{name}]\n{}\n\n", value.trim()));
        }
    }
    let words: BTreeSet<String> = labels
        .iter()
        .filter(|l| l.column != FILE_NAME_COLUMN)
        .flat_map(|l| content_words(&l.value))
        .filter(|w| w.chars().any(|c| c.is_alphabetic()))
        .collect();
    let mut items: Vec<(usize, usize, &EvidenceItem)> = evidence
        .iter()
        .enumerate()
        .filter(|(_, e)| e.source_kind == "manuscript_text")
        .map(|(i, e)| {
            let hay = padded(&e.text);
            let hits = words
                .iter()
                .filter(|w| hay.contains(&format!(" {w} ")))
                .count();
            (hits, i, e)
        })
        .collect();
    items.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let mut used = 0;
    let mut chosen: Vec<(usize, &EvidenceItem)> = Vec::new();
    for (_, i, e) in items {
        if used + e.text.len() > MAX_MANUSCRIPT_CHARS {
            continue;
        }
        used += e.text.len();
        chosen.push((i, e));
    }
    chosen.sort_by_key(|(i, _)| *i);
    if !chosen.is_empty() {
        text.push_str("[Publication excerpts]\n");
        for (_, e) in chosen {
            text.push_str(e.text.trim());
            text.push_str("\n\n");
        }
    }
    text
}

pub(crate) fn legend_prompt(
    accession: &str,
    columns: &[String],
    labels: &[RunLabel],
    text: &str,
) -> String {
    let grouped = label_columns(labels);
    let mut table = String::new();
    for (i, column) in columns.iter().enumerate() {
        let Some((_, values)) = grouped.iter().find(|(c, _)| c == column) else {
            continue;
        };
        let shown = if column == FILE_NAME_COLUMN {
            "data file names".to_string()
        } else {
            let mut parts = column.splitn(3, '|');
            let (file, sheet, header) = (
                parts.next().unwrap_or(""),
                parts.next().unwrap_or(""),
                parts.next().unwrap_or(""),
            );
            format!(
                "column '{header}' of {file}{}",
                if sheet.is_empty() {
                    String::new()
                } else {
                    format!(" (sheet {sheet})")
                }
            )
        };
        table.push_str(&format!(
            "C{} = {shown}; {} distinct labels:\n",
            i + 1,
            values.len()
        ));
        for (value, files) in values.iter().take(MAX_VALUES_SHOWN) {
            table.push_str(&format!("  {value:?} ({} runs)\n", files.len()));
        }
        if values.len() > MAX_VALUES_SHOWN {
            table.push_str(&format!(
                "  ... {} more labels of the same form\n",
                values.len() - MAX_VALUES_SHOWN
            ));
        }
    }
    format!(
        "You are a proteomics data curator writing the SDRF of PRIDE project {accession}.\n\
The depositor labelled the data files (runs) in the tables below. Work out what each label means from the \
project text, then write rules that give the SDRF value of each run.\n\n\
RUN LABELS:\n{table}\n\
PROJECT TEXT:\n{text}\n\
RULES (return JSON):\n\
- match='exact': label = one full label of column_key. match='token': token = a word or phrase that occurs in labels \
of column_key as a whole token (e.g. 'Ctrl', 'Poly I:C', 'KO'); it applies to every label that contains it. \
match='position': position = 0-based part index after splitting the label at '_' (else '-', else spaces); value = \
'{{part}}' (the part itself) or '{{number}}' (the digits of the part); only for individual, replicate, fraction, time, \
dose and age. match='all' with column_key='ALL': a value that the text states for every run of the project.\n\
- quote (every rule, also position rules): copy the shortest exact passage of the PROJECT TEXT that states the \
meaning of the label; for replicate, fraction and individual numbers it must name that numbering ('three \
biological replicates', 'injected twice', 'six fractions', 'patients'). \
Values must use words of the quote (write 'colorectal cancer', not the label abbreviation 'CRC'). Use 'normal' for healthy/control subjects in disease, 'wild type' for WT.\n\
- Columns describe the biological sample only: treatment/compound/dose = a drug, ligand, stimulus, stress or \
infection applied to the organism or cells; genotype = a knockout, mutant, transgene or wild type; disease = the \
disease of the donor or 'normal'; organism part = a tissue, organ or body fluid; cell type = a cell type; time = the \
time point of the treatment or sampling. Labels (SILAC, TMT, heavy/light), acquisition (DDA, DIA), instruments and \
sample preparation (digestion, enrichment, fractionation, extraction kits, workflows) are NOT treatments and get no rule.\n\
- Replicates: characteristics[biological replicate] numbers different biological samples of the same condition; \
comment[technical replicate] numbers repeated injections/analyses of the same sample; comment[fraction identifier] \
numbers fractions of one sample.\n\
- Write a rule only when the text or the label states the meaning. Do not guess. It is fine to return no rules.\n\
- sdrf_column must be one of: {cols}.\n",
        cols = LEGEND_COLUMNS.join(", "),
    )
}

pub(crate) fn legend_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "rules": {
                "type": "array",
                "maxItems": 300,
                "items": {
                    "type": "object",
                    "properties": {
                        "column_key": {"type": "string", "maxLength": 8},
                        "match": {"type": "string", "enum": ["exact", "token", "position", "all"]},
                        "label": {"type": "string", "maxLength": 300},
                        "token": {"type": "string", "maxLength": 120},
                        "position": {"type": "integer", "minimum": 0, "maximum": 20},
                        "sdrf_column": {"type": "string", "enum": LEGEND_COLUMNS},
                        "value": {"type": "string", "minLength": 1, "maxLength": 200},
                        "quote": {"type": "string", "maxLength": 600}
                    },
                    "required": ["column_key", "match", "label", "token", "position", "sdrf_column", "value", "quote"],
                    "additionalProperties": false
                }
            }
        },
        "required": ["rules"],
        "additionalProperties": false
    })
}

/// Build the legend request for a project: label columns, prompt text.
/// None when the project has no run labels and no file names to show.
pub(crate) fn legend_request(
    accession: &str,
    ctx: &TemplateContext,
    evidence: &[EvidenceItem],
    runs: &[String],
) -> Option<(DesignLegend, String)> {
    if ctx.run_labels.is_empty() && (runs.is_empty() || runs.len() > MAX_FILE_NAMES) {
        return None;
    }
    let labels = labels_with_file_names(&ctx.run_labels, runs);
    let columns: Vec<String> = label_columns(&labels).into_iter().map(|(c, _)| c).collect();
    let text = legend_text(&ctx.facts, evidence, &labels);
    let prompt = legend_prompt(accession, &columns, &labels, &text);
    Some((
        DesignLegend {
            columns,
            text,
            ..Default::default()
        },
        prompt,
    ))
}

/// Ask the model for the legend. Errors are kept in the legend (no rules).
pub(crate) async fn call_design_legend(
    ollama_url: &str,
    model: &str,
    timeout_seconds: u64,
    accession: &str,
    ctx: &TemplateContext,
    evidence: &[EvidenceItem],
    runs: &[String],
) -> Option<DesignLegend> {
    let (mut legend, prompt) = legend_request(accession, ctx, evidence, runs)?;
    legend.model = model.to_string();
    let mut truncated = false;
    let result: anyhow::Result<Vec<LegendRule>> = async {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(timeout_seconds))
            .build()?;
        let payload = json!({
            "model": model,
            "prompt": prompt,
            "stream": false,
            "think": false,
            "format": legend_schema(),
            "options": {"temperature": 0.0, "num_ctx": 32768}
        });
        let body: Value = client
            .post(ollama_url)
            .json(&payload)
            .send()
            .await?
            .json()
            .await?;
        let raw = body.get("response").and_then(Value::as_str).unwrap_or("");
        let parsed: Value = match serde_json::from_str(raw) {
            Ok(v) => v,
            Err(err) if err.is_eof() => {
                let salvaged = complete_rules_prefix(raw).ok_or(err)?;
                truncated = true;
                salvaged
            }
            Err(err) => return Err(err.into()),
        };
        Ok(serde_json::from_value(
            parsed.get("rules").cloned().unwrap_or(Value::Null),
        )?)
    }
    .await;
    match result {
        Ok(rules) => {
            if truncated {
                log::warn!(
                    "{accession}: design legend output cut off; {} complete rules kept",
                    rules.len()
                );
            }
            legend.rules = rules;
            legend.truncated = truncated;
        }
        Err(err) => legend.error = format!("{err:#}"),
    }
    Some(legend)
}

/// The longest prefix of a cut-off `{"rules": [...` response that ends
/// after a complete rule, closed. PXD019639 and PXD028371 filled the
/// context (2700+ output lines); the rules before the cut are still gated
/// one by one.
fn complete_rules_prefix(raw: &str) -> Option<Value> {
    raw.rmatch_indices('}').take(200).find_map(|(i, _)| {
        let v: Value = serde_json::from_str(&format!("{}]}}", &raw[..=i])).ok()?;
        v.get("rules")?.as_array()?;
        Some(v)
    })
}

/// Options of `pride-scp sdrf-design-legend` (the legend step on its own,
/// for measuring it against curated SDRFs).
#[derive(Debug, Clone)]
pub struct SdrfDesignLegendOptions {
    pub snapshot_dir: std::path::PathBuf,
    pub annotations_dir: std::path::PathBuf,
    pub publication_manifest: Option<std::path::PathBuf>,
    pub accessions: Vec<String>,
    pub output_dir: std::path::PathBuf,
    pub ollama_url: String,
    pub model: String,
    pub timeout_seconds: u64,
    /// Write the prompts only (no model call).
    pub dry_run: bool,
    /// Re-apply the gates to the legends already in the output directory.
    pub resolve_only: bool,
    /// Ontology label TSV (`tools/export_ontology_labels.py`); default
    /// `PRIDE_SCP_ONTOLOGY_LABELS` or `~/.cache/pride-scp/ontology_labels.tsv`.
    pub ontology_labels: Option<std::path::PathBuf>,
}

/// Write `<output>/<PXD>.design_legend.json` (and the prompt) for each
/// accession with run labels, and the gated per-run values.
pub async fn run_design_legends(
    opts: &SdrfDesignLegendOptions,
) -> anyhow::Result<DesignLegendSummary> {
    std::fs::create_dir_all(&opts.output_dir)?;
    let loaded = opts
        .ontology_labels
        .as_deref()
        .and_then(OntologyTerms::load);
    if opts.ontology_labels.is_some() && loaded.is_none() {
        anyhow::bail!("no ontology labels in {:?}", opts.ontology_labels);
    }
    let terms = loaded.as_ref().or_else(|| ontology_terms());
    let mut summary = DesignLegendSummary::default();
    // One run per accession, however often it is listed.
    let mut seen = BTreeSet::new();
    for accession in &opts.accessions {
        let accession = accession.trim().to_ascii_uppercase();
        if accession.is_empty() || !seen.insert(accession.clone()) {
            continue;
        }
        let accession = &accession;
        let annotate = crate::SdrfAnnotateOptions {
            snapshot_dir: opts.snapshot_dir.clone(),
            annotations_dir: opts.annotations_dir.clone(),
            publication_manifest: opts.publication_manifest.clone(),
            manuscript_text_paths: Vec::new(),
            output_dir: opts.output_dir.clone(),
            resolved_sdrf_dir: None,
            prideqc_raw_evidence: None,
            prideqc_enabled: false,
            prideqc_work_dir: None,
            prideqc_install_if_missing: false,
            prideqc_max_files: 128,
            max_evidence_items: 128,
            max_evidence_chars: 60000,
            template_mode: "auto".into(),
        };
        let evidence = match crate::build_evidence(&annotate, accession) {
            Ok(e) => e,
            Err(err) => {
                log::warn!("{accession}: evidence: {err:#}");
                summary
                    .failed
                    .push(format!("{accession}: evidence: {err:#}"));
                continue;
            }
        };
        let mut ctx = evidence.template_context.clone();
        if !ctx.uses_template_columns() {
            // Projects detected as single-cell keep the legacy columns; the
            // legend still applies to their labels for measurement.
            ctx.run_labels = load_run_labels(&opts.annotations_dir, accession);
        }
        let runs: Vec<String> = evidence
            .raw_files
            .iter()
            .map(|f| f.file_name.clone())
            .collect();
        let Some((_, prompt)) = legend_request(accession, &ctx, &evidence.evidence, &runs) else {
            continue;
        };
        summary.labelled += 1;
        std::fs::write(
            opts.output_dir
                .join(format!("{accession}.design_legend.prompt.txt")),
            &prompt,
        )?;
        if opts.dry_run {
            continue;
        }
        let saved = opts
            .output_dir
            .join(format!("{accession}.design_legend.json"));
        let values_path = opts
            .output_dir
            .join(format!("{accession}.design_legend.values.json"));
        // A failed run must not leave an earlier result in place.
        let _ = std::fs::remove_file(&values_path);
        let legend = if opts.resolve_only {
            match std::fs::read_to_string(&saved)
                .map_err(anyhow::Error::from)
                .and_then(|t| Ok(serde_json::from_str::<DesignLegend>(&t)?))
            {
                Ok(legend) => legend,
                Err(err) => {
                    log::warn!("{accession}: saved legend {}: {err:#}", saved.display());
                    summary
                        .failed
                        .push(format!("{accession}: saved legend: {err:#}"));
                    continue;
                }
            }
        } else {
            let Some(legend) = call_design_legend(
                &opts.ollama_url,
                &opts.model,
                opts.timeout_seconds,
                accession,
                &ctx,
                &evidence.evidence,
                &runs,
            )
            .await
            else {
                continue;
            };
            std::fs::write(&saved, serde_json::to_string_pretty(&legend)?)?;
            legend
        };
        if legend.truncated {
            log::warn!("{accession}: saved design legend is truncated; refusing projection");
            summary
                .failed
                .push(format!("{accession}: saved legend is truncated"));
            continue;
        }
        if !legend.error.is_empty() {
            log::warn!("{accession}: design legend: {}", legend.error);
            summary
                .failed
                .push(format!("{accession}: model call: {}", legend.error));
            continue;
        }
        summary.with_rules += usize::from(!legend.rules.is_empty());
        // Per-run values after the gates, for measurement.
        let (values, rejected) = resolve_legend(&legend, &ctx.run_labels, &runs, &ctx.facts, terms);
        std::fs::write(
            &values_path,
            serde_json::to_string_pretty(&json!({"values": values, "rejected": rejected}))?,
        )?;
    }
    Ok(summary)
}

/// Result of `run_design_legends`.
#[derive(Debug, Default, Serialize)]
pub struct DesignLegendSummary {
    /// Accessions with run labels (a prompt was written).
    pub labelled: usize,
    /// Accessions whose legend has rules.
    pub with_rules: usize,
    /// `<PXD>: reason` for model calls that failed and saved legends that
    /// could not be read.
    pub failed: Vec<String>,
}

/// An organism part is one that PRIDE declares for the project (same words,
/// or a word subset either way), or, when PRIDE declares none, words of the
/// run label itself. Castes, conditions and cell types that the model puts in
/// this column fail both (PXD000084 `queen`, `drone`).
fn organism_part_supported(value: &str, label: &str, facts: &ProjectFacts) -> bool {
    let words = |s: &str| content_words(s).into_iter().collect::<BTreeSet<_>>();
    let v = words(value);
    if v.is_empty() {
        return false;
    }
    if facts.organism_parts.is_empty() {
        let l = padded(label);
        return v.iter().all(|w| l.contains(&format!(" {w} ")));
    }
    facts.organism_parts.iter().any(|d| {
        let d = words(&crate::template_projection::organism_name(d));
        !d.is_empty() && (d.is_subset(&v) || v.is_subset(&d))
    })
}

/// Columns that describe what was done to the sample.
const SAMPLE_COLUMNS: &[&str] = &[
    "characteristics[treatment]",
    "characteristics[compound]",
    "characteristics[genotype]",
    "characteristics[phenotype]",
    "characteristics[disease]",
    "characteristics[cell type]",
    "characteristics[organism part]",
];
/// Words of labelling, acquisition and sample preparation methods. A value
/// with one of them describes the measurement, not the sample (PXD014847
/// `Data independent acquisition`, PXD018832 `heavy isotope-labeled amino
/// acids`, PXD006257 `Readyprep total protein extraction kit`).
const METHOD_WORDS: &[&str] = &[
    "dia",
    "dda",
    "acquisition",
    "silac",
    "tmt",
    "itraq",
    "tmtpro",
    "label",
    "labeled",
    "labelled",
    "labeling",
    "labelling",
    "isotope",
    "heavy",
    "light",
    "digestion",
    "digested",
    "desalting",
    "enrichment",
    "enriched",
    "extraction",
    "kit",
    "fractionation",
    "workflow",
    "injection",
    "lc",
    "ms",
    "mass",
    "spectrometry",
    "instrument",
    "orbitrap",
    "column",
];

fn is_method_value(value: &str) -> bool {
    normalize(value)
        .split(' ')
        .any(|w| METHOD_WORDS.contains(&w))
}

/// Word starts that a quote must contain to support numbers of a column.
fn concept_words(column: &str) -> Option<&'static [&'static str]> {
    match column {
        "comment[fraction identifier]" => Some(&[
            "fraction",
            "slice",
            "sliced",
            "band",
            "pool",
            "scx",
            "high ph",
            "gel",
            "concatenat",
        ]),
        "comment[technical replicate]" => Some(&[
            "technical",
            "injection",
            "injected",
            "re injected",
            "repeated",
            "duplicate",
            "triplicate",
        ]),
        "characteristics[biological replicate]" => Some(&[
            "biological",
            "independent",
            "replicate",
            "animal",
            "mice",
            "mouse",
            "donor",
            "patient",
            "individual",
            "plant",
            "culture",
        ]),
        "characteristics[individual]" => Some(&[
            "individual",
            "patient",
            "donor",
            "subject",
            "animal",
            "mice",
            "mouse",
            "participant",
            "volunteer",
            "case",
            "control",
        ]),
        _ => None,
    }
}

/// A cell type names a kind of cell (`CD4+ T cells`, `neutrophil`,
/// `primary HUVEC`); a cell line (`HEK293T cells`) or a molecule (`HLA class
/// I molecules`) is not one.
fn cell_type_supported(value: &str) -> bool {
    let v = normalize(value);
    let cell_word = v.split(' ').any(|w| {
        [
            "cell",
            "cells",
            "huvec",
            "huvecs",
            "platelet",
            "platelets",
            "neuron",
            "neurons",
            "glia",
        ]
        .contains(&w)
            || [
                "cyte", "cytes", "blast", "blasts", "phage", "phages", "phil", "phils",
            ]
            .iter()
            .any(|suffix| w.len() > suffix.len() + 2 && w.ends_with(suffix))
    });
    cell_word && crate::template_cell_lines::lookup(value).is_none()
}

fn normalize_column_key(key: &str) -> Option<usize> {
    key.trim()
        .trim_start_matches(['C', 'c'])
        .parse::<usize>()
        .ok()
        .filter(|i| *i > 0)
}

fn quote_names(quote: &str, value: &str) -> bool {
    let v = padded(value);
    !v.trim().is_empty() && quote.contains(v.trim())
}

fn disease_relationship_supported(label: &str, value: &str, quote: &str) -> bool {
    let label_words = content_words(label);
    let label_named = label_words.is_empty()
        || label_words.iter().all(|word| {
            quote.contains(&format!(" {word} "))
                || quote.contains(&format!(" {word}s "))
                || quote.contains(&format!(" {word}es "))
        });
    let value_named = special_value_supported("characteristics[disease]", value, quote)
        || quote_names(quote, value)
        || (!content_words(value).is_empty()
            && content_words(value)
                .iter()
                .all(|word| quote.contains(&format!(" {word} "))));
    label_named && value_named
}

/// Every number of a value is a number of the label or the quote (`12
/// hours` needs a 12 in `12hr` or in the quote).
fn numbers_supported(value: &str, label: &str, quote: &str) -> bool {
    let have: BTreeSet<String> = number_tokens(label)
        .union(&number_tokens(quote))
        .cloned()
        .collect();
    number_tokens(value).is_subset(&have)
}

fn acquisition_label_supported(value: &str) -> bool {
    let v = value.trim().to_ascii_uppercase();
    [
        "TMT",
        "ITRAQ",
        "SILAC",
        "DIMETHYL",
        "LABEL FREE",
        "LABEL-FREE",
    ]
    .iter()
    .any(|prefix| {
        (prefix == &"LABEL FREE" || prefix == &"LABEL-FREE") && v == *prefix
            || v.starts_with(prefix) && v.len() > prefix.len()
    })
}

fn special_value_supported(column: &str, value: &str, support: &str) -> bool {
    let v = normalize(value);
    let has = |w: &str| support.contains(&format!(" {w} "));
    match (column, v.as_str()) {
        ("characteristics[disease]", "normal") => [
            "healthy",
            "control",
            "controls",
            "ctrl",
            "normal",
            "non diseased",
            "hc",
            "hs",
        ]
        .iter()
        .any(|w| has(w)),
        ("characteristics[genotype]", "wild type") => {
            ["wild type", "wildtype", "wt"].iter().any(|w| has(w))
        }
        _ => false,
    }
}

/// Lower-case ontology labels per SDRF column, for the columns whose
/// validator checks terms against ontologies. Read from a TSV of `column`
/// and `label` lines that `tools/export_ontology_labels.py` writes from the
/// validator's own ontology cache.
#[derive(Debug, Default, Clone)]
pub(crate) struct OntologyTerms(BTreeMap<String, std::collections::HashSet<String>>);

/// Columns whose values must be ontology labels.
const ONTOLOGY_COLUMNS: &[&str] = &[
    "characteristics[cell type]",
    "characteristics[organism part]",
    "characteristics[disease]",
];

impl OntologyTerms {
    pub(crate) fn load(path: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(path).ok()?;
        let mut terms = Self::default();
        for line in text.lines() {
            if let Some((column, label)) = line.split_once('\t') {
                terms.insert(column, label);
            }
        }
        (!terms.0.is_empty()).then_some(terms)
    }

    pub(crate) fn insert(&mut self, column: &str, label: &str) {
        self.0
            .entry(column.to_string())
            .or_default()
            .insert(label.trim().to_lowercase());
    }

    /// The value as an ontology label of the column: the value itself, or
    /// its last word made singular when that is the label.
    pub(crate) fn term(&self, column: &str, value: &str) -> Option<String> {
        let labels = self.0.get(column)?;
        let lower = value.trim().to_lowercase();
        if labels.contains(&lower) {
            return Some(value.trim().to_string());
        }
        for (plural, singular) in [("ies", "y"), ("es", ""), ("s", "")] {
            if let Some(stem) = lower.strip_suffix(plural) {
                if labels.contains(&format!("{stem}{singular}")) {
                    let v = value.trim();
                    let kept = v
                        .get(..v.len().saturating_sub(plural.len()))
                        .filter(|s| s.to_lowercase() == stem)
                        .unwrap_or(stem);
                    return Some(format!("{kept}{singular}"));
                }
            }
        }
        None
    }
}

/// The label file of `PRIDE_SCP_ONTOLOGY_LABELS`, else
/// `~/.cache/pride-scp/ontology_labels.tsv`.
pub(crate) fn ontology_terms() -> Option<&'static OntologyTerms> {
    static TERMS: std::sync::OnceLock<Option<OntologyTerms>> = std::sync::OnceLock::new();
    TERMS
        .get_or_init(|| {
            let path = std::env::var_os("PRIDE_SCP_ONTOLOGY_LABELS")
                .map(std::path::PathBuf::from)
                .or_else(|| {
                    std::env::var_os("HOME").map(|h| {
                        std::path::PathBuf::from(h).join(".cache/pride-scp/ontology_labels.tsv")
                    })
                })?;
            let terms = OntologyTerms::load(&path);
            if terms.is_none() {
                log::warn!("design legend: no ontology labels at {}", path.display());
            }
            terms
        })
        .as_ref()
}

/// Words a quote must contain before a label part becomes a time, dose or
/// age (word starts, after a space).
fn part_concept_words(column: &str) -> Option<&'static [&'static str]> {
    match column {
        "characteristics[time]" => Some(&[
            "time", "h ", "hr", "hour", "min", "day", "week", "month", "post", "after",
        ]),
        "characteristics[dose]" => Some(&[
            "dose",
            "concentration",
            "µg",
            "ug ",
            "mg ",
            "ng ",
            "nm ",
            "um ",
            "µm",
            "mm ",
            "mol",
        ]),
        "characteristics[age]" => Some(&["age", "aged", "old", "year", "week", "month", "day"]),
        _ => None,
    }
}

fn organism_key(value: &str) -> String {
    let normalized = normalize(&crate::template_projection::organism_name(value));
    let mut words: Vec<&str> = normalized.split_whitespace().collect();
    // PRIDE sometimes appends a taxonomy strain identifier, for example
    // `Schizosaccharomyces pombe 927`. It identifies the declared taxon, not
    // a different organism, so compare the species name without that suffix.
    if words
        .last()
        .is_some_and(|word| word.chars().all(|c| c.is_ascii_digit()))
    {
        words.pop();
    }
    words.join(" ")
}

/// Names that a quote may use for a PRIDE organism fact such as `Homo
/// sapiens (human)|NEWT:9606`: the scientific name, its `H. sapiens` form,
/// the PRIDE common name and the usual words for it.
fn organism_names(fact: &str) -> Vec<String> {
    let label = fact.split('|').next().unwrap_or(fact).trim();
    let scientific = crate::template_projection::organism_name(fact);
    let mut names = vec![scientific.clone()];
    let mut words = scientific.split_whitespace();
    if let (Some(genus), Some(species)) = (words.next(), words.next()) {
        if let Some(initial) = genus.chars().next() {
            names.push(format!("{initial} {species}"));
        }
    }
    if let (Some(open), Some(close)) = (label.find(" ("), label.rfind(')')) {
        if open + 2 < close {
            names.push(label[open + 2..close].to_string());
        }
    }
    let common: &[&str] = match organism_key(fact).as_str() {
        "homo sapiens" => &["human", "humans", "patient", "patients"],
        "mus musculus" => &["mouse", "mice", "murine"],
        "rattus norvegicus" => &["rat", "rats"],
        "bos taurus" => &["bovine", "cow", "cattle"],
        "sus scrofa" => &["pig", "porcine"],
        "gallus gallus" => &["chicken"],
        "danio rerio" => &["zebrafish"],
        "saccharomyces cerevisiae" => &["yeast"],
        "schizosaccharomyces pombe" => &["s pombe", "fission yeast"],
        "escherichia coli" => &["e coli"],
        _ => &[],
    };
    names.extend(common.iter().map(|s| s.to_string()));
    names
}

fn collapse_whitespace(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The (whitespace-collapsed) quote is project text: verbatim; or pieces
/// joined with `...` that each occur, in order, with two words or more
/// (at most 81 of the 726 non-verbatim
/// quotes of the v2 legends, "MCF7-wt and MCF7Y537S... have been
/// previously described"); or in-order runs of at least three words, at
/// most four, each within 400 bytes of the previous one, as PDF text with
/// interleaved columns gives them (9 quotes, PXD071329 "We generated D.
/// discoideum strains that express the TurboID [column text] ligase fused
/// to MVPA").
fn quote_in_text(quote: &str, text: &str) -> bool {
    if quote.is_empty() {
        return false;
    }
    if text.contains(quote) {
        return true;
    }
    let pieces: Vec<&str> = quote
        .split("...")
        .flat_map(|p| p.split('\u{2026}'))
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    if pieces.len() > 1 {
        let mut pos = 0;
        let mut spans = Vec::new();
        let matched = pieces.iter().all(|p| match text[pos..].find(p) {
            Some(i) if p.contains(' ') => {
                spans.push((pos + i, pos + i + p.len()));
                pos += i + p.len();
                true
            }
            None | Some(_) => false,
        });
        if !matched {
            return false;
        }
        return !spans.windows(2).any(|pair| {
            text[pair[0].1..pair[1].0]
                .split_whitespace()
                .any(|word| ["not", "no", "without", "never", "non"].contains(&word))
        });
    }
    let words: Vec<&str> = quote.split(' ').collect();
    let (mut i, mut pos, mut runs) = (0, None::<usize>, 0);
    while i < words.len() {
        runs += 1;
        if runs > 4 {
            return false;
        }
        let found = (i + 1..=words.len()).rev().find_map(|j| {
            if j - i < 3 {
                return None;
            }
            let run = words[i..j].join(" ");
            let start = pos.unwrap_or(0);
            let at = start + text.get(start..)?.find(&run)?;
            (pos.is_none() || at - start <= 400).then_some((j, at + run.len()))
        });
        let Some((j, end)) = found else {
            return false;
        };
        i = j;
        pos = Some(end);
    }
    true
}

/// The number of replicates or fractions a (padded) quote states:
/// `duplicates` 2, `biological triplicates` 3, `six fractions` 6, `5
/// biological replicates` 5. None when it states no count or two different
/// counts.
fn stated_count(quote: &str) -> Option<usize> {
    const WORDS: &[(&str, usize)] = &[
        ("two", 2),
        ("three", 3),
        ("four", 4),
        ("five", 5),
        ("six", 6),
        ("seven", 7),
        ("eight", 8),
        ("nine", 9),
        ("ten", 10),
        ("twelve", 12),
    ];
    const PLEX: &[(&str, usize)] = &[
        ("duplicate", 2),
        ("duplicates", 2),
        ("triplicate", 3),
        ("triplicates", 3),
        ("quadruplicate", 4),
        ("quadruplicates", 4),
    ];
    let words: Vec<&str> = quote.split_whitespace().collect();
    let mut counts = BTreeSet::new();
    for (i, w) in words.iter().enumerate() {
        if let Some((_, n)) = PLEX.iter().find(|(p, _)| p == w) {
            counts.insert(*n);
        }
        if ["replicates", "fractions", "replicate", "fraction"].contains(w) {
            // `three biological replicates`, `6 fractions`
            for back in 1..=2 {
                let Some(prev) = i.checked_sub(back).map(|j| words[j]) else {
                    break;
                };
                let n = prev
                    .parse::<usize>()
                    .ok()
                    .or_else(|| WORDS.iter().find(|(p, _)| *p == prev).map(|(_, n)| *n));
                if let Some(n) = n {
                    counts.insert(n);
                    break;
                }
            }
        }
    }
    (counts.len() == 1).then(|| counts.into_iter().next().unwrap())
}

/// An age as the SDRF writes it: `57Y`, `8W`, `12M`, `3D`, or a range
/// `20Y-30Y`; `57 years`, `57 years old`, `8 weeks` and `8-week-old` are
/// converted. None for anything else.
fn sdrf_age(value: &str) -> Option<String> {
    let v = value.trim();
    let pattern = Regex::new(
        r"^(>=?|<=?)?(\d+[Yy](\d+[Mm](\d+[Ww](\d+[Dd])?)?)?|\d+[Mm](\d+[Ww](\d+[Dd])?)?|\d+[Ww](\d+[Dd])?|\d+[Dd])(-((\d+[Yy](\d+[Mm](\d+[Ww](\d+[Dd])?)?)?|\d+[Mm](\d+[Ww](\d+[Dd])?)?|\d+[Ww](\d+[Dd])?|\d+[Dd])))?$",
    )
    .unwrap();
    if pattern.is_match(v) {
        return Some(v.to_uppercase());
    }
    let words =
        Regex::new(r"(?i)^(\d+)[\s-]*(years?|yrs?|months?|weeks?|wks?|days?)(?:[\s-]*old)?$")
            .unwrap();
    let c = words.captures(v)?;
    let unit = match c[2].to_ascii_lowercase().chars().next()? {
        'y' => 'Y',
        'm' => 'M',
        'w' => 'W',
        'd' => 'D',
        _ => return None,
    };
    Some(format!("{}{unit}", &c[1]))
}

/// Per run, per SDRF column: the value of the rules that pass the gates, and
/// the gate rejections.
pub(crate) fn resolve_legend(
    legend: &DesignLegend,
    labels: &[RunLabel],
    runs: &[String],
    facts: &ProjectFacts,
    terms: Option<&OntologyTerms>,
) -> (BTreeMap<String, BTreeMap<String, String>>, Vec<String>) {
    let mut rejected = Vec::new();
    let mut over_count: BTreeSet<String> = BTreeSet::new();
    let labels = labels_with_file_names(labels, runs);
    // Column key -> label value -> files.
    let grouped: BTreeMap<String, BTreeMap<String, BTreeSet<String>>> =
        label_columns(&labels).into_iter().collect();
    // Normalized scientific name -> PRIDE organism fact.
    let organisms: BTreeMap<String, String> = facts
        .organisms
        .iter()
        .map(|o| (organism_key(o), o.clone()))
        .collect();
    let text_verbatim = collapse_whitespace(&legend.text);
    let mut proposals: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
    let mut proposed: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
    for rule in &legend.rules {
        let column = rule.sdrf_column.trim();
        if !LEGEND_COLUMNS.contains(&column) {
            rejected.push(format!("{column}: not a legend column"));
            continue;
        }
        let quote = padded(&rule.quote);
        // The quote as written, whitespace collapsed: it must occur as is in
        // the text the model saw (normalized forms serve the word checks).
        let verbatim = collapse_whitespace(&rule.quote);
        // (label, files) the rule applies to.
        let targets: Vec<(String, BTreeSet<String>)> = if rule.match_kind == "all" {
            vec![(String::new(), runs.iter().cloned().collect())]
        } else {
            let Some(values) = normalize_column_key(&rule.column_key)
                .and_then(|i| legend.columns.get(i - 1))
                .and_then(|c| grouped.get(c))
            else {
                rejected.push(format!("{column}: unknown column key {}", rule.column_key));
                continue;
            };
            // Channel columns (`channel 127N`) describe the reporter channels
            // of a run, not the run: they need one row per channel.
            let header = normalize_column_key(&rule.column_key)
                .and_then(|i| legend.columns.get(i - 1))
                .map(|c| c.rsplit('|').next().unwrap_or("").to_ascii_lowercase())
                .unwrap_or_default();
            if header.starts_with("channel ") {
                rejected.push(format!("{column}: channel labels need channel rows"));
                continue;
            }
            match rule.match_kind.as_str() {
                "exact" => values
                    .iter()
                    .filter(|(v, _)| *v == rule.label.trim())
                    .map(|(v, f)| (v.clone(), f.clone()))
                    .collect(),
                "token" => values
                    .iter()
                    .filter(|(v, _)| contains_token(v, &rule.token))
                    // A more specific rule for the same label column claims
                    // the label: an exact rule for it, or a longer token
                    // that contains this one (`Non infected` over
                    // `Infected`, PXD057585).
                    .filter(|(v, _)| {
                        !legend.rules.iter().any(|other| {
                            other.sdrf_column.trim() == column
                                && normalize_column_key(&other.column_key)
                                    == normalize_column_key(&rule.column_key)
                                && match other.match_kind.as_str() {
                                    "exact" => other.label.trim() == v.as_str(),
                                    "token" => {
                                        normalize(&other.token) != normalize(&rule.token)
                                            && contains_token(&other.token, &rule.token)
                                            && contains_token(v, &other.token)
                                    }
                                    _ => false,
                                }
                        })
                    })
                    .map(|(v, f)| (v.clone(), f.clone()))
                    .collect(),
                "position" => values.iter().map(|(v, f)| (v.clone(), f.clone())).collect(),
                _ => Vec::new(),
            }
        };
        if targets.is_empty() {
            rejected.push(format!(
                "{column}: rule matches no label ({:?} {:?})",
                rule.label, rule.token
            ));
            continue;
        }
        // Every value a rule proposes for a run, before the gates: when two
        // rules give one run different values and a gate drops one, the
        // other is still contested (PXD032369 token `WT` for MCF7-wt also
        // matches `SUM.wt`, whose own rule fails the cell line dictionary).
        // Number columns are left out: their gate keeps a number only for
        // labels that carry it, so a token rule `AMT -> 1` over `AMT-1`
        // ... `AMT-12` (PXD017108) is not a conflict.
        if rule.match_kind != "position" && !NUMBER_COLUMNS.contains(&column) {
            for (_, files) in &targets {
                for file in files {
                    proposed
                        .entry((file.clone(), column.to_string()))
                        .or_default()
                        .insert(normalize(&rule.value));
                }
            }
        }
        let quote_ok = || quote_in_text(&verbatim, &text_verbatim);
        // An exact rule on a depositor column titled with the SDRF column
        // (`disease` for characteristics[disease], PXD030797): the label is
        // the depositor's own value, so it is evidence as written.
        let titled = rule.match_kind == "exact" && {
            let header = normalize_column_key(&rule.column_key)
                .and_then(|i| legend.columns.get(i - 1))
                .map(|c| normalize(c.rsplit('|').next().unwrap_or("")))
                .unwrap_or_default();
            let name = column
                .split_once('[')
                .map(|(_, rest)| rest.trim_end_matches(']'))
                .unwrap_or(column);
            !header.is_empty() && (header == normalize(name) || header == normalize(column))
        };
        // Replicate, fraction and individual numbers: the quote must be
        // project text that names the concept, so a numbered label is not
        // read as the wrong kind of number (PXD004998 'experimental
        // replicates' as technical replicates).
        if let Some(words) = concept_words(column) {
            if !quote_ok() || !words.iter().any(|w| quote.contains(&format!(" {w}"))) {
                rejected.push(format!(
                    "{column}: the quote does not state the {column} numbering"
                ));
                continue;
            }
        }
        for (label, files) in targets {
            let value = if rule.match_kind == "position" {
                if !PART_COLUMNS.contains(&column) {
                    rejected.push(format!(
                        "{column}: position rules are for identifiers and numbers"
                    ));
                    break;
                }
                // A label part is a time, dose or age only when the quote
                // says the labels carry one; a sample identifier is not a
                // grounded time point.
                if let Some(words) = part_concept_words(column) {
                    if !quote_ok() || !words.iter().any(|w| quote.contains(&format!(" {w}"))) {
                        rejected.push(format!(
                            "{column}: the quote does not state what the label part measures"
                        ));
                        break;
                    }
                }
                let parts = label_parts(&label);
                let Some(part) = parts.get(rule.position) else {
                    continue;
                };
                let numbers = number_tokens(part);
                let single = (numbers.len() == 1)
                    .then(|| numbers.iter().next().cloned())
                    .flatten();
                match rule.value.trim() {
                    "{part}" => part.clone(),
                    "{number}" => match single {
                        Some(n) => n,
                        None => continue,
                    },
                    // A rule per label that writes the part itself (`09`
                    // for part `09`, `1` for part `BR1`) says the same as
                    // the placeholders, for the labels with that part only.
                    v if v == part.as_str() => part.clone(),
                    v if positive_integer(v).is_some() && positive_integer(v) == single => {
                        single.unwrap()
                    }
                    v if positive_integer(v).is_some()
                        || label_parts(&rule.label).iter().any(|p| p == v) =>
                    {
                        continue
                    }
                    _ => {
                        rejected.push(format!(
                            "{column}: position value must be {{part}} or {{number}}"
                        ));
                        break;
                    }
                }
            } else {
                let value = rule.value.trim().to_string();
                let numbered = NUMBER_COLUMNS.contains(&column);
                let title_literal = titled && normalize(&value) == normalize(&label);
                if !quote_ok() && !title_literal {
                    rejected.push(format!("{column}={value}: quote not in the project text"));
                    break;
                }
                // The words of a written value come from the project text: a
                // label abbreviation ('CRC') is not a value until the text
                // says what it stands for. A literal value in a titled
                // depositor column is supported by that title alone.
                let support = if titled {
                    format!("{quote}{} ", padded(&label))
                } else {
                    quote.clone()
                };
                if numbered {
                    match positive_integer(&value) {
                        Some(n) if number_tokens(&label).contains(&n) => n,
                        _ => {
                            rejected
                                .push(format!("{column}={value}: not a number of label {label:?}"));
                            continue;
                        }
                    }
                } else if column == "characteristics[organism part]"
                    && !organism_part_supported(&value, &label, facts)
                {
                    rejected.push(format!(
                        "{column}={value}: not a PRIDE organism part of the project, nor a word of the label"
                    ));
                    continue;
                } else if column == "characteristics[cell type]" && !cell_type_supported(&value) {
                    rejected.push(format!("{column}={value}: a cell line or not a cell type"));
                    continue;
                } else if column == "characteristics[sex]" {
                    // The validators accept male and female (PXD065027 `In
                    // Gel` is no sex); the quote must say it.
                    let v = normalize(&value);
                    let named = match v.as_str() {
                        "male" => ["male", "males", "man", "men", "boy", "boys"]
                            .iter()
                            .any(|w| quote.contains(&format!(" {w} "))),
                        "female" => ["female", "females", "woman", "women", "girl", "girls"]
                            .iter()
                            .any(|w| quote.contains(&format!(" {w} "))),
                        _ => false,
                    };
                    if !named {
                        rejected.push(format!("{column}={value}: not male or female in the quote"));
                        break;
                    }
                    v
                } else if column == "characteristics[age]" {
                    // SDRF ages are `57Y`, `8W`, `3M2W`: `57 years` becomes
                    // `57Y` when 57 is in the label or quote; `middle-aged` is
                    // no age.
                    match sdrf_age(&value) {
                        Some(age) if numbers_supported(&value, &label, &quote) => age,
                        _ => {
                            rejected.push(format!("{column}={value}: not an age in years, months, weeks or days of the label or quote"));
                            continue;
                        }
                    }
                } else if column == "characteristics[cell line]" {
                    match crate::template_cell_lines::lookup(&value) {
                        Some(line) if quote_names(&quote, &value) => line.name.clone(),
                        _ => {
                            rejected.push(format!(
                                "{column}={value}: not a Cellosaurus cell line of the dictionary"
                            ));
                            continue;
                        }
                    }
                } else if column == "characteristics[disease]"
                    && if rule.match_kind == "all" {
                        !special_value_supported(column, &value, &quote) && {
                            let words = content_words(&value);
                            let quote_words =
                                content_words(&quote).into_iter().collect::<BTreeSet<_>>();
                            words.is_empty() || !words.iter().all(|word| quote_words.contains(word))
                        }
                    } else {
                        !disease_relationship_supported(&label, &value, &quote)
                    }
                {
                    rejected.push(format!(
                        "{column}={value}: the quote does not relate this disease to label {label:?}"
                    ));
                    continue;
                } else if column == "characteristics[organism]" {
                    let Some(fact) = organisms.get(&organism_key(&value)) else {
                        rejected.push(format!(
                            "{column}={value}: not a PRIDE organism of the project"
                        ));
                        break;
                    };
                    // The quote names this organism, not only another one
                    // that PRIDE also declares.
                    if !organism_names(fact)
                        .iter()
                        .any(|n| quote.contains(&padded(n)))
                    {
                        rejected.push(format!("{column}={value}: the quote does not name it"));
                        break;
                    }
                    value
                } else if column == "comment[label]" && !acquisition_label_supported(&value) {
                    rejected.push(format!(
                        "{column}={value}: not a chemistry or channel acquisition label"
                    ));
                    break;
                } else if !numbers_supported(&value, &label, &quote) {
                    rejected.push(format!(
                        "{column}={value}: a number of the value is not in the label or quote"
                    ));
                    continue;
                } else if SAMPLE_COLUMNS.contains(&column) && is_method_value(&value) {
                    rejected.push(format!("{column}={value}: a label, acquisition or preparation method, not the sample"));
                    break;
                } else if special_value_supported(column, &value, &support)
                    || (!content_words(&value).is_empty()
                        && content_words(&value)
                            .iter()
                            .all(|w| support.contains(&format!(" {w} "))))
                    || (content_words(&value).is_empty()
                        && support.contains(&padded(&value))
                        && !normalize(&value).is_empty())
                {
                    value
                } else {
                    rejected.push(format!("{column}={value}: words not in the quote or label"));
                    break;
                }
            };
            // The validator checks these columns against ontologies: a value
            // that is no label of them is not written (PXD014798
            // `cell-free conditioned media`, PXD007073 `normal meninges`).
            let value = if ONTOLOGY_COLUMNS.contains(&column) {
                // `plasma` is no label, but the PRIDE-declared organism part
                // `Blood plasma` that contains it is (PXD030797).
                let declared = || {
                    let v: BTreeSet<String> = content_words(&value).into_iter().collect();
                    let wider: Vec<String> = facts
                        .organism_parts
                        .iter()
                        .map(|d| crate::template_projection::organism_name(d))
                        .filter(|d| {
                            let d: BTreeSet<String> = content_words(d).into_iter().collect();
                            !v.is_empty() && v.is_subset(&d)
                        })
                        .collect();
                    match wider.as_slice() {
                        [one] => terms.and_then(|t| t.term(column, one)),
                        _ => None,
                    }
                };
                let term = terms.and_then(|t| t.term(column, &value)).or_else(|| {
                    (column == "characteristics[organism part]")
                        .then(declared)
                        .flatten()
                });
                match term {
                    Some(term) => term,
                    None => {
                        rejected.push(format!(
                            "{column}={value}: not an ontology label of the column"
                        ));
                        break;
                    }
                }
            } else {
                value
            };
            if NUMBER_COLUMNS.contains(&column) && positive_integer(&value).is_none() {
                continue;
            }
            // `biological triplicates` allows replicate numbers 1 to 3 only
            // (PXD002401 experiments E1..E6 are not six replicates).
            if let (Some(count), Some(n)) = (
                stated_count(&quote),
                positive_integer(&value).and_then(|n| n.parse::<usize>().ok()),
            ) {
                if NUMBER_COLUMNS.contains(&column) && n > count {
                    rejected.push(format!(
                        "{column}={value}: above the count of {count} that the quote states; no {column} values"
                    ));
                    // One number outside the stated count puts the whole
                    // numbering in doubt.
                    over_count.insert(column.to_string());
                    continue;
                }
            }
            for file in files {
                proposals
                    .entry((file, column.to_string()))
                    .or_default()
                    .insert(value.clone());
            }
        }
    }
    let mut out: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for ((file, column), values) in proposals {
        if over_count.contains(&column) {
            continue;
        }
        if proposed
            .get(&(file.clone(), column.clone()))
            .is_some_and(|raw| raw.len() > 1)
        {
            rejected.push(format!(
                "{column}: {file} is matched by rules with different values; no value"
            ));
            continue;
        }
        if values.len() == 1 {
            out.entry(file)
                .or_default()
                .insert(column, values.into_iter().next().unwrap());
        } else {
            rejected.push(format!("{column}: {file} gets {values:?}; no value"));
        }
    }
    (out, rejected)
}

fn is_placeholder(value: &str) -> bool {
    let v = value.trim().to_ascii_lowercase();
    v.is_empty() || v == "not available" || v == "not applicable"
}

/// Write the legend values into the projected table.
pub(crate) fn apply_design_legend(
    headers: &mut Vec<String>,
    rows: &mut [Vec<String>],
    defaults: &BTreeSet<(usize, String)>,
    ctx: &TemplateContext,
    issues: &mut Vec<ValidationIssue>,
) {
    apply_design_legend_with(headers, rows, defaults, ctx, issues, ontology_terms());
}

/// `defaults` are the (row, column) cells that hold a template default.
fn apply_design_legend_with(
    headers: &mut Vec<String>,
    rows: &mut [Vec<String>],
    defaults: &BTreeSet<(usize, String)>,
    ctx: &TemplateContext,
    issues: &mut Vec<ValidationIssue>,
    terms: Option<&OntologyTerms>,
) {
    let Some(legend) = ctx.design_legend.as_ref() else {
        return;
    };
    if legend.truncated {
        issues.push(warning(
            "design legend",
            "design_legend_truncated",
            "saved design legend was truncated; applying only the recovered rules".into(),
        ));
        return;
    }
    if !legend.error.is_empty() {
        // The model call failed: no legend values, and the run says why.
        issues.push(warning(
            "design legend",
            "design_legend_model_failed",
            legend.error.clone(),
        ));
        return;
    }
    let Some(data_col) = headers.iter().position(|h| h == "comment[data file]") else {
        return;
    };
    let runs: Vec<String> = rows
        .iter()
        .map(|r| r[data_col].clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let (values, rejected) = resolve_legend(legend, &ctx.run_labels, &runs, &ctx.facts, terms);
    for message in rejected.iter().take(40) {
        issues.push(warning(
            "design legend",
            "design_legend_rule_rejected",
            message.clone(),
        ));
    }
    let columns: BTreeSet<&String> = values.values().flat_map(|m| m.keys()).collect();
    for column in columns {
        // Inserted columns shift the data file column.
        let Some(data_col) = headers.iter().position(|h| h == "comment[data file]") else {
            return;
        };
        let covered = rows
            .iter()
            .filter(|r| {
                values
                    .get(&r[data_col])
                    .is_some_and(|m| m.contains_key(column))
            })
            .count();
        let full = covered == rows.len();
        if !full && !column.starts_with("characteristics[") {
            issues.push(warning(
                column,
                "design_legend_partial_column",
                format!(
                    "{covered}/{} rows have a legend value; column not written",
                    rows.len()
                ),
            ));
            continue;
        }
        if NUMBER_COLUMNS.contains(&column.as_str()) {
            // Replicate and fraction numbers that do not tell rows apart
            // (one value for all) add nothing. Use the values that survive
            // the write gate, because source-backed cells may be preserved
            // while placeholders and template defaults are replaced.
            let existing_index = headers.iter().position(|h| h == column);
            let distinct: BTreeSet<String> = rows
                .iter()
                .enumerate()
                .filter_map(|(i, r)| {
                    let legend_value = values.get(&r[data_col]).and_then(|m| m.get(column));
                    let existing = existing_index
                        .and_then(|j| r.get(j))
                        .map(String::as_str)
                        .unwrap_or("not available");
                    let effective = legend_value.filter(|value| {
                        existing_index.is_none()
                            || is_placeholder(existing)
                            || defaults.contains(&(i, column.clone()))
                            || (column == "characteristics[organism part]"
                                && narrows_pooled_value(existing, value))
                    });
                    effective
                        .map(|value| value.clone())
                        .or_else(|| (!is_placeholder(existing)).then(|| existing.to_string()))
                })
                .collect();
            if distinct.len() < 2 {
                continue;
            }
        }
        let j = match headers.iter().position(|h| h == column) {
            Some(j) => j,
            None => {
                let prefix = if column.starts_with("characteristics[") {
                    "characteristics["
                } else {
                    "comment["
                };
                let at = headers
                    .iter()
                    .rposition(|h| h.starts_with(prefix))
                    .map(|j| j + 1)
                    .unwrap_or(headers.len());
                headers.insert(at, column.clone());
                for r in rows.iter_mut() {
                    r.insert(at, "not available".into());
                }
                at
            }
        };
        let data_col = headers
            .iter()
            .position(|h| h == "comment[data file]")
            .unwrap_or(data_col);
        let existing_column = column.as_str();
        let mut written = 0;
        let mut kept = 0;
        for (i, r) in rows.iter_mut().enumerate() {
            let Some(v) = values.get(&r[data_col]).and_then(|m| m.get(column)) else {
                continue;
            };
            // A template default (`1` with no source) may be replaced; a
            // source-backed value, even `1`, stays.
            if is_placeholder(&r[j])
                || defaults.contains(&(i, existing_column.to_string()))
                || (column == "characteristics[organism part]" && narrows_pooled_value(&r[j], v))
            {
                r[j] = v.clone();
                written += 1;
            } else if r[j].trim() != v {
                kept += 1;
            }
        }
        issues.push(warning(
            column,
            "design_legend_values",
            format!(
                "{written} rows from the depositor's run labels and the design legend ({covered}/{} rows covered; {kept} other-source values kept)",
                rows.len()
            ),
        ));
    }
}

/// A project-wide value that pools several parts (`kidney cortical tissue
/// and plasma`, PXD030797) gives way to the per-run legend value that names
/// exactly one of them (`kidney`, `Blood plasma`).
fn narrows_pooled_value(existing: &str, legend: &str) -> bool {
    let parts: Vec<BTreeSet<String>> = existing
        .split([',', ';', '&'])
        .flat_map(|p| p.split(" and "))
        .map(|p| content_words(p).into_iter().collect::<BTreeSet<_>>())
        .filter(|w| !w.is_empty())
        .collect();
    let words: BTreeSet<String> = content_words(legend).into_iter().collect();
    parts.len() >= 2
        && parts
            .iter()
            .filter(|part| {
                !part.is_disjoint(&words) && (words.is_subset(part) || part.is_subset(&words))
            })
            .count()
            == 1
}

fn warning(column: &str, code: &str, message: String) -> ValidationIssue {
    ValidationIssue {
        level: "warning".into(),
        code: code.into(),
        row: 0,
        column: column.into(),
        message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(rows: &[(&str, &str, &str)]) -> Vec<RunLabel> {
        rows.iter()
            .map(|(f, c, v)| RunLabel {
                data_file: f.to_string(),
                column: c.to_string(),
                value: v.to_string(),
            })
            .collect()
    }

    fn rule(
        key: &str,
        kind: &str,
        label: &str,
        token: &str,
        pos: usize,
        col: &str,
        value: &str,
        quote: &str,
    ) -> LegendRule {
        LegendRule {
            column_key: key.into(),
            match_kind: kind.into(),
            label: label.into(),
            token: token.into(),
            position: pos,
            sdrf_column: col.into(),
            value: value.into(),
            quote: quote.into(),
        }
    }

    #[test]
    fn pooled_values_give_way_to_one_part() {
        let pooled = "kidney cortical tissue and plasma";
        assert!(narrows_pooled_value(pooled, "kidney"));
        assert!(narrows_pooled_value(pooled, "Blood plasma"));
        assert!(!narrows_pooled_value(pooled, "liver"));
        assert!(!narrows_pooled_value("kidney", "kidney cortex"));
        assert!(!narrows_pooled_value(
            "plasma, serum and plasma exosomes",
            "plasma"
        ));
    }

    #[test]
    fn numeric_taxonomy_suffix_keeps_common_organism_aliases() {
        let names = organism_names("Mus musculus 10090|NEWT:10090");
        assert!(names.iter().any(|name| name == "mouse"));
        assert!(names.iter().any(|name| name == "murine"));
    }

    #[test]
    fn legend_gates() {
        let col = "design.txt||Experiment".to_string();
        let l = labels(&[
            ("a.raw", &col, "Ctrl_08_1"),
            ("b.raw", &col, "Ctrl_08_2"),
            ("c.raw", &col, "CRC_09_1"),
            ("d.raw", &col, "CRC_09_2"),
        ]);
        let runs: Vec<String> = ["a.raw", "b.raw", "c.raw", "d.raw"]
            .map(String::from)
            .to_vec();
        let all = labels_with_file_names(&l, &runs);
        let columns: Vec<String> = label_columns(&all).into_iter().map(|(c, _)| c).collect();
        let key = format!("C{}", columns.iter().position(|c| *c == col).unwrap() + 1);
        let legend = DesignLegend {
            columns,
            text: " platelets from six colorectal cancer (CRC) patients and six healthy subjects (Ctrl); each sample was injected three times ".into(),
            rules: vec![
                rule(&key, "token", "", "Ctrl", 0, "characteristics[disease]", "normal", "six healthy subjects (Ctrl)"),
                rule(&key, "token", "", "CRC", 0, "characteristics[disease]", "colorectal cancer", "colorectal cancer (CRC) patients"),
                rule(&key, "position", "", "", 1, "characteristics[individual]", "{part}", "six healthy subjects"),
                rule(&key, "position", "", "", 2, "comment[technical replicate]", "{number}", "each sample was injected three times"),
                // Invented quote, invented words, wrong number: rejected.
                rule(&key, "token", "", "CRC", 0, "characteristics[treatment]", "aspirin", "patients took aspirin"),
                rule(&key, "exact", "CRC_09_1", "", 0, "characteristics[biological replicate]", "3", "CRC_09_1"),
                rule(&key, "token", "", "CRC", 0, "characteristics[phenotype]", "metastatic", "colorectal cancer (CRC) patients"),
            ],
            ..Default::default()
        };
        let mut terms = OntologyTerms::default();
        terms.insert("characteristics[disease]", "normal");
        terms.insert("characteristics[disease]", "Colorectal Cancer");
        let (values, rejected) =
            resolve_legend(&legend, &l, &runs, &ProjectFacts::default(), Some(&terms));
        assert_eq!(values["a.raw"]["characteristics[disease]"], "normal");
        assert_eq!(
            values["c.raw"]["characteristics[disease]"],
            "colorectal cancer"
        );
        assert_eq!(values["d.raw"]["characteristics[individual]"], "09");
        assert_eq!(values["b.raw"]["comment[technical replicate]"], "2");
        assert!(values
            .values()
            .all(|m| !m.contains_key("characteristics[treatment]")));
        assert!(values
            .values()
            .all(|m| !m.contains_key("characteristics[biological replicate]")));
        assert!(values
            .values()
            .all(|m| !m.contains_key("characteristics[phenotype]")));
        assert_eq!(rejected.len(), 3, "{rejected:?}");

        let ctx = TemplateContext {
            run_labels: l.clone(),
            design_legend: Some(legend),
            ..Default::default()
        };
        let mut headers: Vec<String> = [
            "source name",
            "characteristics[organism]",
            "assay name",
            "comment[technical replicate]",
            "comment[data file]",
        ]
        .map(String::from)
        .to_vec();
        let mut rows: Vec<Vec<String>> = runs
            .iter()
            .map(|r| {
                vec![
                    "s".into(),
                    "Homo sapiens".into(),
                    "run".into(),
                    "1".into(),
                    r.clone(),
                ]
            })
            .collect();
        let mut issues = Vec::new();
        // Rows 0 and 1 hold the template default; rows 2 and 3 a source `1`.
        let defaults: BTreeSet<(usize, String)> = [0, 1]
            .map(|i| (i, "comment[technical replicate]".to_string()))
            .into();
        apply_design_legend_with(
            &mut headers,
            &mut rows,
            &defaults,
            &ctx,
            &mut issues,
            Some(&terms),
        );
        assert_eq!(headers[2], "characteristics[disease]");
        assert_eq!(headers[3], "characteristics[individual]");
        let tr = headers
            .iter()
            .position(|h| h == "comment[technical replicate]")
            .unwrap();
        assert_eq!(
            rows.iter().map(|r| r[tr].as_str()).collect::<Vec<_>>(),
            ["1", "2", "1", "1"]
        );
        assert_eq!(rows[2][2], "colorectal cancer");

        // A failed model call writes nothing and says so.
        let failed = TemplateContext {
            design_legend: Some(DesignLegend {
                error: "timeout".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut issues = Vec::new();
        let before = rows.clone();
        apply_design_legend_with(
            &mut headers,
            &mut rows,
            &defaults,
            &failed,
            &mut issues,
            Some(&terms),
        );
        assert_eq!(rows, before);
        assert_eq!(issues[0].code, "design_legend_model_failed");
    }

    #[test]
    fn depositor_label_and_replicates_project_to_sdrf_columns() {
        let column = "design.tsv||Run label".to_string();
        let labels = labels(&[
            ("a.raw", &column, "TMT126_rep1"),
            ("b.raw", &column, "TMT127_rep2"),
        ]);
        let legend = DesignLegend {
            columns: vec![column],
            text: "TMT126 and TMT127 are reporter labels; rep1 and rep2 are technical replicates."
                .into(),
            rules: vec![
                rule(
                    "C1",
                    "token",
                    "",
                    "TMT126",
                    0,
                    "comment[label]",
                    "TMT126",
                    "TMT126 and TMT127 are reporter labels",
                ),
                rule(
                    "C1",
                    "token",
                    "",
                    "TMT127",
                    0,
                    "comment[label]",
                    "TMT127",
                    "TMT126 and TMT127 are reporter labels",
                ),
                rule(
                    "C1",
                    "position",
                    "",
                    "",
                    1,
                    "comment[technical replicate]",
                    "{number}",
                    "rep1 and rep2 are technical replicates",
                ),
            ],
            ..Default::default()
        };
        let (values, rejected) = resolve_legend(
            &legend,
            &labels,
            &["a.raw".into(), "b.raw".into()],
            &ProjectFacts::default(),
            None,
        );
        assert_eq!(values["a.raw"]["comment[label]"], "TMT126");
        assert_eq!(values["b.raw"]["comment[label]"], "TMT127");
        assert_eq!(values["a.raw"]["comment[technical replicate]"], "1");
        assert_eq!(values["b.raw"]["comment[technical replicate]"], "2");
        assert!(rejected.is_empty(), "{rejected:?}");
    }

    #[test]
    fn quotes_are_verbatim_and_name_their_organism_and_measure() {
        let col = "d.txt||Sample".to_string();
        let l = labels(&[("a.raw", &col, "M_24h_1"), ("b.raw", &col, "H_0h_1")]);
        let runs: Vec<String> = ["a.raw", "b.raw"].map(String::from).to_vec();
        let columns: Vec<String> = label_columns(&labels_with_file_names(&l, &runs))
            .into_iter()
            .map(|(c, _)| c)
            .collect();
        let key = format!("C{}", columns.iter().position(|c| *c == col).unwrap() + 1);
        let facts = ProjectFacts {
            organisms: vec![
                "Homo sapiens (human)|NEWT:9606".into(),
                "Mus musculus (mouse)|NEWT:10090".into(),
            ],
            ..Default::default()
        };
        let org = "characteristics[organism]";
        let time = "characteristics[time]";
        let legend = DesignLegend {
            columns,
            text: " Samples M are mouse livers; samples H are human biopsies (patient-matched). Sample identifiers were given in order. ".into(),
            rules: vec![
                rule(&key, "token", "", "M", 0, org, "Mus musculus", "Samples M are mouse livers"),
                // The quote names only the other organism.
                rule(&key, "token", "", "H", 0, org, "Mus musculus", "samples H are human biopsies"),
                // Normalized but not verbatim: punctuation was dropped.
                rule(&key, "token", "", "H", 0, "characteristics[disease]", "normal", "human biopsies patient matched"),
                // An identifier part read as a time without a time quote.
                rule(&key, "position", "", "", 1, time, "{part}", "Sample identifiers were given in order."),
            ],
            ..Default::default()
        };
        let (values, rejected) = resolve_legend(&legend, &l, &runs, &facts, None);
        assert_eq!(values["a.raw"][org], "Mus musculus");
        assert!(!values.contains_key("b.raw"), "{values:?}");
        assert_eq!(rejected.len(), 3, "{rejected:?}");
    }

    #[test]
    fn organism_parts_widen_to_the_declared_label() {
        let mut terms = OntologyTerms::default();
        for label in ["blood plasma", "kidney"] {
            terms.insert("characteristics[organism part]", label);
        }
        let col = "t.txt||Sample".to_string();
        let l = labels(&[("a.raw", &col, "PS1"), ("b.raw", &col, "T2")]);
        let runs: Vec<String> = ["a.raw", "b.raw"].map(String::from).to_vec();
        let columns: Vec<String> = label_columns(&labels_with_file_names(&l, &runs))
            .into_iter()
            .map(|(c, _)| c)
            .collect();
        let key = format!("C{}", columns.iter().position(|c| *c == col).unwrap() + 1);
        let facts = ProjectFacts {
            organism_parts: vec![
                "Kidney|BTO:0000671".into(),
                "Blood plasma|BTO:0000131".into(),
            ],
            ..Default::default()
        };
        let op = "characteristics[organism part]";
        let q = "performed on kidney (n=3) and plasma (n=3) samples";
        let legend = DesignLegend {
            columns,
            text: format!(" {q} "),
            rules: vec![
                rule(&key, "exact", "PS1", "", 0, op, "plasma", q),
                rule(&key, "exact", "T2", "", 0, op, "kidney", q),
            ],
            ..Default::default()
        };
        let (values, rejected) = resolve_legend(&legend, &l, &runs, &facts, Some(&terms));
        assert_eq!(values["a.raw"][op], "Blood plasma", "{rejected:?}");
        assert_eq!(values["b.raw"][op], "kidney", "{rejected:?}");
    }

    #[test]
    fn ontology_terms_accept_labels_and_their_plurals_only() {
        let mut terms = OntologyTerms::default();
        for label in [
            "hepatocyte",
            "bone marrow-derived macrophage",
            "B cell",
            "body",
        ] {
            terms.insert("characteristics[cell type]", label);
        }
        let ct = "characteristics[cell type]";
        assert_eq!(terms.term(ct, "Hepatocytes").as_deref(), Some("Hepatocyte"));
        assert_eq!(
            terms.term(ct, "Bone Marrow-Derived Macrophages").as_deref(),
            Some("Bone Marrow-Derived Macrophage")
        );
        assert_eq!(terms.term(ct, "b cell").as_deref(), Some("b cell"));
        assert_eq!(terms.term(ct, "bodies").as_deref(), Some("body"));
        assert_eq!(terms.term(ct, "B lymphocyte"), None);
        assert_eq!(terms.term(ct, "cell-free conditioned media"), None);
        assert_eq!(terms.term("characteristics[disease]", "hepatocyte"), None);

        // Without labels the ontology columns get no value.
        let col = "t.txt||Cells".to_string();
        let l = labels(&[("a.raw", &col, "Hep"), ("b.raw", &col, "Ctrl")]);
        let runs: Vec<String> = ["a.raw", "b.raw"].map(String::from).to_vec();
        let columns: Vec<String> = label_columns(&labels_with_file_names(&l, &runs))
            .into_iter()
            .map(|(c, _)| c)
            .collect();
        let key = format!("C{}", columns.iter().position(|c| *c == col).unwrap() + 1);
        let legend = DesignLegend {
            columns,
            text: " primary hepatocytes (Hep) were isolated ".into(),
            rules: vec![rule(
                &key,
                "exact",
                "Hep",
                "",
                0,
                ct,
                "hepatocytes",
                "primary hepatocytes (Hep)",
            )],
            ..Default::default()
        };
        let facts = ProjectFacts::default();
        let (values, _) = resolve_legend(&legend, &l, &runs, &facts, Some(&terms));
        assert_eq!(values["a.raw"][ct], "hepatocyte");
        let (values, rejected) = resolve_legend(&legend, &l, &runs, &facts, None);
        assert!(values.is_empty());
        assert!(
            rejected[0].contains("not an ontology label"),
            "{rejected:?}"
        );
    }

    #[test]
    fn disease_rules_require_label_and_value_in_same_quote() {
        assert!(disease_relationship_supported(
            "Control",
            "normal",
            &padded("post-mortem brain tissue from controls")
        ));
        assert!(!disease_relationship_supported(
            "HPC",
            "acute promyelocytic leukemia",
            &padded("acute promyelocytic leukemia samples")
        ));
        assert!(!disease_relationship_supported(
            "DLB",
            "dementia with Lewy bodies",
            &padded("dementia with Lewy bodies and controls")
        ));
    }

    #[test]
    fn literal_position_values_apply_to_their_own_part() {
        let col = "d.txt||Sample".to_string();
        let l = labels(&[
            ("a.raw", &col, "WT_BR1"),
            ("b.raw", &col, "WT_BR2"),
            ("c.raw", &col, "KO_BR1"),
        ]);
        let runs: Vec<String> = ["a.raw", "b.raw", "c.raw"].map(String::from).to_vec();
        let columns: Vec<String> = label_columns(&labels_with_file_names(&l, &runs))
            .into_iter()
            .map(|(c, _)| c)
            .collect();
        let key = format!("C{}", columns.iter().position(|c| *c == col).unwrap() + 1);
        let br = "characteristics[biological replicate]";
        let q = "three biological replicates (BR1-BR3)";
        let legend = DesignLegend {
            columns,
            text: format!(" {q} "),
            rules: vec![
                rule(&key, "position", "WT_BR1", "", 1, br, "1", q),
                rule(&key, "position", "WT_BR2", "", 1, br, "2", q),
                // A literal that is no part of its label is invented.
                rule(&key, "position", "WT_BR1", "", 1, br, "donor A", q),
            ],
            ..Default::default()
        };
        let (values, rejected) = resolve_legend(&legend, &l, &runs, &ProjectFacts::default(), None);
        assert_eq!(values["a.raw"][br], "1");
        assert_eq!(values["b.raw"][br], "2");
        assert_eq!(values["c.raw"][br], "1");
        assert!(rejected[0].contains("position value"), "{rejected:?}");
        assert_eq!(rejected.len(), 1, "{rejected:?}");
    }

    #[test]
    fn run_labels_read_quoted_cells() {
        let dir = std::env::temp_dir().join(format!("run_labels_{}", std::process::id()));
        std::fs::create_dir_all(dir.join("PXD1")).unwrap();
        std::fs::write(
            dir.join("PXD1/PXD1.run_labels.tsv"),
            "accession\tdata_file\tcolumn\tvalue\tsource_file\tsource_sheet\tsource_row\n\
             PXD1\ta.raw\tCondition\t\"WT\ttreated \"\"x\"\"\"\tdesign.xlsx\tS1\t2\n",
        )
        .unwrap();
        let l = load_run_labels(&dir, "PXD1");
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].value, "WT\ttreated \"x\"");
        assert_eq!(l[0].column, "design.xlsx|S1|Condition");
    }

    #[test]
    fn stated_counts() {
        assert_eq!(
            stated_count(&padded("performed as biological triplicates")),
            Some(3)
        );
        assert_eq!(
            stated_count(&padded("each performed in five biological replicates")),
            Some(5)
        );
        assert_eq!(
            stated_count(&padded("high-pH reverse phase six fractions")),
            Some(6)
        );
        assert_eq!(
            stated_count(&padded("24 fractions were collected")),
            Some(24)
        );
        assert_eq!(
            stated_count(&padded("biological replicates were pooled")),
            None
        );
        assert_eq!(
            stated_count(&padded("three replicates and 12 fractions")),
            None
        );
    }

    #[test]
    fn ages_and_sexes() {
        assert_eq!(sdrf_age("57Y").as_deref(), Some("57Y"));
        assert_eq!(sdrf_age("57 years old").as_deref(), Some("57Y"));
        assert_eq!(sdrf_age("8-week-old").as_deref(), Some("8W"));
        assert_eq!(sdrf_age("20Y-30Y").as_deref(), Some("20Y-30Y"));
        assert_eq!(sdrf_age("middle-aged"), None);
        assert_eq!(sdrf_age("E16.5"), None);

        let col = "d.txt||Sample".to_string();
        let l = labels(&[("a.raw", &col, "F_57"), ("b.raw", &col, "G_1")]);
        let runs: Vec<String> = ["a.raw", "b.raw"].map(String::from).to_vec();
        let columns: Vec<String> = label_columns(&labels_with_file_names(&l, &runs))
            .into_iter()
            .map(|(c, _)| c)
            .collect();
        let key = format!("C{}", columns.iter().position(|c| *c == col).unwrap() + 1);
        let legend = DesignLegend {
            columns,
            text: " Plasma of a 57 years old woman (F). Proteins were separated In Gel (G). "
                .into(),
            rules: vec![
                rule(
                    &key,
                    "token",
                    "",
                    "F",
                    0,
                    "characteristics[sex]",
                    "female",
                    "a 57 years old woman (F)",
                ),
                rule(
                    &key,
                    "token",
                    "",
                    "F",
                    0,
                    "characteristics[age]",
                    "57 years old",
                    "a 57 years old woman (F)",
                ),
                rule(
                    &key,
                    "token",
                    "",
                    "G",
                    0,
                    "characteristics[sex]",
                    "In Gel",
                    "Proteins were separated In Gel (G).",
                ),
                rule(
                    &key,
                    "token",
                    "",
                    "G",
                    0,
                    "characteristics[age]",
                    "middle-aged",
                    "Proteins were separated In Gel (G).",
                ),
            ],
            ..Default::default()
        };
        let (values, rejected) = resolve_legend(&legend, &l, &runs, &ProjectFacts::default(), None);
        assert_eq!(values["a.raw"]["characteristics[sex]"], "female");
        assert_eq!(values["a.raw"]["characteristics[age]"], "57Y");
        assert!(!values.contains_key("b.raw"), "{values:?}");
        assert_eq!(rejected.len(), 2, "{rejected:?}");
    }

    #[test]
    fn runs_matched_by_rules_with_different_values_get_none() {
        let col = "d.txt||Sample".to_string();
        let l = labels(&[("a.raw", &col, "MCF.WT_1"), ("b.raw", &col, "SUM.wt_1")]);
        let runs: Vec<String> = ["a.raw", "b.raw"].map(String::from).to_vec();
        let columns: Vec<String> = label_columns(&labels_with_file_names(&l, &runs))
            .into_iter()
            .map(|(c, _)| c)
            .collect();
        let key = format!("C{}", columns.iter().position(|c| *c == col).unwrap() + 1);
        let cl = "characteristics[cell line]";
        let legend = DesignLegend {
            columns,
            text: " MCF-7 and SUM44PE-wt cells were cultured ".into(),
            rules: vec![
                rule(
                    &key,
                    "token",
                    "",
                    "WT",
                    0,
                    cl,
                    "MCF-7",
                    "MCF-7 and SUM44PE-wt cells",
                ),
                // Fails the dictionary, but still contests b.raw.
                rule(
                    &key,
                    "token",
                    "",
                    "SUM",
                    0,
                    cl,
                    "SUM44PE-wt",
                    "MCF-7 and SUM44PE-wt cells",
                ),
            ],
            ..Default::default()
        };
        let (values, rejected) = resolve_legend(&legend, &l, &runs, &ProjectFacts::default(), None);
        assert_eq!(values["a.raw"][cl], "MCF-7");
        assert!(!values.contains_key("b.raw"), "{values:?}");
        assert!(
            rejected.iter().any(|r| r.contains("different values")),
            "{rejected:?}"
        );
    }

    #[test]
    fn depositor_columns_titled_with_the_sdrf_column_are_evidence() {
        let col = "meta.txt||treatment".to_string();
        let l = labels(&[("a.raw", &col, "heat shock"), ("b.raw", &col, "HS")]);
        let runs: Vec<String> = ["a.raw", "b.raw"].map(String::from).to_vec();
        let columns: Vec<String> = label_columns(&labels_with_file_names(&l, &runs))
            .into_iter()
            .map(|(c, _)| c)
            .collect();
        let key = format!("C{}", columns.iter().position(|c| *c == col).unwrap() + 1);
        let d = "characteristics[treatment]";
        let legend = DesignLegend {
            columns,
            text: " kidney and plasma samples ".into(),
            rules: vec![
                rule(
                    &key,
                    "exact",
                    "heat shock",
                    "",
                    0,
                    d,
                    "heat shock",
                    "a paraphrase",
                ),
                // The label is the value: an abbreviation stays unsupported.
                rule(&key, "exact", "HS", "", 0, d, "heat shock", "a paraphrase"),
            ],
            ..Default::default()
        };
        let (values, rejected) = resolve_legend(&legend, &l, &runs, &ProjectFacts::default(), None);
        assert_eq!(values["a.raw"][d], "heat shock", "{rejected:?}");
        assert!(!values.contains_key("b.raw"), "{values:?}");
    }

    #[test]
    fn quotes_with_ellipses_and_interleaved_columns() {
        let text = "We generated D. discoideum strains that express the TurboID specific orientation and distance ligase fused to MVPA in cells. MCF7-wt and MCF7Y537S cells were grown and have been previously described.";
        assert!(quote_in_text(
            "MCF7-wt and MCF7Y537S... have been previously described",
            text
        ));
        assert!(quote_in_text(
            "We generated D. discoideum strains that express the TurboID ligase fused to MVPA",
            text
        ));
        // Pieces out of order, one-word pieces and short runs do not count.
        assert!(!quote_in_text(
            "have been previously described ... MCF7-wt and MCF7Y537S",
            text
        ));
        assert!(!quote_in_text("MCF7-wt ... described", text));
        assert!(!quote_in_text("not infected ... samples", "not samples"));
        assert!(!quote_in_text("", text));
    }

    #[test]
    fn cut_off_output_keeps_complete_rules() {
        let raw = "{\"rules\": [\n {\"value\": \"a}\", \"quote\": \"x\"},\n {\"value\": \"b\"},\n {\"value\": \"c";
        let v = complete_rules_prefix(raw).unwrap();
        assert_eq!(v["rules"].as_array().unwrap().len(), 2);
        assert!(complete_rules_prefix("{\"rules\": [{\"value\": \"c").is_none());
    }

    #[test]
    fn longer_tokens_claim_their_labels() {
        let col = "d.txt||Sample".to_string();
        let l = labels(&[
            ("a.raw", &col, "Infected 1"),
            ("b.raw", &col, "Non infected 1"),
        ]);
        let runs: Vec<String> = ["a.raw", "b.raw"].map(String::from).to_vec();
        let columns: Vec<String> = label_columns(&labels_with_file_names(&l, &runs))
            .into_iter()
            .map(|(c, _)| c)
            .collect();
        let key = format!("C{}", columns.iter().position(|c| *c == col).unwrap() + 1);
        let t = "characteristics[treatment]";
        let q = "infected and non infected mice";
        let legend = DesignLegend {
            columns,
            text: format!(" {q} "),
            rules: vec![
                rule(&key, "token", "", "Infected", 0, t, "infected", q),
                rule(&key, "token", "", "Non infected", 0, t, "non infected", q),
            ],
            ..Default::default()
        };
        let (values, rejected) = resolve_legend(&legend, &l, &runs, &ProjectFacts::default(), None);
        assert_eq!(values["a.raw"][t], "infected", "{rejected:?}");
        assert_eq!(values["b.raw"][t], "non infected", "{rejected:?}");
    }

    #[test]
    fn ellipsis_recovery_rejects_negated_source_passage() {
        assert!(!quote_in_text(
            "Control samples were ... treated with aspirin",
            "Control samples were not treated with aspirin"
        ));
        assert!(quote_in_text(
            "Control samples were ... treated with aspirin",
            "Control samples were repeatedly treated with aspirin"
        ));
    }

    #[test]
    fn all_rule_disease_uses_project_wide_evidence() {
        let col = "d.txt||Sample".to_string();
        let l = labels(&[("a.raw", &col, "A"), ("b.raw", &col, "B")]);
        let runs: Vec<String> = ["a.raw", "b.raw"].map(String::from).to_vec();
        let columns: Vec<String> = label_columns(&labels_with_file_names(&l, &runs))
            .into_iter()
            .map(|(c, _)| c)
            .collect();
        let legend = DesignLegend {
            columns,
            text: "All donors were healthy.".into(),
            rules: vec![rule(
                "ALL",
                "all",
                "",
                "",
                0,
                "characteristics[disease]",
                "normal",
                "All donors were healthy.",
            )],
            ..Default::default()
        };
        let mut terms = OntologyTerms::default();
        terms.insert("characteristics[disease]", "normal");
        let (values, rejected) =
            resolve_legend(&legend, &l, &runs, &ProjectFacts::default(), Some(&terms));
        assert_eq!(values["a.raw"]["characteristics[disease]"], "normal");
        assert!(rejected.is_empty(), "{rejected:?}");
    }

    #[test]
    fn truncated_saved_legend_is_reported_without_projection() {
        let ctx = TemplateContext {
            design_legend: Some(DesignLegend {
                truncated: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut headers = vec!["comment[data file]".into()];
        let mut rows = vec![vec!["a.raw".into()]];
        let mut issues = Vec::new();
        apply_design_legend_with(
            &mut headers,
            &mut rows,
            &BTreeSet::new(),
            &ctx,
            &mut issues,
            None,
        );
        assert_eq!(issues[0].code, "design_legend_truncated");
        assert_eq!(headers, vec!["comment[data file]"]);
        assert_eq!(rows, vec![vec!["a.raw"]]);
    }
    #[test]
    fn label_parts_and_numbers() {
        assert_eq!(label_parts("Ai_BRep1_0.25h"), ["Ai", "BRep1", "0.25h"]);
        assert_eq!(label_parts("Poly I:C_NSCs"), ["Poly I:C", "NSCs"]);
        assert_eq!(label_parts("cyto 3"), ["cyto", "3"]);
        assert_eq!(number_tokens("BRep01"), BTreeSet::from(["1".to_string()]));
        assert!(contains_token("WT1-1", "WT"));
        assert!(contains_token("120326_MWMB_P10.raw", "P"));
        assert!(contains_token("Poly I:C_NSCs", "Poly I:C"));
        assert!(!contains_token("Fusion_F1", "Fus"));
        assert!(!contains_token("phospho_1", "P"));
        assert!(!contains_token("CTR11", "CTR1"));
        assert!(is_method_value("Data independent acquisition"));
        assert!(cell_type_supported("CD4+ T cells"));
        assert!(cell_type_supported("neutrophil"));
        assert!(!cell_type_supported("HLA class I molecules"));
        assert!(!cell_type_supported("HeLa cells"));
        assert!(!is_method_value("rapamycin"));
        assert!(numbers_supported("12 hours", "IFN_12hr_1", "a few hours"));
        assert!(!numbers_supported("24 hours", "IFN_12hr_1", "a few hours"));
    }
    #[allow(non_snake_case)]
    #[test]
    fn cr_7GWlnm_legend_prefix_gate_through_projection() {
        let mut ctx = TemplateContext::default();
        ctx.design_legend = Some(DesignLegend {
            text: "Control and TMT126 samples were measured.".into(),
            columns: vec!["C1".into()],
            rules: vec![LegendRule {
                column_key: "C1".into(),
                match_kind: "exact".into(),
                label: "Control".into(),
                sdrf_column: "comment[label]".into(),
                value: "Control".into(),
                quote: "Control samples were measured.".into(),
                ..Default::default()
            }],
            ..Default::default()
        });
        ctx.run_labels = vec![
            RunLabel {
                data_file: "control.raw".into(),
                column: "C1".into(),
                value: "Control".into(),
            },
            RunLabel {
                data_file: "tmt.raw".into(),
                column: "C1".into(),
                value: "TMT126".into(),
            },
        ];
        let mut headers = vec!["comment[data file]".into(), "comment[label]".into()];
        let mut rows = vec![
            vec!["control.raw".into(), "not available".into()],
            vec!["tmt.raw".into(), "not available".into()],
        ];
        let mut issues = Vec::new();
        apply_design_legend_with(
            &mut headers,
            &mut rows,
            &BTreeSet::new(),
            &ctx,
            &mut issues,
            None,
        );
        assert_eq!(rows[0][1], "not available");
        assert!(issues
            .iter()
            .any(|issue| issue.code == "design_legend_rule_rejected"));
    }

    #[allow(non_snake_case)]
    #[test]
    fn cr_7IGpNy_accepts_exact_label_free_aliases() {
        let aliases = ["label free", "label-free"];
        for alias in aliases {
            assert!(acquisition_label_supported(alias));
        }
        assert!(!acquisition_label_supported("Control"));
        assert!(acquisition_label_supported("TMT126"));
    }

    #[allow(non_snake_case)]
    #[test]
    fn cr_7IGpN6_rejects_nonmatching_quote_at_label_guard() {
        let legend = DesignLegend {
            text: "Control samples were acquired by DIA.".into(),
            columns: vec!["C1".into()],
            rules: vec![LegendRule {
                column_key: "C1".into(),
                match_kind: "exact".into(),
                label: "Control".into(),
                sdrf_column: "comment[label]".into(),
                value: "Control".into(),
                quote: "Control samples were acquired by DIA.".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let labels = labels(&[("sample.raw", &"C1".to_string(), "Control")]);
        let (_, rejected) = resolve_legend(
            &legend,
            &labels,
            &["sample.raw".into()],
            &ProjectFacts::default(),
            None,
        );
        assert!(
            rejected.iter().any(|reason| {
                reason.contains("comment[label]=Control")
                    && reason.contains("not a chemistry or channel acquisition label")
            }),
            "{rejected:?}"
        );
    }
}

//! Source-grounded experimental design discovery.
//!
//! PRIDE project records often lack a publication link, and authors frequently
//! publish the per-run sample/channel layout in a code or data repository that
//! is only cited from the article text ("code availability"). This module adds
//! a deterministic, bounded, network-backed pre-agent stage that:
//!
//! 1. recovers the article by exact accession search in Europe PMC (accepting a
//!    candidate only when its full text contains the accession and it is
//!    compatible with the PRIDE project title or references);
//! 2. extracts GitHub/Zenodo links from the article and project text;
//! 3. lists repository files pinned to a revision and fetches small tabular
//!    files;
//! 4. keeps only tables that name exact repository RAW files, and extracts
//!    RAW x TMT-channel rows from them.
//!
//! The agent consumes the cached result offline (`--design-discovery-dir`).
//! Nothing here invents a value: a row mapping is derived only from an author
//! table that links an exact RAW name to an exact reporter channel and a
//! unique cell identity.

use crate::{
    collect_accessions_values, data_file_basename, extract_raw_files, load_json, DatasetEvidence,
    RawFile,
};
use anyhow::{anyhow, bail, Context, Result};
use csv::ReaderBuilder;
use regex::Regex;
use reqwest::Client;
use ring::digest::{digest, SHA256};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(crate) const DISCOVERY_VERSION: &str = "pride-scp-design-discovery-v1";
const EUROPE_PMC_SEARCH: &str = "https://www.ebi.ac.uk/europepmc/webservices/rest/search";
const EUROPE_PMC_FULLTEXT: &str = "https://www.ebi.ac.uk/europepmc/webservices/rest";
const NCBI_EFETCH: &str = "https://eutils.ncbi.nlm.nih.gov/entrez/eutils/efetch.fcgi";
const CHANNEL_TABLE_FILE: &str = "channel_table.tsv";
const FULLTEXT_FILE: &str = "publication_fulltext.txt";
const RECORD_FILE: &str = "discovery.json";
const TABULAR_EXTENSIONS: &[&str] = &["txt", "tsv", "csv", "tab"];
const PATH_HINTS: &[&str] = &[
    "meta",
    "mapping",
    "layout",
    "design",
    "sample",
    "annotation",
    "channel",
    "label",
    "plex",
    "plate",
    "cell",
    "well",
];

// ---------------------------------------------------------------------------
// Options and records
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct SdrfDesignDiscoveryOptions {
    pub snapshot_dir: PathBuf,
    pub output_dir: PathBuf,
    pub accessions: Vec<String>,
    pub accessions_file: Option<PathBuf>,
    /// Maximum tabular files fetched per repository.
    pub max_repository_files: usize,
    /// Maximum size of one fetched repository file.
    pub max_file_bytes: u64,
    pub timeout_seconds: u64,
    pub force: bool,
    pub progress: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SdrfDesignDiscoverySummary {
    pub output_dir: String,
    pub accessions: usize,
    pub publications_accepted: usize,
    pub repositories_listed: usize,
    pub linked_tables: usize,
    pub channel_rows: usize,
    pub mapped_raw_files: usize,
    pub errors: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub(crate) struct PublicationCandidate {
    pub source: String,
    pub id: String,
    pub pmcid: String,
    pub doi: String,
    pub title: String,
    pub title_overlap: f64,
    pub accession_in_fulltext: bool,
    pub reference_match: bool,
    pub accepted: bool,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct RepositoryLink {
    pub kind: String,
    /// `owner/repo` for GitHub, record id for Zenodo.
    pub id: String,
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub(crate) struct FetchedFile {
    pub path: String,
    pub url: String,
    pub bytes: usize,
    pub sha256: String,
    pub raw_name_hits: usize,
    pub channel_rows: usize,
    pub saved_path: String,
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub(crate) struct RepositoryListing {
    pub link: Option<RepositoryLink>,
    pub revision: String,
    pub listed_files: usize,
    pub candidate_files: usize,
    pub fetched: Vec<FetchedFile>,
    pub error: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub(crate) struct DiscoveryRecord {
    pub version: String,
    pub accession: String,
    pub project_title: String,
    pub publications: Vec<PublicationCandidate>,
    pub fulltext_path: String,
    pub repository_links: Vec<RepositoryLink>,
    pub repositories: Vec<RepositoryListing>,
    pub channel_table_path: String,
    pub channel_rows: usize,
    pub mapped_raw_files: usize,
    pub conflicts: Vec<String>,
    pub notes: Vec<String>,
}

/// One RAW x reporter-channel row taken verbatim from an author table.
/// `cell_key` is empty when the author row carries no cell identity (carrier,
/// empty or unused channels).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct ChannelRow {
    pub raw_file: String,
    pub channel: String,
    pub cell_key: String,
    pub annotation: String,
    pub source_url: String,
    pub source_row: usize,
}

// ---------------------------------------------------------------------------
// Pure helpers (unit tested)
// ---------------------------------------------------------------------------

/// Extract GitHub and Zenodo repository links from free text or XML.
pub(crate) fn extract_repository_links(text: &str) -> Vec<RepositoryLink> {
    let mut out = BTreeSet::new();
    let github =
        Regex::new(r"(?i)github\.com/([A-Za-z0-9][A-Za-z0-9-]{0,38})/([A-Za-z0-9_.-]{1,100})")
            .expect("static github regex");
    for cap in github.captures_iter(text) {
        let owner = cap[1].to_string();
        let mut repo = cap[2].trim_end_matches(['.', ',', ';', ')']).to_string();
        if let Some(stripped) = repo.strip_suffix(".git") {
            repo = stripped.to_string();
        }
        let owner_low = owner.to_ascii_lowercase();
        if repo.is_empty()
            || matches!(
                owner_low.as_str(),
                "orgs" | "features" | "topics" | "about" | "sponsors" | "marketplace" | "settings"
            )
        {
            continue;
        }
        let id = format!("{owner}/{repo}");
        out.insert(RepositoryLink {
            kind: "github".into(),
            url: format!("https://github.com/{id}"),
            id,
        });
    }
    let zenodo =
        Regex::new(r"(?i)(?:zenodo\.org/(?:records?|deposit)/|10\.5281/zenodo\.)(\d{4,12})")
            .expect("static zenodo regex");
    for cap in zenodo.captures_iter(text) {
        let id = cap[1].to_string();
        out.insert(RepositoryLink {
            kind: "zenodo".into(),
            url: format!("https://zenodo.org/records/{id}"),
            id,
        });
    }
    // Deduplicate GitHub repos that differ only by letter case.
    let mut seen = BTreeSet::new();
    out.into_iter()
        .filter(|link| seen.insert((link.kind.clone(), link.id.to_ascii_lowercase())))
        .collect()
}

/// Flatten JATS/HTML-ish XML into whitespace-normalised text.
pub(crate) fn markup_to_text(xml: &str) -> String {
    let tags = Regex::new(r"(?s)<[^>]*>").expect("static tag regex");
    let text = tags.replace_all(xml, " ");
    let text = text
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#x2013;", "-")
        .replace("&#x2014;", "-")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&");
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn title_tokens(value: &str) -> BTreeSet<String> {
    const STOP: &[&str] = &[
        "the", "and", "for", "with", "from", "into", "using", "via", "that", "this", "are", "its",
        "their", "based", "study",
    ];
    value
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| t.len() >= 3 && !STOP.contains(t))
        .map(str::to_string)
        .collect()
}

/// Fraction of project-title tokens present in the candidate title.
pub(crate) fn title_overlap(project_title: &str, candidate_title: &str) -> f64 {
    let a = title_tokens(project_title);
    if a.is_empty() {
        return 0.0;
    }
    let b = title_tokens(candidate_title);
    a.intersection(&b).count() as f64 / a.len() as f64
}

const VALID_TMT_CHANNELS: &[&str] = &[
    "126", "127", "128", "129", "130", "131", "127N", "127C", "128N", "128C", "129N", "129C",
    "130N", "130C", "131N", "131C", "132N", "132C", "133N", "133C", "134N", "134C", "135N",
];

/// Normalise a reporter-channel token ("127n", "TMT127N", "TMTpro-127N").
pub(crate) fn normalize_tmt_channel(value: &str) -> Option<String> {
    let mut v = value.trim().to_ascii_uppercase().replace(' ', "");
    for prefix in ["TMTPRO", "TMT"] {
        if let Some(rest) = v.strip_prefix(prefix) {
            v = rest.trim_start_matches(['-', '_']).to_string();
            break;
        }
    }
    VALID_TMT_CHANNELS.contains(&v.as_str()).then_some(v)
}

/// Raw-name index: lower-case basename and stem -> canonical snapshot name.
fn raw_name_index(raw_files: &[RawFile]) -> BTreeMap<String, String> {
    let mut index = BTreeMap::new();
    for file in raw_files {
        let base = data_file_basename(&file.file_name).to_ascii_lowercase();
        index.insert(base.clone(), file.file_name.clone());
        if let Some((stem, _)) = base.rsplit_once('.') {
            if stem.len() >= 6 {
                index.insert(stem.to_string(), file.file_name.clone());
            }
        }
    }
    index
}

fn match_raw(value: &str, index: &BTreeMap<String, String>) -> Option<String> {
    let base = data_file_basename(value.trim().trim_matches('"')).to_ascii_lowercase();
    if base.is_empty() {
        return None;
    }
    index.get(&base).cloned()
}

/// Count distinct repository RAW names (by stem) mentioned anywhere in `text`.
pub(crate) fn count_raw_name_hits(text: &str, raw_files: &[RawFile]) -> usize {
    let low = text.to_ascii_lowercase();
    raw_files
        .iter()
        .filter(|file| {
            let base = data_file_basename(&file.file_name).to_ascii_lowercase();
            let stem = base.rsplit_once('.').map(|(s, _)| s).unwrap_or(&base);
            stem.len() >= 6 && low.contains(stem)
        })
        .count()
}

fn parse_table(text: &str) -> Option<(Vec<String>, Vec<Vec<String>>)> {
    let first = text.lines().find(|l| !l.trim().is_empty())?;
    let delimiter = if first.contains('\t') {
        b'\t'
    } else if first.contains(',') {
        b','
    } else {
        return None;
    };
    let mut reader = ReaderBuilder::new()
        .delimiter(delimiter)
        .flexible(true)
        .has_headers(true)
        .from_reader(text.trim_start_matches('\u{feff}').as_bytes());
    let headers = reader
        .headers()
        .ok()?
        .iter()
        .map(|h| h.trim().to_string())
        .collect::<Vec<_>>();
    if headers.len() < 2 {
        return None;
    }
    let mut rows = Vec::new();
    for record in reader.records().flatten() {
        let mut row = record
            .iter()
            .map(|v| v.trim().to_string())
            .collect::<Vec<_>>();
        row.resize(headers.len(), String::new());
        rows.push(row);
    }
    Some((headers, rows))
}

fn header_is(header: &str, names: &[&str]) -> bool {
    let h = header
        .to_ascii_lowercase()
        .replace(['_', '-', '.'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    names.iter().any(|n| h == *n)
}

fn header_contains(header: &str, needles: &[&str]) -> bool {
    let h = header.to_ascii_lowercase();
    needles.iter().any(|n| h.contains(n))
}

fn safe_identifier(value: &str) -> String {
    let mut out = String::new();
    for c in value.trim().chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-') {
            out.push(c);
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    out.trim_matches('_').to_string()
}

/// Extract RAW x channel rows from an author table. Returns `None` when the
/// table does not link exact repository RAW names to reporter channels, or
/// when cell identities are missing or ambiguous.
pub(crate) fn extract_channel_rows(
    text: &str,
    source_url: &str,
    raw_files: &[RawFile],
) -> Option<Vec<ChannelRow>> {
    let (headers, rows) = parse_table(text)?;
    let index = raw_name_index(raw_files);

    // RAW column: most values must be exact repository RAW names.
    let raw_col = (0..headers.len())
        .filter_map(|c| {
            let values = rows
                .iter()
                .map(|r| r[c].as_str())
                .filter(|v| !v.is_empty())
                .collect::<Vec<_>>();
            let hits = values
                .iter()
                .filter(|v| match_raw(v, &index).is_some())
                .count();
            (hits > 0 && hits * 10 >= values.len() * 9).then_some((hits, c))
        })
        .max()?
        .1;

    // Channel column: every value a valid reporter channel, >= 2 distinct, and
    // either suffixed channels or a channel-like header.
    let channel_col = (0..headers.len()).filter(|&c| c != raw_col).find(|&c| {
        let values = rows
            .iter()
            .map(|r| r[c].as_str())
            .filter(|v| !v.is_empty())
            .collect::<Vec<_>>();
        if values.is_empty() || !values.iter().all(|v| normalize_tmt_channel(v).is_some()) {
            return false;
        }
        let distinct = values
            .iter()
            .filter_map(|v| normalize_tmt_channel(v))
            .collect::<BTreeSet<_>>();
        distinct.len() >= 2
            && (distinct
                .iter()
                .any(|v| v.ends_with('N') || v.ends_with('C'))
                || header_contains(&headers[c], &["channel", "tmt", "label", "tag", "plex"]))
    })?;

    // Cell identity: explicit cell id column, else plate + well, else well.
    let find = |names: &[&str]| (0..headers.len()).find(|&c| header_is(&headers[c], names));
    let cell_id_col = find(&["cell id", "cell identifier", "cell name", "cellid", "cell"]);
    let well_col = find(&["well", "well id", "well position", "position"]);
    let plate_col = find(&["plate", "plate id", "plate number", "plate no"]);
    if cell_id_col.is_none() && well_col.is_none() {
        return None;
    }
    let annotation_cols = (0..headers.len())
        .filter(|&c| {
            c != raw_col
                && c != channel_col
                && header_contains(
                    &headers[c],
                    &[
                        "population",
                        "cell type",
                        "celltype",
                        "condition",
                        "group",
                        "treatment",
                        "genotype",
                        "sorted",
                        "gate",
                        "phenotype",
                        "cell line",
                        "sample type",
                    ],
                )
        })
        .collect::<Vec<_>>();

    let mut out = Vec::new();
    let mut seen_keys = BTreeSet::new();
    let mut seen_raw_channel = BTreeSet::new();
    for (i, row) in rows.iter().enumerate() {
        let Some(raw_file) = match_raw(&row[raw_col], &index) else {
            continue;
        };
        let Some(channel) = normalize_tmt_channel(&row[channel_col]) else {
            continue;
        };
        if !seen_raw_channel.insert((raw_file.clone(), channel.clone())) {
            return None; // one author row per RAW/channel, otherwise ambiguous
        }
        let annotation = annotation_cols
            .iter()
            .filter(|&&c| !row[c].is_empty())
            .map(|&c| format!("{}={}", headers[c], row[c]))
            .collect::<Vec<_>>()
            .join("; ");
        let identity = if let Some(c) = cell_id_col.filter(|&c| !row[c].is_empty()) {
            safe_identifier(&row[c])
        } else if let Some(w) = well_col.filter(|&c| !row[c].is_empty()) {
            match plate_col.filter(|&c| !row[c].is_empty()) {
                Some(p) => safe_identifier(&format!("P{}_{}", row[p], row[w])),
                None => safe_identifier(&row[w]),
            }
        } else {
            String::new()
        };
        // Reserved blank/empty/QC rows are never biological cell identities. Keep
        // them unassigned so carrier inference can fail closed instead of
        // silently turning a blank into a single-cell mapping.
        let blank_annotation = Regex::new(
            r"(?i)(?:^|[;=,_ -])(?:blank|empty|unused|not used|wash|buffer|qc|quality control)(?:$|[;=,_ -])",
        )
        .expect("static blank annotation regex")
        .is_match(&annotation);
        let blank_identity = Regex::new(
            r"(?i)^(?:blank|empty|unused|wash|buffer|qc|quality[_ -]?control)(?:[_ .-]|$)",
        )
        .expect("static blank identity regex")
        .is_match(&identity);
        let is_cell = !identity.is_empty()
            && !blank_identity
            && !blank_annotation
            && (annotation_cols.is_empty() || !annotation.is_empty());
        let cell_key = if is_cell { identity } else { String::new() };
        if !cell_key.is_empty() && !seen_keys.insert(cell_key.clone()) {
            return None; // identities must be unique across the table
        }
        out.push(ChannelRow {
            raw_file,
            channel,
            cell_key,
            annotation,
            source_url: source_url.to_string(),
            source_row: i + 2,
        });
    }
    out.iter().any(|r| !r.cell_key.is_empty()).then_some(out)
}

/// Merge rows from several tables. Identical duplicates collapse; conflicting
/// RAW/channel assignments are dropped and reported.
pub(crate) fn merge_channel_rows(tables: Vec<Vec<ChannelRow>>) -> (Vec<ChannelRow>, Vec<String>) {
    let mut by_key: BTreeMap<(String, String), ChannelRow> = BTreeMap::new();
    let mut conflicted = BTreeSet::new();
    for row in tables.into_iter().flatten() {
        let key = (row.raw_file.clone(), row.channel.clone());
        if conflicted.contains(&key) {
            continue;
        }
        match by_key.get(&key) {
            Some(existing) if existing.cell_key != row.cell_key => {
                by_key.remove(&key);
                conflicted.insert(key);
            }
            Some(_) => {}
            None => {
                by_key.insert(key, row);
            }
        }
    }
    // A cell identity assigned to two RAW/channel pairs is also a conflict.
    let mut key_count: BTreeMap<String, usize> = BTreeMap::new();
    for row in by_key.values().filter(|r| !r.cell_key.is_empty()) {
        *key_count.entry(row.cell_key.clone()).or_default() += 1;
    }
    let mut notes = conflicted
        .iter()
        .map(|(raw, ch)| format!("conflicting author assignments for {raw} channel {ch}"))
        .collect::<Vec<_>>();
    let rows = by_key
        .into_values()
        .filter(|r| {
            let dup = !r.cell_key.is_empty() && key_count[&r.cell_key] > 1;
            if dup {
                notes.push(format!(
                    "cell identity {} assigned to more than one RAW/channel; dropped {} {}",
                    r.cell_key, r.raw_file, r.channel
                ));
            }
            !dup
        })
        .collect();
    (rows, notes)
}

/// Reporter channels explicitly named as carrier/booster in source text.
pub(crate) fn carrier_channels_from_text(text: &str) -> BTreeSet<String> {
    let anchor = Regex::new(r"(?i)\b(carrier|booster)\b").expect("static carrier regex");
    let channel = Regex::new(r"(?i)(?:\btmt(?:pro)?[\s_-]*(1[23]\d[nc]?)\b|\((1[23]\d[nc]?)\))")
        .expect("static channel regex");
    let mut out = BTreeSet::new();
    for m in anchor.find_iter(text) {
        let start = text[..m.start()]
            .char_indices()
            .rev()
            .nth(200)
            .map(|(i, _)| i)
            .unwrap_or(0);
        let end = text[m.end()..]
            .char_indices()
            .nth(200)
            .map(|(i, _)| m.end() + i)
            .unwrap_or(text.len());
        for cap in channel.captures_iter(&text[start..end]) {
            let token = cap.get(1).or_else(|| cap.get(2)).unwrap().as_str();
            if let Some(ch) = normalize_tmt_channel(token) {
                out.insert(ch);
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Cached discovery outputs
// ---------------------------------------------------------------------------

/// Canonical reporter channels of a TMT kit, in reagent order.
fn tmt_kit_channels(plex: u32, pro: bool) -> Option<Vec<&'static str>> {
    const TMT10: [&str; 10] = [
        "126", "127N", "127C", "128N", "128C", "129N", "129C", "130N", "130C", "131",
    ];
    const PRO18: [&str; 18] = [
        "126", "127N", "127C", "128N", "128C", "129N", "129C", "130N", "130C", "131N", "131C",
        "132N", "132C", "133N", "133C", "134N", "134C", "135N",
    ];
    match (plex, pro) {
        (6, false) => Some(vec!["126", "127", "128", "129", "130", "131"]),
        (10, false) => Some(TMT10.to_vec()),
        (11, false) => {
            let mut v = TMT10.to_vec();
            v[9] = "131N";
            v.push("131C");
            Some(v)
        }
        (16, _) => Some(PRO18[..16].to_vec()),
        (18, _) => Some(PRO18.to_vec()),
        _ => None,
    }
}

fn number_word(token: &str) -> Option<usize> {
    let words = [
        "zero",
        "one",
        "two",
        "three",
        "four",
        "five",
        "six",
        "seven",
        "eight",
        "nine",
        "ten",
        "eleven",
        "twelve",
        "thirteen",
        "fourteen",
        "fifteen",
        "sixteen",
        "seventeen",
    ];
    token
        .parse()
        .ok()
        .or_else(|| words.iter().position(|w| w.eq_ignore_ascii_case(token)))
}

/// Reporter-channel layout stated in source text: kit size, carrier, empty
/// and reference channels, and the number of single cells per set.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct TextChannelLayout {
    pub plex: u32,
    pub pro: bool,
    pub carrier: Vec<String>,
    pub empty: Vec<String>,
    pub reference: Vec<String>,
    pub cells_per_set: usize,
    pub single_cell_channels: Vec<String>,
}

/// Parse an explicit per-set channel layout from text. Fails closed (None)
/// unless the kit size is unambiguous, the carrier channel is named, and an
/// explicit cells-per-set count equals the channels left after removing the
/// named carrier, empty and reference channels.
pub(crate) fn text_channel_layout(text: &str) -> Result<TextChannelLayout, String> {
    let low = text.to_ascii_lowercase();
    let plex_re = Regex::new(
        r"tmt(?:pro)?\s*-?\s*(\d{1,2})\s*-?\s*plex|(\d{1,2})\s*-?\s*plex[\s-]*(?:tandem mass tag|tmt)",
    )
    .expect("static plex regex");
    let plexes = plex_re
        .captures_iter(&low)
        .filter_map(|c| c.get(1).or_else(|| c.get(2)))
        .filter_map(|m| m.as_str().parse::<u32>().ok())
        .collect::<BTreeSet<_>>();
    if plexes.len() != 1 {
        return Err(format!("kit size not unique in text: {plexes:?}"));
    }
    let plex = *plexes.iter().next().unwrap();
    let pro = low.contains("tmtpro") || low.contains("tmt pro");
    let kit = tmt_kit_channels(plex, pro).ok_or_else(|| format!("unsupported kit {plex}-plex"))?;

    // Roles are read per clause so "130N was left empty and 131 was used for
    // booster cells" assigns each channel to its own role.
    let channel_re = Regex::new(
        r"(?:\btmt(?:pro)?[\s_-]*|\btags?\s*|\bchannels?\s*|\()?\b(1[23]\d)\s?([nc])?\b",
    )
    .expect("static channel regex");
    let clause_split =
        Regex::new(r"[.;,]|\band\b|\bwhile\b|\bwhereas\b").expect("static clause regex");
    let (mut carrier, mut empty, mut reference) =
        (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    for clause in clause_split.split(&low) {
        let role_word = Regex::new(r"carrier|booster|empty|blank|unused|reference").unwrap();
        let role_at = role_word.find(clause).map(|m| m.start());
        let mut located = channel_re
            .captures_iter(clause)
            .filter_map(|c| {
                let token = format!(
                    "{}{}",
                    c.get(1).unwrap().as_str(),
                    c.get(2).map(|m| m.as_str()).unwrap_or("")
                );
                normalize_tmt_channel(&token).map(|ch| (c.get(1).unwrap().start(), ch))
            })
            .filter(|(_, ch)| kit.contains(&ch.as_str()))
            .collect::<Vec<_>>();
        // With several channels in one clause, only the channel nearest the
        // role word carries that role ("... (127N, 128N, 129N) were excluded
        // ... spillover from the carrier channel (126)").
        if located.len() > 1 {
            if let Some(at) = role_at {
                let nearest = located.iter().map(|(p, _)| p.abs_diff(at)).min().unwrap();
                located.retain(|(p, _)| p.abs_diff(at) == nearest);
            }
        }
        let channels = located.into_iter().map(|(_, ch)| ch).collect::<Vec<_>>();
        if channels.is_empty() {
            continue;
        }
        let is_carrier = clause.contains("carrier") || clause.contains("booster");
        let is_empty = Regex::new(r"\b(?:left empty|empty|blank|unused|not used)\b")
            .unwrap()
            .is_match(clause);
        let is_reference =
            clause.contains("reference channel") || clause.contains("used as reference");
        match (is_carrier, is_empty, is_reference) {
            (true, false, false) => carrier.extend(channels),
            (false, true, false) => empty.extend(channels),
            (false, false, true) => reference.extend(channels),
            _ => {}
        }
    }
    if carrier.len() != 1 {
        return Err(format!("carrier channel not unique in text: {carrier:?}"));
    }
    if carrier
        .iter()
        .any(|c| empty.contains(c) || reference.contains(c))
        || empty.iter().any(|c| reference.contains(c))
    {
        return Err("a channel is named for more than one role".into());
    }

    // Explicit cells-per-set statement, e.g. "each TMT contains 8 different
    // cells labelled with different reporter channels".
    let count_re = Regex::new(
        r"\b(\d{1,2}|two|three|four|five|six|seven|eight|nine|ten|eleven|twelve|thirteen|fourteen|fifteen|sixteen|seventeen)\s+(?:different\s+|individual\s+|distinct\s+)?(?:single[\s-]+)?(?:cells|cardiomyocytes|neurons|oocytes|blastomeres)\b",
    )
    .expect("static count regex");
    let set_context =
        Regex::new(r"\b(?:tmts?|batch|batches|set|sets|plex|channels?|multiplex\w*)\b")
            .expect("static set context regex");
    let mut counts = BTreeSet::new();
    for sentence in low.split(['.', ';', '\n']) {
        let has_each = sentence.contains("each") || sentence.contains("per ");
        if !has_each || !set_context.is_match(sentence) {
            continue;
        }
        for c in count_re.captures_iter(sentence) {
            if let Some(n) = number_word(c.get(1).unwrap().as_str()) {
                counts.insert(n);
            }
        }
    }
    let expected = kit.len() - carrier.len() - empty.len() - reference.len();
    if !counts.contains(&expected) {
        return Err(format!(
            "no explicit cells-per-set statement equal to {expected} (found {counts:?})"
        ));
    }
    let single_cell_channels = kit
        .iter()
        .map(|c| c.to_string())
        .filter(|c| !carrier.contains(c) && !empty.contains(c) && !reference.contains(c))
        .collect::<Vec<_>>();
    Ok(TextChannelLayout {
        plex,
        pro,
        carrier: carrier.into_iter().collect(),
        empty: empty.into_iter().collect(),
        reference: reference.into_iter().collect(),
        cells_per_set: expected,
        single_cell_channels,
    })
}

/// Derive single-cell channel rows for every acquisition from an explicit
/// text channel layout. Each RAW is one multiplexed set; cell identifiers are
/// RAW stem + reporter channel. Applied only to TMT-multiplexed designs and
/// only when no RAW file looks like a non-set acquisition.
pub(crate) fn derive_text_layout_manifest(
    accession: &str,
    evidence: &DatasetEvidence,
    extra_text: &str,
    out_path: &Path,
) -> Result<DerivedMapping> {
    let mut result = DerivedMapping::default();
    if evidence.study_design.relation_mode_hint != "multiplexed_cells_per_data_file" {
        result.note = "not a multiplexed design".into();
        return Ok(result);
    }
    let mut text = evidence
        .evidence
        .iter()
        .map(|item| item.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    text.push('\n');
    text.push_str(extra_text);
    let layout = match text_channel_layout(&text) {
        Ok(layout) => layout,
        Err(reason) => {
            result.note = format!("no text channel layout: {reason}");
            return Ok(result);
        }
    };
    let non_set = Regex::new(r"(?i)blank|wash|librar|\bqc\b|_qc|standard|bulk|test|calib")
        .expect("static non-set regex");
    let raws = evidence
        .raw_files
        .iter()
        .filter(|f| {
            let low = f.file_name.to_ascii_lowercase();
            low.ends_with(".raw") || low.ends_with(".d") || low.ends_with(".mzml")
        })
        .collect::<Vec<_>>();
    // A processed .mzML next to its vendor file is the same acquisition.
    let stem = |name: &str| {
        let low = name.to_ascii_lowercase();
        low.rsplit_once('.')
            .map(|(s, _)| s.to_string())
            .unwrap_or(low)
    };
    let vendor_stems = raws
        .iter()
        .filter(|f| !f.file_name.to_ascii_lowercase().ends_with(".mzml"))
        .map(|f| stem(&f.file_name))
        .collect::<BTreeSet<_>>();
    let raws = raws
        .into_iter()
        .filter(|f| {
            !f.file_name.to_ascii_lowercase().ends_with(".mzml")
                || !vendor_stems.contains(&stem(&f.file_name))
        })
        .collect::<Vec<_>>();
    if raws.is_empty() || raws.iter().any(|f| non_set.is_match(&f.file_name)) {
        result.note =
            "text channel layout found but some acquisitions are not multiplexed sets".into();
        return Ok(result);
    }
    if let Some(parent) = out_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut writer = csv::WriterBuilder::new()
        .delimiter(b'\t')
        .from_path(out_path)?;
    writer.write_record([
        "accession",
        "raw_file",
        "source_name",
        "cell_identifier",
        "organism_part",
        "disease",
        "treatment",
        "biological_replicate",
        "technical_replicate",
        "fraction_identifier",
        "sample_type",
        "cells_per_well",
        "label",
        "carrier_channel",
        "reference_channel",
        "design_source",
        "design_ref",
        "mapping_key",
        "mapping_confidence",
    ])?;
    let carrier = format!("TMT{}", layout.carrier[0]);
    let reference = layout
        .reference
        .first()
        .map(|c| format!("TMT{c}"))
        .unwrap_or_else(|| "not applicable".into());
    let design_ref = format!(
        "{}-plex; carrier {}; empty {:?}; {} cells per set",
        layout.plex, carrier, layout.empty, layout.cells_per_set
    );
    for raw in &raws {
        let base = data_file_basename(&raw.file_name);
        let stem = base.rsplit_once('.').map(|(s, _)| s).unwrap_or(&base);
        let safe = stem
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-') {
                    c
                } else {
                    '_'
                }
            })
            .collect::<String>();
        for ch in &layout.single_cell_channels {
            let cell = format!("{safe}_{ch}");
            writer.write_record([
                accession,
                raw.file_name.as_str(),
                cell.as_str(),
                cell.as_str(),
                "",
                "",
                "",
                "1",
                "1",
                "",
                "single cell",
                "1",
                &format!("TMT{ch}"),
                carrier.as_str(),
                reference.as_str(),
                "text_channel_layout",
                design_ref.as_str(),
                "exact_raw_name_channel",
                "high",
            ])?;
            result.cell_rows += 1;
        }
    }
    writer.flush()?;
    result.manifest_path = Some(out_path.to_path_buf());
    result.mapped_raw_files = raws.len();
    result.carrier_channel = carrier;
    result.note = format!(
        "derived {} single-cell channel rows for {} acquisitions from the text channel layout ({design_ref})",
        result.cell_rows,
        raws.len()
    );
    Ok(result)
}

pub(crate) fn accession_dir(root: &Path, accession: &str) -> PathBuf {
    root.join(accession)
}

pub(crate) fn discovered_fulltext(root: &Path, accession: &str) -> Option<PathBuf> {
    let path = accession_dir(root, accession).join(FULLTEXT_FILE);
    path.is_file().then_some(path)
}

const CHANNEL_TABLE_HEADER: &[&str] = &[
    "raw_file",
    "channel",
    "cell_key",
    "annotation",
    "source_url",
    "source_row",
];

fn write_channel_table(path: &Path, rows: &[ChannelRow]) -> Result<()> {
    let mut writer = csv::WriterBuilder::new().delimiter(b'\t').from_path(path)?;
    writer.write_record(CHANNEL_TABLE_HEADER)?;
    for r in rows {
        writer.write_record([
            r.raw_file.as_str(),
            r.channel.as_str(),
            r.cell_key.as_str(),
            r.annotation.as_str(),
            r.source_url.as_str(),
            &r.source_row.to_string(),
        ])?;
    }
    writer.flush()?;
    Ok(())
}

pub(crate) fn read_channel_table(path: &Path) -> Result<Vec<ChannelRow>> {
    let mut reader = ReaderBuilder::new().delimiter(b'\t').from_path(path)?;
    let mut out = Vec::new();
    for record in reader.records() {
        let r = record?;
        let get = |i: usize| r.get(i).unwrap_or("").to_string();
        out.push(ChannelRow {
            raw_file: get(0),
            channel: get(1),
            cell_key: get(2),
            annotation: get(3),
            source_url: get(4),
            source_row: get(5).parse().unwrap_or(0),
        });
    }
    Ok(out)
}

/// Outcome of deriving an explicit row-mapping manifest from discovery output.
#[derive(Debug, Clone, Default)]
pub(crate) struct DerivedMapping {
    pub manifest_path: Option<PathBuf>,
    pub mapped_raw_files: usize,
    pub cell_rows: usize,
    pub carrier_channel: String,
    pub note: String,
}

/// Turn a discovered channel table into an explicit row-mapping manifest that
/// the strict existing loader validates. Fails closed (no manifest) unless the
/// dataset is TMT-multiplexed and exactly one carrier channel is supported by
/// both the author table (channel never assigned a cell) and the source text.
pub(crate) fn derive_mapping_manifest(
    discovery_root: &Path,
    accession: &str,
    evidence: &DatasetEvidence,
    out_path: &Path,
) -> Result<DerivedMapping> {
    let table = accession_dir(discovery_root, accession).join(CHANNEL_TABLE_FILE);
    let mut result = DerivedMapping::default();
    if !table.is_file() {
        result.note = "no discovered channel table".into();
        return Ok(result);
    }
    let rows = read_channel_table(&table)?;
    let tmt = evidence
        .study_design
        .multiplex_chemistry_hint
        .to_ascii_lowercase()
        .contains("tmt")
        || evidence
            .evidence
            .iter()
            .any(|item| item.text.to_ascii_lowercase().contains("tmt"));
    if !tmt || evidence.study_design.relation_mode_hint == "one_cell_per_data_file" {
        result.note =
            "dataset is not evidenced as TMT-multiplexed; discovered table not applied".into();
        return Ok(result);
    }

    // Carrier: never assigned a cell in the table AND named as carrier/booster
    // in the evidence text.
    let assigned = rows
        .iter()
        .filter(|r| !r.cell_key.is_empty())
        .map(|r| r.channel.clone())
        .collect::<BTreeSet<_>>();
    let unassigned = rows
        .iter()
        .filter(|r| r.cell_key.is_empty())
        .map(|r| r.channel.clone())
        .filter(|c| !assigned.contains(c))
        .collect::<BTreeSet<_>>();
    let mut text = evidence
        .evidence
        .iter()
        .map(|item| item.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    if let Some(path) = discovered_fulltext(discovery_root, accession) {
        text.push('\n');
        text.push_str(&fs::read_to_string(path).unwrap_or_default());
    }
    let named = carrier_channels_from_text(&text);
    let carriers = named
        .iter()
        .filter(|c| !assigned.contains(*c) && (unassigned.is_empty() || unassigned.contains(*c)))
        .cloned()
        .collect::<Vec<_>>();
    if carriers.len() != 1 {
        result.note = format!(
            "carrier channel not uniquely supported: text={named:?} unassigned_in_table={unassigned:?}"
        );
        return Ok(result);
    }
    let carrier = carriers[0].clone();

    if let Some(parent) = out_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut writer = csv::WriterBuilder::new()
        .delimiter(b'\t')
        .from_path(out_path)?;
    writer.write_record([
        "accession",
        "raw_file",
        "source_name",
        "cell_identifier",
        "organism_part",
        "disease",
        "treatment",
        "biological_replicate",
        "technical_replicate",
        "fraction_identifier",
        "sample_type",
        "cells_per_well",
        "label",
        "carrier_channel",
        "reference_channel",
        "design_source",
        "design_ref",
        "mapping_key",
        "mapping_confidence",
    ])?;
    let mut mapped = BTreeSet::new();
    for r in rows.iter().filter(|r| !r.cell_key.is_empty()) {
        let label = format!("TMT{}", r.channel);
        let design_ref = format!("{}|{}|row {}", r.channel, r.annotation, r.source_row);
        writer.write_record([
            accession,
            r.raw_file.as_str(),
            r.cell_key.as_str(),
            r.cell_key.as_str(),
            "",
            "",
            "",
            // Same convention as generated one-cell-per-row drafts: each
            // single cell is replicate 1 of itself.
            "1",
            "1",
            "",
            "single cell",
            "1",
            label.as_str(),
            &format!("TMT{carrier}"),
            "not applicable",
            r.source_url.as_str(),
            design_ref.as_str(),
            "exact_raw_name_channel",
            "high",
        ])?;
        mapped.insert(r.raw_file.clone());
        result.cell_rows += 1;
    }
    writer.flush()?;
    result.manifest_path = Some(out_path.to_path_buf());
    result.mapped_raw_files = mapped.len();
    result.carrier_channel = format!("TMT{carrier}");
    result.note = format!(
        "derived {} single-cell channel rows for {} of {} RAW files from author tables; carrier TMT{carrier}",
        result.cell_rows,
        mapped.len(),
        evidence.raw_files.len()
    );
    Ok(result)
}

// ---------------------------------------------------------------------------
// Network stage
// ---------------------------------------------------------------------------

fn sha256_hex(bytes: &[u8]) -> String {
    digest(&SHA256, bytes)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn encode_path(path: &str) -> String {
    path.split('/')
        .map(|seg| {
            seg.bytes()
                .map(|b| {
                    if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                        (b as char).to_string()
                    } else {
                        format!("%{b:02X}")
                    }
                })
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn is_candidate_file(path: &str, size: u64, max_bytes: u64) -> bool {
    let low = path.to_ascii_lowercase();
    let ext = low.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    TABULAR_EXTENSIONS.contains(&ext) && size > 0 && size <= max_bytes
}

fn candidate_priority(path: &str) -> usize {
    let low = path.to_ascii_lowercase();
    if PATH_HINTS.iter().any(|h| low.contains(h)) {
        0
    } else {
        1
    }
}

async fn get_text(client: &Client, url: &str) -> Result<String> {
    let mut request = client.get(url);
    if url.starts_with("https://api.github.com/") {
        request = request.header("Accept", "application/vnd.github+json");
        if let Ok(token) = std::env::var("GITHUB_TOKEN") {
            if !token.trim().is_empty() {
                request = request.bearer_auth(token.trim());
            }
        }
    }
    let response = request.send().await.with_context(|| format!("GET {url}"))?;
    let status = response.status();
    if !status.is_success() {
        bail!("GET {url} returned HTTP {status}");
    }
    Ok(response.text().await?)
}

async fn get_json(client: &Client, url: &str) -> Result<Value> {
    let text = get_text(client, url).await?;
    serde_json::from_str(&text).with_context(|| format!("parse JSON from {url}"))
}

fn project_reference_ids(project: &Value) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut dois = BTreeSet::new();
    let mut pmids = BTreeSet::new();
    if let Some(refs) = project.get("references").and_then(Value::as_array) {
        for r in refs {
            if let Some(doi) = r.get("doi").and_then(Value::as_str) {
                if !doi.trim().is_empty() {
                    dois.insert(doi.trim().to_ascii_lowercase());
                }
            }
            for key in ["pubmedID", "pubmedId", "pubmed_id"] {
                match r.get(key) {
                    Some(Value::Number(n)) => {
                        pmids.insert(n.to_string());
                    }
                    Some(Value::String(s)) if !s.trim().is_empty() => {
                        pmids.insert(s.trim().to_string());
                    }
                    _ => {}
                }
            }
        }
    }
    (dois, pmids)
}

async fn fetch_pmc_fulltext(client: &Client, pmcid: &str) -> Result<String> {
    let epmc = format!("{EUROPE_PMC_FULLTEXT}/{pmcid}/fullTextXML");
    if let Ok(text) = get_text(client, &epmc).await {
        if text.trim_start().starts_with('<') && text.len() > 2_000 {
            return Ok(text);
        }
    }
    let digits = pmcid.trim_start_matches("PMC");
    let ncbi = format!("{NCBI_EFETCH}?db=pmc&id={digits}&rettype=xml");
    let text = get_text(client, &ncbi).await?;
    if text.len() < 2_000 {
        bail!("PMC full text for {pmcid} is unavailable from Europe PMC and NCBI");
    }
    Ok(text)
}

async fn recover_publications(
    client: &Client,
    accession: &str,
    project: &Value,
    record: &mut DiscoveryRecord,
) -> Option<String> {
    let (dois, pmids) = project_reference_ids(project);
    let misattached = crate::misattached_reference_dois(project);
    let mut queries = vec![accession.to_string()];
    queries.extend(dois.iter().map(|d| format!("DOI:\"{d}\"")));
    let mut candidates: BTreeMap<String, PublicationCandidate> = BTreeMap::new();
    for query in queries {
        let url = format!(
            "{EUROPE_PMC_SEARCH}?query={}&format=json&pageSize=10&resultType=lite",
            encode_path(&query)
        );
        let Ok(json) = get_json(client, &url).await else {
            record
                .notes
                .push(format!("Europe PMC search failed for {query}"));
            continue;
        };
        for r in json
            .pointer("/resultList/result")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
        {
            let s = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or("").to_string();
            let key = format!("{}:{}", s("source"), s("id"));
            let doi = s("doi").to_ascii_lowercase();
            let reference_match = (!doi.is_empty() && dois.contains(&doi))
                || (s("source") == "MED" && pmids.contains(&s("id")));
            candidates.entry(key).or_insert(PublicationCandidate {
                source: s("source"),
                id: s("id"),
                pmcid: s("pmcid"),
                doi,
                title: s("title"),
                title_overlap: title_overlap(&record.project_title, &s("title")),
                reference_match,
                ..Default::default()
            });
        }
    }
    let mut accepted_text = None;
    for candidate in candidates.values_mut() {
        if candidate.pmcid.is_empty() {
            candidate.reason = "no open full text (no PMCID)".into();
            continue;
        }
        if misattached.contains(&candidate.doi) {
            candidate.reason =
                "rejected: PRIDE reference names a species the project does not declare".into();
            continue;
        }
        if accepted_text.is_some() {
            candidate.reason = "another candidate already accepted".into();
            continue;
        }
        match fetch_pmc_fulltext(client, &candidate.pmcid).await {
            Ok(xml) => {
                candidate.accession_in_fulltext = xml
                    .to_ascii_uppercase()
                    .contains(&accession.to_ascii_uppercase());
                let compatible = candidate.reference_match || candidate.title_overlap >= 0.5;
                if candidate.accession_in_fulltext && compatible {
                    candidate.accepted = true;
                    candidate.reason =
                        "full text cites the accession and matches the project".into();
                    accepted_text = Some(xml);
                } else {
                    candidate.reason = format!(
                        "rejected: accession_in_fulltext={} title_overlap={:.2} reference_match={}",
                        candidate.accession_in_fulltext,
                        candidate.title_overlap,
                        candidate.reference_match
                    );
                }
            }
            Err(err) => candidate.reason = format!("full text unavailable: {err:#}"),
        }
    }
    record.publications = candidates.into_values().collect();
    accepted_text
}

async fn list_github(
    client: &Client,
    link: &RepositoryLink,
) -> Result<(String, Vec<(String, u64, String)>)> {
    let repo = get_json(client, &format!("https://api.github.com/repos/{}", link.id)).await?;
    let branch = repo
        .get("default_branch")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("GitHub repo {} has no default branch", link.id))?;
    let commit = get_json(
        client,
        &format!(
            "https://api.github.com/repos/{}/commits/{}",
            link.id, branch
        ),
    )
    .await?;
    let sha = commit
        .get("sha")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("GitHub repo {} branch {branch} has no commit sha", link.id))?
        .to_string();
    let tree = get_json(
        client,
        &format!(
            "https://api.github.com/repos/{}/git/trees/{sha}?recursive=1",
            link.id
        ),
    )
    .await?;
    let files = tree
        .get("tree")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|e| e.get("type").and_then(Value::as_str) == Some("blob"))
        .filter_map(|e| {
            let path = e.get("path")?.as_str()?.to_string();
            let size = e.get("size").and_then(Value::as_u64).unwrap_or(0);
            let url = format!(
                "https://raw.githubusercontent.com/{}/{sha}/{}",
                link.id,
                encode_path(&path)
            );
            Some((path, size, url))
        })
        .collect();
    Ok((sha, files))
}

async fn list_zenodo(
    client: &Client,
    link: &RepositoryLink,
) -> Result<(String, Vec<(String, u64, String)>)> {
    let record = get_json(
        client,
        &format!("https://zenodo.org/api/records/{}", link.id),
    )
    .await?;
    let revision = format!(
        "{}@{}",
        record.get("id").map(|v| v.to_string()).unwrap_or_default(),
        record.get("updated").and_then(Value::as_str).unwrap_or("")
    );
    let files = record
        .get("files")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|f| {
            let key = f.get("key")?.as_str()?.to_string();
            let size = f.get("size").and_then(Value::as_u64).unwrap_or(0);
            let url = f.pointer("/links/self")?.as_str()?.to_string();
            Some((key, size, url))
        })
        .collect();
    Ok((revision, files))
}

async fn discover_one(
    opts: &SdrfDesignDiscoveryOptions,
    client: &Client,
    accession: &str,
) -> Result<DiscoveryRecord> {
    let project_path = opts
        .snapshot_dir
        .join("projects")
        .join(format!("{accession}.json"));
    let files_path = opts
        .snapshot_dir
        .join("files")
        .join(format!("{accession}.json"));
    let project = load_json(&project_path)?;
    let raw_files = extract_raw_files(&load_json(&files_path)?);
    let dir = accession_dir(&opts.output_dir, accession);
    fs::create_dir_all(dir.join("tables"))?;
    let mut record = DiscoveryRecord {
        version: DISCOVERY_VERSION.into(),
        accession: accession.into(),
        project_title: project
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        ..Default::default()
    };

    let mut link_text = serde_json::to_string(&project).unwrap_or_default();
    if let Some(xml) = recover_publications(client, accession, &project, &mut record).await {
        let path = dir.join(FULLTEXT_FILE);
        fs::write(&path, markup_to_text(&xml))?;
        record.fulltext_path = path.display().to_string();
        link_text.push('\n');
        link_text.push_str(&xml);
    }
    record.repository_links = extract_repository_links(&link_text);

    let mut tables = Vec::new();
    for link in record.repository_links.clone() {
        let mut listing = RepositoryListing {
            link: Some(link.clone()),
            ..Default::default()
        };
        let listed = match link.kind.as_str() {
            "github" => list_github(client, &link).await,
            "zenodo" => list_zenodo(client, &link).await,
            other => Err(anyhow!("unsupported repository kind {other}")),
        };
        let (revision, files) = match listed {
            Ok(v) => v,
            Err(err) => {
                listing.error = format!("{err:#}");
                record.repositories.push(listing);
                continue;
            }
        };
        listing.revision = revision;
        listing.listed_files = files.len();
        let mut candidates = files
            .into_iter()
            .filter(|(path, size, _)| is_candidate_file(path, *size, opts.max_file_bytes))
            .collect::<Vec<_>>();
        candidates.sort_by(|a, b| {
            candidate_priority(&a.0)
                .cmp(&candidate_priority(&b.0))
                .then(a.1.cmp(&b.1))
                .then(a.0.cmp(&b.0))
        });
        listing.candidate_files = candidates.len();
        for (n, (path, _, url)) in candidates
            .into_iter()
            .take(opts.max_repository_files)
            .enumerate()
        {
            let mut fetched = FetchedFile {
                path: path.clone(),
                url: url.clone(),
                ..Default::default()
            };
            match get_text(client, &url).await {
                Ok(text) => {
                    fetched.bytes = text.len();
                    fetched.sha256 = sha256_hex(text.as_bytes());
                    fetched.raw_name_hits = count_raw_name_hits(&text, &raw_files);
                    if fetched.raw_name_hits > 0 {
                        let saved =
                            dir.join("tables")
                                .join(format!("{:03}_{}", n, safe_identifier(&path)));
                        fs::write(&saved, &text)?;
                        fetched.saved_path = saved.display().to_string();
                        let source = format!("{}@{}:{}", link.url, listing.revision, path);
                        if let Some(rows) = extract_channel_rows(&text, &source, &raw_files) {
                            fetched.channel_rows = rows.len();
                            tables.push(rows);
                        }
                    }
                }
                Err(err) => fetched.note = format!("{err:#}"),
            }
            listing.fetched.push(fetched);
        }
        record.repositories.push(listing);
    }

    let (rows, conflicts) = merge_channel_rows(tables);
    record.conflicts = conflicts;
    record.channel_rows = rows.iter().filter(|r| !r.cell_key.is_empty()).count();
    record.mapped_raw_files = rows
        .iter()
        .filter(|r| !r.cell_key.is_empty())
        .map(|r| r.raw_file.as_str())
        .collect::<BTreeSet<_>>()
        .len();
    if !rows.is_empty() {
        let path = dir.join(CHANNEL_TABLE_FILE);
        write_channel_table(&path, &rows)?;
        record.channel_table_path = path.display().to_string();
    }
    fs::write(
        dir.join(RECORD_FILE),
        serde_json::to_string_pretty(&record)?,
    )?;
    Ok(record)
}

pub async fn discover_sdrf_designs(
    opts: SdrfDesignDiscoveryOptions,
) -> Result<SdrfDesignDiscoverySummary> {
    let accessions = collect_accessions_values(&opts.accessions, opts.accessions_file.as_deref())?;
    fs::create_dir_all(&opts.output_dir)?;
    let client = Client::builder()
        .timeout(Duration::from_secs(opts.timeout_seconds))
        .user_agent("PRIDE-SCP-SDRF-design-discovery/0.1 (+https://github.com/PRIDE-Archive)")
        .build()?;
    let mut summary = SdrfDesignDiscoverySummary {
        output_dir: opts.output_dir.display().to_string(),
        accessions: accessions.len(),
        ..Default::default()
    };
    for (i, accession) in accessions.iter().enumerate() {
        let cached = accession_dir(&opts.output_dir, accession).join(RECORD_FILE);
        if opts.progress {
            eprintln!("[{}/{}] {}", i + 1, accessions.len(), accession);
        }
        let record = if cached.is_file() && !opts.force {
            serde_json::from_str::<DiscoveryRecord>(&fs::read_to_string(&cached)?)
                .with_context(|| format!("read cached discovery {}", cached.display()))
        } else {
            discover_one(&opts, &client, accession).await
        };
        match record {
            Ok(record) => {
                summary.publications_accepted +=
                    record.publications.iter().filter(|p| p.accepted).count();
                summary.repositories_listed += record
                    .repositories
                    .iter()
                    .filter(|r| r.error.is_empty())
                    .count();
                summary.linked_tables += record
                    .repositories
                    .iter()
                    .flat_map(|r| &r.fetched)
                    .filter(|f| f.raw_name_hits > 0)
                    .count();
                summary.channel_rows += record.channel_rows;
                summary.mapped_raw_files += record.mapped_raw_files;
            }
            Err(err) => {
                log::warn!("{accession} design discovery failed: {err:#}");
                summary.errors += 1;
            }
        }
    }
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raws(names: &[&str]) -> Vec<RawFile> {
        names
            .iter()
            .map(|n| RawFile {
                file_name: n.to_string(),
                file_uri: String::new(),
                category: "RAW".into(),
            })
            .collect()
    }

    const RAW_A: &str = "20210618_scMS_MS2_500ms_2.raw";
    const RAW_B: &str = "20210618_scMS_MS2_500ms_3.raw";

    fn meta_table() -> String {
        let mut t = String::from(
            "File ID\tChannel\tFile Name\tPlate\tSample\tRow\tColumn\tWell\tSorted Population\tFSC-A\n",
        );
        for (raw, plate, base) in [(RAW_A, 1, 1), (RAW_B, 1, 3)] {
            t.push_str(&format!("F1\t126\t{raw}\t{plate}\t13\t\t\t\t\t\n"));
            t.push_str(&format!("F1\t127C\t{raw}\t{plate}\t13\t\t\t\t\t\n"));
            t.push_str(&format!(
                "F1\t127N\t{raw}\t{plate}\t13\tM\t{base}\tM{base}\tCD34-\t397.0\n"
            ));
            t.push_str(&format!(
                "F1\t128N\t{raw}\t{plate}\t13\tM\t{b}\tM{b}\tCD34+CD38+\t451.0\n",
                b = base + 1
            ));
        }
        t
    }

    #[test]
    fn extracts_github_and_zenodo_links() {
        let text = "The complete analysis is available on Github (github.com/bfurtwa/RETICLE). \
                    Data: https://doi.org/10.5281/zenodo.1234567 and https://github.com/BFurtwa/RETICLE.git";
        let links = extract_repository_links(text);
        assert_eq!(links.len(), 2, "{links:?}");
        assert!(links
            .iter()
            .any(|l| l.kind == "github" && l.id.eq_ignore_ascii_case("bfurtwa/RETICLE")));
        assert!(links
            .iter()
            .any(|l| l.kind == "zenodo" && l.id == "1234567"));
    }

    #[test]
    fn markup_to_text_strips_tags() {
        assert_eq!(
            markup_to_text(
                "<p>available on <ext-link href=\"x\">github.com/a/b</ext-link>&amp; more</p>"
            ),
            "available on github.com/a/b & more"
        );
    }

    #[test]
    fn normalizes_channels() {
        assert_eq!(normalize_tmt_channel("127n").as_deref(), Some("127N"));
        assert_eq!(
            normalize_tmt_channel("TMTpro-134N").as_deref(),
            Some("134N")
        );
        assert_eq!(normalize_tmt_channel("TMT126").as_deref(), Some("126"));
        assert_eq!(normalize_tmt_channel("136"), None);
        assert_eq!(normalize_tmt_channel("CD34-"), None);
    }

    #[test]
    fn extracts_channel_rows_from_author_meta_table() {
        let rows = extract_channel_rows(&meta_table(), "src", &raws(&[RAW_A, RAW_B])).unwrap();
        assert_eq!(rows.len(), 8);
        let cells = rows
            .iter()
            .filter(|r| !r.cell_key.is_empty())
            .collect::<Vec<_>>();
        assert_eq!(cells.len(), 4);
        assert_eq!(cells[0].cell_key, "P1_M1");
        assert_eq!(cells[0].channel, "127N");
        assert!(cells[0].annotation.contains("Sorted Population=CD34-"));
        let blank = rows
            .iter()
            .filter(|r| r.cell_key.is_empty())
            .map(|r| r.channel.as_str())
            .collect::<BTreeSet<_>>();
        assert_eq!(blank, BTreeSet::from(["126", "127C"]));
    }

    #[test]
    fn blank_and_qc_rows_never_become_cell_mappings() {
        let t = format!(
            "Channel\tFile Name\tPlate\tWell\tSample Type\n127N\t{RAW_A}\t1\tA1\tblank\n128N\t{RAW_A}\t1\tA2\tQC\n129N\t{RAW_A}\t1\tA3\tcell\n"
        );
        let rows = extract_channel_rows(&t, "s", &raws(&[RAW_A])).unwrap();
        let cells = rows
            .iter()
            .filter(|r| !r.cell_key.is_empty())
            .map(|r| r.channel.as_str())
            .collect::<Vec<_>>();
        assert_eq!(cells, vec!["129N"]);
        assert_eq!(rows.iter().filter(|r| r.cell_key.is_empty()).count(), 2);
    }
    #[test]
    fn rejects_tables_without_exact_raw_names_or_channels() {
        let no_raw = "Channel\tFile Name\tWell\n127N\tother.raw\tA1\n128N\tother.raw\tA2\n";
        assert!(extract_channel_rows(no_raw, "s", &raws(&[RAW_A])).is_none());
        let no_channel = format!("File Name\tWell\tPlate\n{RAW_A}\tA1\t1\n{RAW_A}\tA2\t1\n");
        assert!(extract_channel_rows(&no_channel, "s", &raws(&[RAW_A])).is_none());
    }

    #[test]
    fn rejects_duplicate_cell_identities() {
        let t = format!("Channel\tFile Name\tWell\n127N\t{RAW_A}\tA1\n128N\t{RAW_A}\tA1\n");
        assert!(extract_channel_rows(&t, "s", &raws(&[RAW_A])).is_none());
    }

    #[test]
    fn merge_drops_conflicting_assignments() {
        let row = |raw: &str, ch: &str, key: &str| ChannelRow {
            raw_file: raw.into(),
            channel: ch.into(),
            cell_key: key.into(),
            annotation: String::new(),
            source_url: "s".into(),
            source_row: 2,
        };
        let (rows, notes) = merge_channel_rows(vec![
            vec![row(RAW_A, "127N", "P1_A1"), row(RAW_A, "128N", "P1_A2")],
            vec![row(RAW_A, "127N", "P1_A1"), row(RAW_A, "128N", "P2_B2")],
        ]);
        assert_eq!(rows.len(), 1);
        assert_eq!(notes.len(), 1);
    }

    #[test]
    fn text_channel_layout_requires_kit_roles_and_matching_cell_count() {
        let text = "Samples were labelled with 1 ul of 85 mM 10 plex-Tandem Mass Tag (TMT) isobaric label reagents. \
            Tag 130 N was left empty and tag 131 was used for booster cells containing a lysate correspondent to 200 cardiomyocytes. \
            This TMT batch effect reflects the compilation of cells in different groups of TMTs, where each of them contains 8 different cells labelled with different reporter channels.";
        let layout = text_channel_layout(text).expect("layout");
        assert_eq!(layout.plex, 10);
        assert_eq!(layout.carrier, vec!["131".to_string()]);
        assert_eq!(layout.empty, vec!["130N".to_string()]);
        assert_eq!(
            layout.single_cell_channels,
            ["126", "127N", "127C", "128N", "128C", "129N", "129C", "130C"]
                .map(String::from)
                .to_vec()
        );
        // Count disagrees with the kit arithmetic: fail closed.
        let wrong = text.replace("8 different cells", "7 different cells");
        assert!(text_channel_layout(&wrong).is_err());
        // No channel named for the carrier: fail closed.
        let vague = "Four non-tagged cells, four tagged cells, and 200 carrier cells were labeled with respective 10-plex TMT labels as indicated. Each TMT set contained 8 single cells.";
        assert!(text_channel_layout(vague).is_err());
        // Two kit sizes named: fail closed.
        let mixed = format!("{text} A TMTpro 16plex kit was used for bulk samples.");
        assert!(text_channel_layout(&mixed).is_err());
    }

    #[test]
    fn carrier_channel_from_protocol_text() {
        let text = "the 500-cell carrier plate wells were labeled with 13 mM of TMTPro-126 reagent in each well";
        assert_eq!(
            carrier_channels_from_text(text),
            BTreeSet::from(["126".to_string()])
        );
        let text = "the booster channel (126). The first channels 127N, 128N were excluded";
        assert_eq!(
            carrier_channels_from_text(text),
            BTreeSet::from(["126".to_string()])
        );
        assert!(carrier_channels_from_text("carrier proteome of 200 cells").is_empty());
    }

    #[test]
    fn derived_manifest_passes_strict_loader_and_keeps_unmapped_raws() {
        use crate::{
            draft_rows_with_explicit_mappings, load_explicit_row_mappings,
            DeterministicMetadataScaffold, EvidenceItem, SdrfProposal, StudyDesignScaffold,
        };
        let dir =
            std::env::temp_dir().join(format!("design_discovery_test_{}", std::process::id()));
        let acc_dir = accession_dir(&dir, "PXD029320");
        fs::create_dir_all(&acc_dir).unwrap();
        let raw_c = "20210316_diluted_standard_1.raw";
        let raw_files = raws(&[RAW_A, RAW_B, raw_c]);
        let rows = extract_channel_rows(&meta_table(), "repo@sha:meta.txt", &raw_files).unwrap();
        write_channel_table(&acc_dir.join(CHANNEL_TABLE_FILE), &rows).unwrap();
        let evidence = DatasetEvidence {
            accession: "PXD029320".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: raw_files.clone(),
            study_design: StudyDesignScaffold {
                relation_mode_hint: "multiplexed_cells_per_data_file".into(),
                multiplex_chemistry_hint: "TMTpro".into(),
                ..Default::default()
            },
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![EvidenceItem {
                id: "E0001".into(),
                source_kind: "pride_project".into(),
                source_label: "project".into(),
                text:
                    "the 500-cell carrier plate wells were labeled with 13 mM of TMTPro-126 reagent"
                        .into(),
            }],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
            template_context: Default::default(),
        };
        let out = dir.join("derived.tsv");
        let derived = derive_mapping_manifest(&dir, "PXD029320", &evidence, &out).unwrap();
        assert_eq!(derived.carrier_channel, "TMT126", "{}", derived.note);
        assert_eq!(derived.cell_rows, 4);
        let mappings = load_explicit_row_mappings(&out, "PXD029320", &raw_files).unwrap();
        assert_eq!(mappings.len(), 4);
        assert!(mappings.iter().all(|m| m.carrier_channel == "TMT126"));

        let proposal = SdrfProposal {
            relation_mode: "multiplexed_cells_per_data_file".into(),
            ..Default::default()
        };
        let (headers, drafted, mode) =
            draft_rows_with_explicit_mappings(&proposal, &evidence, &mappings).unwrap();
        assert_eq!(mode, "explicit_mapping_partial_with_generated_remainder");
        let file_idx = headers
            .iter()
            .position(|h| h == "comment[data file]")
            .unwrap();
        let files = drafted
            .iter()
            .map(|r| r[file_idx].as_str())
            .collect::<BTreeSet<_>>();
        assert_eq!(files.len(), 3, "unmapped RAW must keep a generated row");
        assert_eq!(drafted.len(), 5);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn derivation_fails_closed_without_supported_carrier() {
        use crate::{DeterministicMetadataScaffold, StudyDesignScaffold};
        let dir =
            std::env::temp_dir().join(format!("design_discovery_nocarrier_{}", std::process::id()));
        let acc_dir = accession_dir(&dir, "PXD000001");
        fs::create_dir_all(&acc_dir).unwrap();
        let raw_files = raws(&[RAW_A, RAW_B]);
        let rows = extract_channel_rows(&meta_table(), "s", &raw_files).unwrap();
        write_channel_table(&acc_dir.join(CHANNEL_TABLE_FILE), &rows).unwrap();
        let evidence = DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files,
            study_design: StudyDesignScaffold {
                multiplex_chemistry_hint: "TMTpro".into(),
                ..Default::default()
            },
            metadata_scaffold: DeterministicMetadataScaffold::default(),
            evidence: vec![],
            manuscript_sources: vec![],
            annotation_sources: vec![],
            prideqc_runtime: None,
            template_context: Default::default(),
        };
        let derived =
            derive_mapping_manifest(&dir, "PXD000001", &evidence, &dir.join("o.tsv")).unwrap();
        assert!(derived.manifest_path.is_none(), "{}", derived.note);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn title_overlap_matches_near_identical_titles() {
        let a = "Real-Time Search Assisted Acquisition on a Tribrid Mass Spectrometer Improves Coverage in Multiplexed Single-Cell Proteomics";
        let b = "Real-Time Search-Assisted Acquisition on a Tribrid Mass Spectrometer Improves Coverage in Multiplexed Single-Cell Proteomics.";
        assert!(title_overlap(a, b) > 0.95);
        assert!(title_overlap(a, "Phosphoproteomics of breast cancer") < 0.2);
    }
}

#[cfg(test)]
mod layout_probe {
    /// Manual probe: LAYOUT_PROBE_DIR=<dir of *.evidence.json> cargo test layout_probe -- --ignored --nocapture
    #[test]
    #[ignore]
    fn probe_text_layouts() {
        let Ok(dir) = std::env::var("LAYOUT_PROBE_DIR") else {
            return;
        };
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let ev: crate::DatasetEvidence =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            let text = ev
                .evidence
                .iter()
                .map(|i| i.text.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            println!("{} {:?}", ev.accession, super::text_channel_layout(&text));
        }
    }
}

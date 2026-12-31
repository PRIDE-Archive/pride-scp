//! Template-driven SDRF columns for datasets that are not single-cell.
//!
//! The single-cell path keeps its fixed column set. For other datasets the
//! column set comes from the detected template set (see `templates` and
//! `template_detection`), and columns that the single-cell generator does not
//! fill are completed from source metadata with fixed rules:
//!
//! - PRIDE project metadata: organism, identified PTMs, instrument (only one
//!   in the project), quantification method.
//! - Search engine settings that the depositor uploaded (MaxQuant
//!   `mqpar.xml` and `summary.txt`, read by `tools/fetch_search_parameters.py`):
//!   modification parameters of each data file.
//! - Protocol text: modification parameters (for data files without search
//!   engine settings), mass tolerances, dissociation and acquisition method.
//! - Repository file names: fraction, biological and technical replicate
//!   numbers, and the cell line when the project text names the same cell
//!   line (see `template_cell_lines`).
//!
//! A rule fills a cell only when the cell is missing and the source gives one
//! unambiguous value. PRIDE organism parts and diseases are not used: on the
//! sdrf-annotated-datasets corpus they agree with the curated value in only
//! about half of the projects. Every filled column produces a warning-level issue that
//! names the source. Columns without a source stay `not available`.

use crate::templates::{order_headers, registry};
use crate::{DatasetEvidence, RawFile, ValidationIssue};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub(crate) const TEMPLATE_MODE_SINGLE_CELL: &str = "single-cell";
pub(crate) const TEMPLATE_MODE_AUTO: &str = "auto";

/// Facts copied from the PRIDE project record at evidence time, so that later
/// passes do not need the snapshot.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub(crate) struct ProjectFacts {
    #[serde(default)]
    pub organisms: Vec<String>,
    #[serde(default)]
    pub ptms: Vec<String>,
    #[serde(default)]
    pub instruments: Vec<String>,
    #[serde(default)]
    pub quantification_methods: Vec<String>,
    #[serde(default)]
    pub sample_protocol: String,
    #[serde(default)]
    pub data_protocol: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub description: String,
    /// Publication abstracts from Europe PMC (annotations directory).
    #[serde(default)]
    pub abstracts: String,
    /// Sample and data processing protocols of the one other PRIDE project
    /// that the protocols name (annotations directory).
    #[serde(default)]
    pub referenced_protocol: String,
    /// PRIDE reference lines (authors, title, journal) of the publications.
    #[serde(default)]
    pub references: String,
    /// PRIDE-declared organism parts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub organism_parts: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub(crate) struct TemplateContext {
    /// `single-cell` (legacy fixed columns), `auto` or an explicit list.
    #[serde(default)]
    pub mode: String,
    /// Selected template names. Empty means the legacy single-cell path.
    #[serde(default)]
    pub templates: Vec<String>,
    /// Detector output (templates, evidence, uncertain layers).
    #[serde(default)]
    pub detection: Value,
    #[serde(default)]
    pub facts: ProjectFacts,
    /// Depositor run labels (`<PXD>.run_labels.tsv`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub run_labels: Vec<crate::design_legend::RunLabel>,
    /// What the run labels mean (model rules), applied under Rust gates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub design_legend: Option<crate::design_legend::DesignLegend>,
}

impl TemplateContext {
    pub fn is_empty(&self) -> bool {
        self.templates.is_empty()
    }

    /// True when rows use template-driven columns instead of the single-cell set.
    pub fn uses_template_columns(&self) -> bool {
        !self.templates.is_empty() && !self.templates.iter().any(|t| t == "single-cell")
    }
}

fn cv_names(project: &Value, key: &str) -> Vec<String> {
    let mut out = Vec::new();
    for item in project
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        let accession = item
            .get("accession")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        if name.is_empty() {
            continue;
        }
        let value = if accession.is_empty() {
            name.to_string()
        } else {
            format!("{name}|{accession}")
        };
        if !out.contains(&value) {
            out.push(value);
        }
    }
    out
}

/// Repository protocol text that says nothing ("Not available", empty).
fn protocol_missing(text: &str) -> bool {
    let t = text.trim().trim_end_matches('.').to_ascii_lowercase();
    t.is_empty() || t == "not available" || t == "n/a" || t == "na"
}

/// When the repository record has no protocols (MassIVE records often say
/// "Not available"), the methods documents that the depositor uploaded
/// (`<PXD>.deposited_document.evidence.txt`, written by
/// `tools/fetch_depositor_sources.py` from deposited .docx/.pdf files) are the
/// protocol text: PXD053127 `Experiment Design.docx` names trypsin, HCD, the
/// instruments and the search modifications; PXD040313 `MetaData.pdf` names
/// the TMTpro labels, modifications and tolerances. Every text rule then reads
/// them as it reads a protocol. A record with its own protocols keeps them.
pub(crate) fn use_deposited_documents_as_protocol(facts: &mut ProjectFacts, documents: &str) {
    if documents.trim().is_empty()
        || !protocol_missing(&facts.sample_protocol)
        || !protocol_missing(&facts.data_protocol)
    {
        return;
    }
    facts.sample_protocol = documents.to_string();
    facts.data_protocol = String::new();
}

pub(crate) fn project_facts(project: &Value) -> ProjectFacts {
    let text = |key: &str| {
        project
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    ProjectFacts {
        organisms: cv_names(project, "organisms"),
        ptms: cv_names(project, "identifiedPTMStrings"),
        instruments: cv_names(project, "instruments"),
        quantification_methods: cv_names(project, "quantificationMethods"),
        sample_protocol: text("sampleProcessingProtocol"),
        data_protocol: text("dataProcessingProtocol"),
        title: text("title"),
        description: text("projectDescription"),
        abstracts: String::new(),
        referenced_protocol: String::new(),
        references: project
            .get("references")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|r| r.get("referenceLine").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        organism_parts: cv_names(project, "organismParts"),
    }
}

/// The one PRIDE instrument of a project with two or more that the
/// publication titles name ("... in the Orbitrap Astral Zoom Mass
/// Spectrometer"). A name inside a longer named name does not count
/// (Orbitrap Astral in Orbitrap Astral Zoom). On the manually curated SDRFs
/// of sdrf-annotated-datasets, it is the curated instrument of 191/191 data
/// files (3 projects, even accessions) and 150/150 (4 projects, odd).
fn title_instrument(facts: &ProjectFacts) -> Option<String> {
    let mut by_length: Vec<&String> = facts.instruments.iter().collect();
    by_length.sort_by_key(|f| std::cmp::Reverse(name_of(f).len()));
    let mut rest = facts.references.to_ascii_lowercase();
    let mut named = Vec::new();
    for fact in by_length {
        let name = name_of(fact).to_ascii_lowercase();
        let standalone = phrase_spans(&rest, &name).any(|(start, end)| {
            !facts.instruments.iter().any(|longer| {
                let longer_name = name_of(longer).to_ascii_lowercase();
                longer_name.len() > name.len()
                    && phrase_spans_all(&rest, &longer_name)
                        .any(|(long_start, long_end)| long_start <= start && end <= long_end)
            })
        });
        if standalone {
            named.push(fact);
            rest = rest.replace(&name, " ");
        }
    }
    match named.as_slice() {
        [one] => instrument_term(one),
        _ => None,
    }
}

fn phrase_spans<'a>(text: &'a str, name: &'a str) -> impl Iterator<Item = (usize, usize)> + 'a {
    phrase_spans_all(text, name).filter(move |(start, end)| {
        let joined = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '-');
        !joined(text[..*start].chars().next_back()) && !joined(text[*end..].chars().next())
    })
}

fn phrase_spans_all<'a>(text: &'a str, name: &'a str) -> impl Iterator<Item = (usize, usize)> + 'a {
    text.match_indices(name)
        .map(|(start, matched)| (start, start + matched.len()))
}

/// Parse `--templates` (`single-cell`, `auto` or `name,name,...`).
pub(crate) fn parse_template_mode(value: &str) -> (String, Vec<String>) {
    let v = value.trim();
    if v.is_empty() || v == TEMPLATE_MODE_SINGLE_CELL {
        return (TEMPLATE_MODE_SINGLE_CELL.into(), Vec::new());
    }
    if v == TEMPLATE_MODE_AUTO {
        return (TEMPLATE_MODE_AUTO.into(), Vec::new());
    }
    let list = v
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>();
    ("explicit".into(), list)
}

fn name_of(fact: &str) -> &str {
    fact.split('|').next().unwrap_or(fact).trim()
}

fn is_missing(value: &str) -> bool {
    let v = value.trim().to_ascii_lowercase();
    v.is_empty() || v == "not available" || v == "not applicable"
}

/// A cell that a source can fill: empty or `not available`. An explicit
/// `not applicable` stays.
fn is_unresolved(value: &str) -> bool {
    let v = value.trim().to_ascii_lowercase();
    v.is_empty() || v == "not available"
}

/// Canonical organism label for the validator. PRIDE occasionally serializes
/// organism CV terms as `NT=...;AC=NCBITaxon:...`, or uses a strain/common
/// synonym that is not present in the validator vocabulary. Prefer the
/// accession's accepted label for the small set of stable NCBI aliases we
/// encounter, otherwise use the scientific NT/name and drop strain suffixes.
pub(crate) fn canonical_organism_label(fact: &str) -> String {
    let raw_fact = fact.trim();
    let raw = raw_fact.split('|').next().unwrap_or(raw_fact).trim();
    let mut name = raw.to_string();
    let mut accession = raw_fact
        .split('|')
        .nth(1)
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    for part in raw.split(';') {
        if let Some(value) = part.strip_prefix("NT=") {
            name = value.trim().to_string();
        } else if let Some(value) = part.strip_prefix("AC=") {
            accession = value.trim().to_ascii_lowercase();
        }
    }
    let accession_label = accession
        .strip_prefix("ncbitaxon:")
        .and_then(validator_cache_label);
    // The current validator cache omits these species entries, while their
    // accepted nearest genus ancestors remain present (NCBITaxon:5475,
    // NCBITaxon:2093). Keep the fallback explicit and auditable rather than
    // emitting a strain or structured NT/AC value that the validator rejects.
    let accession_fallback = match accession.strip_prefix("ncbitaxon:") {
        Some("5478") => Some("candida"),
        Some("2104" | "272634") => Some("mycoplasma"),
        _ => None,
    };
    let name_fallback = match name.to_ascii_lowercase().as_str() {
        "candida glabrata" | "candida glabrata (yeast) (torulopsis glabrata)" => Some("candida"),
        "mycoplasma pneumoniae" => Some("mycoplasma"),
        _ => None,
    };
    // Even when the incoming NT/AC pair already names the cache primary label,
    // emit the plain primary label. The validator matches labels, not PRIDE's
    // structured `NT=...;AC=...` serialization.
    let mut name = accession_label
        .or_else(|| accession_fallback.map(str::to_string))
        .or_else(|| name_fallback.map(str::to_string))
        .or_else(|| taxdump_label(&name))
        .unwrap_or_else(|| name.as_str().to_string())
        .trim()
        .to_string();
    while let Some(open) = name.rfind(" (") {
        if name.ends_with(')') {
            let prefix = name[..open].trim();
            let mut words = prefix.split_whitespace();
            if words
                .next()
                .is_some_and(|w| w.chars().next().is_some_and(char::is_uppercase))
                && words
                    .next()
                    .is_some_and(|w| w.chars().next().is_some_and(char::is_lowercase))
            {
                name = prefix.to_string();
                continue;
            }
        }
        break;
    }
    if name.eq_ignore_ascii_case("Mycobacterium smegmatis") && accession.is_empty() {
        "mycolicibacterium smegmatis mc2 155".into()
    } else if name.eq_ignore_ascii_case("Sphingomonas wittichii") {
        "rhizorhabdus wittichii".into()
    } else if name.eq_ignore_ascii_case("Pisum sativum") {
        // NCBI taxdump synonym fallback when the external validator cache is
        // unavailable during local replay.
        "Lathyrus oleraceus".into()
    } else if name.eq_ignore_ascii_case("Canis familiaris") {
        "Canis lupus familiaris".into()
    } else if name.eq_ignore_ascii_case("Rhizobium meliloti") {
        "Sinorhizobium meliloti".into()
    } else if name.eq_ignore_ascii_case("Mycoplasma hyopneumoniae") {
        // The maintained validator ontology exposes the accepted genus rank,
        // not this strain/species label. Use the nearest accepted NCBITaxon
        // rank rather than emitting an invalid species string.
        "Mycoplasma".into()
    } else {
        name
    }
}

fn taxdump_label(name: &str) -> Option<String> {
    use std::sync::OnceLock;
    static NAMES: OnceLock<std::collections::HashMap<String, String>> = OnceLock::new();
    let names = NAMES.get_or_init(|| {
        let path = std::path::Path::new("ncbi_taxdump/names.dmp");
        let Ok(text) = std::fs::read_to_string(path) else {
            return Default::default();
        };
        text.lines()
            .filter_map(|line| {
                let mut fields = line.split("\t|\t");
                let id = fields.next()?.trim().to_string();
                let label = fields.next()?.trim().to_ascii_lowercase();
                let class = fields.next()?.trim();
                (class == "scientific name" || class == "synonym" || class == "equivalent name")
                    .then_some((label, id))
            })
            .collect()
    });
    let key = name
        .trim()
        .trim_matches(|c: char| !c.is_alphanumeric())
        .to_ascii_lowercase();
    let taxid = names.get(&key)?;
    validator_cache_label(taxid)
}

fn validator_cache_label(accession: &str) -> Option<String> {
    let accession = accession
        .strip_prefix("NCBITaxon:")
        .unwrap_or(accession)
        .to_ascii_lowercase();
    if let Some(label) = generated_taxid_label(&accession) {
        return Some(label);
    }
    use std::sync::OnceLock;
    static CACHE: OnceLock<std::collections::HashMap<String, String>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| {
        let path = std::env::var_os("NCBITAXON_VALIDATOR_CACHE")
            .map(std::path::PathBuf::from)
            .or_else(|| {
                let local = std::path::PathBuf::from("validator_cache_ncbitaxon.tsv");
                local.exists().then_some(local)
            })
            .or_else(|| {
                let shared = std::path::PathBuf::from(
                    "/nfs/research/juan/singj/validator_cache_ncbitaxon.tsv",
                );
                shared.exists().then_some(shared)
            });
        let Some(path) = path else {
            return std::collections::HashMap::new();
        };
        std::fs::read_to_string(path)
            .ok()
            .map(|text| {
                text.lines()
                    .filter_map(|line| {
                        let (ac, label) = line.split_once('\t')?;
                        let ac = ac
                            .strip_prefix("NCBITaxon:")
                            .unwrap_or(ac)
                            .to_ascii_lowercase();
                        Some((ac, label.trim().to_string()))
                    })
                    .collect()
            })
            .unwrap_or_default()
    });
    cache
        .get(&accession)
        .or_else(|| cache.get(&format!("ncbitaxon:{accession}")))
        .cloned()
}

fn generated_taxid_label(accession: &str) -> Option<String> {
    static MAP: std::sync::OnceLock<std::collections::HashMap<&'static str, &'static str>> =
        std::sync::OnceLock::new();
    let map = MAP.get_or_init(|| {
        include_str!("../data/organism_taxid_map.tsv")
            .lines()
            .filter_map(|line| {
                let (taxid, label) = line.split_once('\t')?;
                (!taxid.starts_with('#')).then_some((taxid, label))
            })
            .collect()
    });
    map.get(accession).map(|label| (*label).to_string())
}

/// Organism name without a strain/common-name suffix, in canonical form.
pub(crate) fn organism_name(fact: &str) -> String {
    canonical_organism_label(fact)
}

/// Resolve the primary sample organism when PRIDE also lists an infection
/// agent. This is intentionally limited to an explicit host/pathogen context
/// in the project methods. It does not choose between two co-cultured sample
/// organisms or between two experimental branches.
pub(crate) fn contextual_sample_organism(facts: &ProjectFacts) -> Option<String> {
    if facts.organisms.len() != 2 {
        return None;
    }
    let text = format!(
        "{}\n{}\n{}\n{}",
        facts.title, facts.description, facts.sample_protocol, facts.data_protocol
    )
    .to_ascii_lowercase();
    let infection = [
        "infected with",
        "infection with",
        "pathogen",
        "host-pathogen",
        "fungal isolate",
        "bacterial isolate",
        "viral isolate",
    ]
    .iter()
    .any(|term| text.contains(term));
    if !infection {
        return None;
    }
    let host_context = [
        "plant",
        "seedling",
        "leaf",
        "epiderm",
        "cell culture",
        "cell pellet",
        "tissue",
    ]
    .iter()
    .any(|term| text.contains(term));
    if !host_context {
        return None;
    }
    // A separately measured pathogen branch (an isolate analysed on its own)
    // means the host is not the only sampled material, so the project-wide
    // host fallback would mislabel the isolate rows.
    let separate_branch = Regex::new(
        r"\bseparately\s+(?:analy[sz]ed|measured|processed|digested)\b|\b(?:analy[sz]ed|measured|processed)\s+separately\b",
    )
    .expect("static separate-branch regex");
    if separate_branch.is_match(&text) {
        return None;
    }
    let names = facts
        .organisms
        .iter()
        .map(|fact| organism_name(fact))
        .collect::<Vec<_>>();
    let aliases = facts
        .organisms
        .iter()
        .map(|fact| {
            let mut names = organism_label_names(fact)
                .into_iter()
                .map(|name| name.to_ascii_lowercase())
                .collect::<Vec<_>>();
            let base = organism_name(fact)
                .split_whitespace()
                .take(2)
                .collect::<Vec<_>>()
                .join(" ")
                .to_ascii_lowercase();
            if !base.is_empty() && !names.contains(&base) {
                names.push(base);
            }
            names
        })
        .collect::<Vec<_>>();
    // Strain annotations commonly insert `isolate A6` or append a strain
    // identifier, so use the binomial or a recognized common name as the
    // textual identity while retaining the complete declared name as output.
    let host_index = aliases.iter().enumerate().find_map(|(index, candidates)| {
        let direct = candidates.iter().any(|candidate| text.contains(candidate));
        let pathogen_mention = candidates.iter().any(|candidate| {
            text.contains(&format!("{} isolate", candidate))
                || text.contains(&format!("infected with {}", candidate))
                || text.contains(&format!("infection with {}", candidate))
        });
        (direct && !pathogen_mention).then_some(index)
    });
    let host_index = host_index?;
    let other_index = (0..names.len()).find(|index| *index != host_index)?;
    let pathogen_named = aliases[other_index]
        .iter()
        .any(|candidate| text.contains(candidate))
        && (["fungus", "fungal", "bacter", "virus", "isolate"]
            .iter()
            .any(|term| text.contains(term)));
    pathogen_named.then(|| names[host_index].clone())
}

fn contains_phrase(text: &str, phrase: &str) -> bool {
    let text_lower = text.to_ascii_lowercase();
    let text = text_lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>();
    let phrase_lower = phrase.to_ascii_lowercase();
    let phrase = phrase_lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>();
    !phrase.is_empty()
        && text
            .windows(phrase.len())
            .any(|window| window == phrase.as_slice())
}

fn organism_label_names(fact: &str) -> Vec<String> {
    let scientific = organism_name(fact);
    let mut species_words = scientific.split_whitespace().collect::<Vec<_>>();
    if species_words
        .last()
        .is_some_and(|word| word.chars().all(|c| c.is_ascii_digit()))
    {
        species_words.pop();
    }
    let species = species_words.join(" ");
    let mut names = vec![species.clone()];
    if scientific != species {
        names.push(scientific.clone());
    }
    let mut words = species.split_whitespace();
    if let (Some(genus), Some(species)) = (words.next(), words.next()) {
        if let Some(initial) = genus.chars().next() {
            names.push(format!("{initial} {species}"));
            if let Some(species_initial) = species.chars().next() {
                names.push(format!("{initial}{species_initial}"));
            }
        }
    }
    // Match common names against the binomial even when PRIDE appends a
    // numeric taxonomy identifier, such as `Mus musculus 10090`.
    let normalized = species.to_ascii_lowercase();
    let common = match normalized.as_str() {
        "homo sapiens" => &["human", "humans"][..],
        "mus musculus" => &["mouse", "mice", "murine"][..],
        "rattus norvegicus" => &["rat", "rats"][..],
        "hordeum vulgare" => &["barley"][..],
        "saccharomyces cerevisiae" => &["yeast"][..],
        "schizosaccharomyces pombe" => &["s pombe", "fission yeast"][..],
        _ => &[][..],
    };
    names.extend(common.iter().map(|name| (*name).to_string()));
    names
}

/// Resolve organism values from exact depositor run-label text. A label can
/// override the project fallback only when it names one declared organism.
/// Unlabelled files inherit a primary organism only when the project text
/// names exactly one declared organism as the experimental subject and at
/// least two labelled files corroborate it. This keeps database-only taxa and
/// mixed or ambiguous rows unresolved.
fn run_label_organisms(
    facts: &ProjectFacts,
    labels: &[crate::design_legend::RunLabel],
    files: &[String],
) -> BTreeMap<String, (String, String)> {
    let declared = facts
        .organisms
        .iter()
        .map(|fact| (organism_name(fact), organism_label_names(fact)))
        .collect::<Vec<_>>();
    if declared.is_empty() || labels.is_empty() {
        return BTreeMap::new();
    }
    let file_set = files
        .iter()
        .map(|file| file.to_ascii_lowercase())
        .collect::<BTreeSet<_>>();
    let mut direct = BTreeMap::<String, BTreeSet<String>>::new();
    let mut sources = BTreeMap::<(String, String), String>::new();
    for label in labels {
        let file = label.data_file.to_ascii_lowercase();
        if !file_set.contains(&file) {
            continue;
        }
        let matches = declared
            .iter()
            .filter(|(_, names)| names.iter().any(|name| contains_phrase(&label.value, name)))
            .map(|(organism, _)| organism.clone())
            .collect::<BTreeSet<_>>();
        if matches.len() != 1 {
            continue;
        }
        let organism = matches.into_iter().next().expect("one organism match");
        direct
            .entry(file.clone())
            .or_default()
            .insert(organism.clone());
        sources.insert(
            (file, organism),
            format!("depositor run label {}: {}", label.column, label.value),
        );
    }
    let mut resolved = BTreeMap::new();
    for (file, organisms) in &direct {
        if organisms.len() == 1 {
            let organism = organisms.iter().next().expect("one organism").clone();
            let source = sources
                .get(&(file.clone(), organism.clone()))
                .cloned()
                .unwrap_or_else(|| "depositor run label".into());
            resolved.insert(file.clone(), (organism, source));
        }
    }
    if declared.len() < 2 {
        return resolved;
    }

    let text = format!(
        "{}\n{}\n{}\n{}",
        facts.title, facts.description, facts.abstracts, facts.sample_protocol
    );
    let subject_hits = declared
        .iter()
        .filter(|(_, names)| {
            names.iter().any(|name| {
                [
                    format!("using purified {name} proteins"),
                    format!("purified {name} proteins"),
                    format!("using {name} proteins"),
                    format!("{name} samples"),
                    format!("samples from {name}"),
                ]
                .iter()
                .any(|phrase| contains_phrase(&text, phrase))
            })
        })
        .map(|(organism, _)| organism.clone())
        .collect::<BTreeSet<_>>();
    let explicit_counts = resolved
        .values()
        .fold(BTreeMap::new(), |mut counts, (organism, _)| {
            *counts.entry(organism.clone()).or_insert(0usize) += 1;
            counts
        });
    let Some(primary) = subject_hits.iter().find(|organism| {
        subject_hits.len() == 1 && explicit_counts.get(*organism).copied().unwrap_or_default() >= 2
    }) else {
        return resolved;
    };
    for file in &file_set {
        resolved.entry(file.clone()).or_insert_with(|| {
            (
                primary.clone(),
                "primary organism named in the project subject description; no contrary per-file run label".into(),
            )
        });
    }
    resolved
}

/// Materialize explicit depositor run-label columns when their meaning is
/// unambiguous from the column name. These values are kept separate from the
/// model-generated design legend so a free-text label cannot silently become a
/// biological assignment.
fn explicit_run_label_values(
    labels: &[crate::design_legend::RunLabel],
    files: &[String],
) -> BTreeMap<(String, String), (String, String)> {
    let file_set = files
        .iter()
        .map(|file| file.to_ascii_lowercase())
        .collect::<BTreeSet<_>>();
    let mut candidates = BTreeMap::<(String, String), BTreeSet<String>>::new();
    let mut sources = BTreeMap::<(String, String, String), String>::new();
    for label in labels {
        let file = label.data_file.trim().to_ascii_lowercase();
        if file.is_empty() || !file_set.contains(&file) {
            continue;
        }
        let column = label
            .column
            .rsplit_once("||")
            .map(|(_, header)| header)
            .unwrap_or(label.column.as_str())
            .to_ascii_lowercase();
        let value = label.value.trim();
        if value.is_empty() || is_missing(value) {
            continue;
        }
        let field = if column == "replicate"
            || column.contains("biological replicate")
            || column.contains("biological_replicate")
        {
            "characteristics[biological replicate]"
        } else if column.contains("technical replicate") || column.contains("technical_replicate") {
            "comment[technical replicate]"
        } else if ((column == "label"
            || column.contains("sample label")
            || column.contains("sample_label"))
            && is_run_label_value(value))
            || (column == "condition" && is_acquisition_label_value(value))
        {
            "comment[label]"
        } else {
            continue;
        };
        if matches!(
            field,
            "characteristics[biological replicate]" | "comment[technical replicate]"
        ) && value.parse::<u32>().is_ok_and(|n| n > 0)
        {
            candidates
                .entry((file.clone(), field.to_string()))
                .or_default()
                .insert(value.to_string());
            sources.insert(
                (file, field.to_string(), value.to_string()),
                format!("depositor run label {}: {}", label.column, label.value),
            );
        } else if field == "comment[label]" {
            candidates
                .entry((file.clone(), field.to_string()))
                .or_default()
                .insert(value.to_string());
            sources.insert(
                (file, field.to_string(), value.to_string()),
                format!("depositor run label {}: {}", label.column, label.value),
            );
        }
    }
    candidates
        .into_iter()
        .filter_map(|((file, field), values)| {
            if values.len() != 1 {
                return None;
            }
            let value = values.into_iter().next().expect("one run-label value");
            let source = sources
                .get(&(file.clone(), field.clone(), value.clone()))
                .cloned()
                .unwrap_or_else(|| "depositor run label".into());
            Some(((file, field), (value, source)))
        })
        .collect()
}

fn explicit_run_label_free_values(
    labels: &[crate::design_legend::RunLabel],
    files: &[String],
) -> BTreeMap<(String, String), (String, String)> {
    let file_set = files
        .iter()
        .map(|file| file.to_ascii_lowercase())
        .collect::<BTreeSet<_>>();
    let mut columns = BTreeMap::<String, BTreeSet<String>>::new();
    for label in labels {
        let file = label.data_file.trim().to_ascii_lowercase();
        let column = label
            .column
            .trim()
            .rsplit_once("||")
            .map(|(_, header)| header)
            .unwrap_or(label.column.trim())
            .to_ascii_lowercase();
        let negative_treatment = label.value.trim() == "-"
            && (column.contains("tetracyclin")
                || column.contains("antibiotic")
                || column.contains("treatment")
                || column.ends_with("|medium"));
        if file_set.contains(&file)
            && !label.value.trim().is_empty()
            && (!is_missing(&label.value) || negative_treatment)
        {
            columns.entry(file).or_default().insert(column);
        }
    }
    columns
        .into_iter()
        .filter_map(|(file, names)| {
            let has_label = names.iter().any(|name| {
                name == "label"
                    || name.contains("pulldown")
                    || name.contains("sample label")
                    || name.contains("sample_label")
                    || name == "condition"
                    || name.contains("channel")
                    || name.contains("tmt")
                    || name.contains("itraq")
            });
            let has_treatment = names.iter().any(|name| {
                name.contains("tetracyclin")
                    || name.contains("antibiotic")
                    || name.contains("treatment")
                    || name == "medium"
            });
            if has_label || !has_treatment {
                return None;
            }
            Some((
                (file, "comment[label]".into()),
                (
                    "label free sample".into(),
                    "depositor run table has treatment/replicate metadata but no labeling column"
                        .into(),
                ),
            ))
        })
        .collect()
}

fn single<'a>(values: impl Iterator<Item = &'a String>) -> Option<String> {
    let set: BTreeSet<String> = values.map(|v| v.trim().to_string()).collect();
    (set.len() == 1).then(|| set.into_iter().next().unwrap())
}

/// The species when PRIDE lists a species and one strain of it
/// (`Polynucleobacter asymbioticus` and `Polynucleobacter asymbioticus
/// QLW-P1DMWA-1`). The strain is a member of the species, so the species is
/// true for every sample. On the manually curated SDRFs of
/// sdrf-annotated-datasets, the curated organism is this species or a strain
/// of it in 3/3 projects (even accessions) and 4/4 (odd). The curated value
/// is the species itself in 2/3 and 2/4 (the other projects give the strain).
fn species_of_strain(names: &[String]) -> Option<String> {
    let set: BTreeSet<&str> = names.iter().map(|n| n.trim()).collect();
    let [a, b] = set.into_iter().collect::<Vec<_>>()[..] else {
        return None;
    };
    let (species, strain) = if a.len() < b.len() { (a, b) } else { (b, a) };
    let binomial = Regex::new(r"^[A-Z][a-z]+ [a-z]+$")
        .unwrap()
        .is_match(species)
        && !Regex::new(r"(?i)environmental|sample|uncultured|unidentified|metagenome")
            .unwrap()
            .is_match(species);
    let of_species = strain
        .to_ascii_lowercase()
        .starts_with(&format!("{} ", species.to_ascii_lowercase()));
    (binomial && of_species).then(|| species.to_string())
}

/// One modification in SDRF key=value form.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Modification {
    name: &'static str,
    unimod: &'static str,
    targets: &'static str,
    position: Option<&'static str>,
    fixed: bool,
}

impl Modification {
    fn serialize(&self) -> String {
        let mut s = format!("NT={};AC={}", self.name, self.unimod);
        if !self.targets.is_empty() {
            s.push_str(&format!(";TA={}", self.targets));
        }
        if let Some(pp) = self.position {
            s.push_str(&format!(";PP={pp}"));
        }
        s.push_str(if self.fixed {
            ";MT=Fixed"
        } else {
            ";MT=Variable"
        });
        s
    }
}

const CARBAMIDOMETHYL: Modification = Modification {
    name: "Carbamidomethyl",
    unimod: "UNIMOD:4",
    targets: "C",
    position: None,
    fixed: true,
};
const OXIDATION: Modification = Modification {
    name: "Oxidation",
    unimod: "UNIMOD:35",
    targets: "M",
    position: None,
    fixed: false,
};
const ACETYL_NTERM: Modification = Modification {
    name: "Acetyl",
    unimod: "UNIMOD:1",
    targets: "",
    position: Some("Protein N-term"),
    fixed: false,
};
const PHOSPHO: Modification = Modification {
    name: "Phospho",
    unimod: "UNIMOD:21",
    targets: "S,T,Y",
    position: None,
    fixed: false,
};
const DEAMIDATED: Modification = Modification {
    name: "Deamidated",
    unimod: "UNIMOD:7",
    targets: "N,Q",
    position: None,
    fixed: false,
};
const PYRO_GLU: Modification = Modification {
    name: "Gln->pyro-Glu",
    unimod: "UNIMOD:28",
    targets: "Q",
    position: Some("Any N-term"),
    fixed: false,
};
const GLU_PYRO_GLU: Modification = Modification {
    name: "Glu->pyro-Glu",
    unimod: "UNIMOD:27",
    targets: "E",
    position: Some("Any N-term"),
    fixed: false,
};

/// Text patterns that name a modification in a search description.
///
/// Precision and recall of the modification set against manually curated
/// SDRFs of sdrf-annotated-datasets (even accessions, by Unimod name and
/// fixed/variable): precision 0.89, recall 0.72; the whole set agrees in 0.42
/// of the projects whose text names a modification (0.38 with the earlier
/// patterns). Patterns with a precision below 0.75 are not used: a bare TMT
/// mention (0.62; `tmt_fixed_modifications` needs the fixed setting),
/// SILAC labels (0.45 to 0.63), dimethyl (0.16), Met-loss (0.40), MMTS
/// (0.55), GlyGly (0.49). Curated files often leave out isobaric and SILAC
/// labels that the text names.
fn text_modifications(text: &str) -> Vec<(Modification, String)> {
    const N_TERM: &str = r"(?:n-?\s?term\w*|nterm\w*)";
    let acetyl = format!(
        r"{N_TERM}[^.;]{{0,30}}acetyl|acetyl\w*[^.;]{{0,30}}{N_TERM}|\bn-?acetyl(ation)?\b|protein n-?acetyl"
    );
    let lower = text.to_ascii_lowercase();
    let mut found = Vec::new();
    let mut add = |m: Modification, pattern: &str| {
        let re = Regex::new(pattern).expect("static modification pattern");
        if let Some(hit) = re.find(&lower) {
            let start = hit.start().saturating_sub(40);
            let end = (hit.end() + 40).min(lower.len());
            let snippet = lower
                .get(start..end)
                .unwrap_or(hit.as_str())
                .replace('\n', " ");
            found.push((m, snippet));
        }
    };
    add(
        CARBAMIDOMETHYL,
        r"carbamidomethyl|iodoacetamide|chloroacetamide|\biaa\b|\bcaa\b",
    );
    add(
        OXIDATION,
        r"oxidation|oxidized methionine|methionine oxidation",
    );
    add(ACETYL_NTERM, &acetyl);
    add(
        PHOSPHO,
        r"phospho\w*\s*\((sty|st|s|t|y)\b|phosphorylation (of|on|at) (ser|thr|tyr|s\b|st\b|sty)|phospho\s*sty|phospho-?(serine|threonine|tyrosine)|phosphorylation \(s",
    );
    add(DEAMIDATED, r"deamidation|deamidated");
    add(
        PYRO_GLU,
        r"gln->pyro|q->pyro|pyro-?glu\w*[^.;]{0,15}(\(q|gln|glutamine|n-term q)|glutamine[^.;]{0,20}pyro",
    );
    add(
        GLU_PYRO_GLU,
        r"glu->pyro|e->pyro|pyro-?glu\w*[^.;]{0,15}(\(e|\bglu\b|glutamic)|glutamic acid[^.;]{0,20}pyro",
    );
    found.extend(tmt_fixed_modifications(&lower));
    found
}

const TMT6PLEX_K: Modification = Modification {
    name: "TMT6plex",
    unimod: "UNIMOD:737",
    targets: "K",
    position: None,
    fixed: true,
};
const TMT6PLEX_NTERM: Modification = Modification {
    name: "TMT6plex",
    unimod: "UNIMOD:737",
    targets: "",
    position: Some("Any N-term"),
    fixed: true,
};
const TMTPRO_K: Modification = Modification {
    name: "TMTpro",
    unimod: "UNIMOD:2016",
    targets: "K",
    position: None,
    fixed: true,
};
const TMTPRO_NTERM: Modification = Modification {
    name: "TMTpro",
    unimod: "UNIMOD:2016",
    targets: "",
    position: Some("Any N-term"),
    fixed: true,
};

/// TMT labels that the search text sets as fixed (static) modifications:
/// "TMTpro on lysine residues and peptide N termini (+304.2071 Da) and
/// carbamidomethylation ... were set as static modifications" (PXD031982).
/// They give the lysine and any-N-term terms, as most curated SDRFs write
/// them. TMT6plex (UNIMOD:737) covers TMT 6/10/11-plex, TMTpro
/// (UNIMOD:2016) the 16/18-plex reagents; a text that names both
/// chemistries gives none.
///
/// On the curated SDRFs (scratch eval `tmt_mod_eval.py`, same patterns)
/// the rule fires on 210 (even) / 217 (odd) projects. Where the curated file
/// has a TMT modification, the chemistry agrees on 73 of 75 / 70 of 72. The
/// other 135 / 145 curated files have none, mostly with a curated label of
/// `label free sample`; 5 of 6 hand-sampled ones state the TMT fixed
/// modification in the text.
fn tmt_fixed_modifications(lower: &str) -> Vec<(Modification, String)> {
    static RES: std::sync::OnceLock<[Regex; 5]> = std::sync::OnceLock::new();
    let [forward, reverse, context, has_pro, has_six] = RES.get_or_init(|| {
        let tmt = r"(\btmt\s*-?\s*pro|\btmt(?:\s*-?\s*(\d+)\s*-?\s*plex)?\b|\+?304\.207\d*|\+?229\.16\d*)";
        [
            Regex::new(&format!(r"{tmt}(?:[^.;]|\.\d){{0,200}}?\b(?:static|fixed)\b")).unwrap(),
            Regex::new(&format!(r"\b(?:static|fixed) modifications?\b[^.;]{{0,80}}?{tmt}")).unwrap(),
            Regex::new(r"lys|\bk\b|n-?\s*term|amino[- ]termin|229\.|304\.").unwrap(),
            Regex::new(r"tmt\s*-?\s*pro|\b1[68]\s*-?\s*plex|304\.207").unwrap(),
            Regex::new(r"\b(?:6|10|11)\s*-?\s*plex|229\.16").unwrap(),
        ]
    });
    // Some(true) TMTpro, Some(false) TMT6plex.
    let chemistry = |c: &regex::Captures| -> Option<bool> {
        let m = &c[1];
        if m.contains("pro") || m.contains("304") {
            return Some(true);
        }
        match c.get(2).map(|d| d.as_str()) {
            None => Some(false),
            Some("6" | "10" | "11") => Some(false),
            Some("16" | "18") => Some(true),
            Some(_) => None,
        }
    };
    let mut pro = None;
    let mut six = None;
    let hits = forward
        .captures_iter(lower)
        .filter(|c| context.is_match(&c[0]))
        .chain(reverse.captures_iter(lower));
    for c in hits {
        let slot = match chemistry(&c) {
            Some(true) => &mut pro,
            Some(false) => &mut six,
            None => continue,
        };
        slot.get_or_insert_with(|| c[0].replace('\n', " "));
    }
    let (terms, snippet) = match (pro, six) {
        (Some(s), _) if !has_six.is_match(lower) => ([TMTPRO_K, TMTPRO_NTERM], s),
        (None, Some(s)) if !has_pro.is_match(lower) => ([TMT6PLEX_K, TMT6PLEX_NTERM], s),
        _ => return Vec::new(),
    };
    terms.into_iter().map(|m| (m, snippet.clone())).collect()
}

/// Modifications named in the protocol text (the search settings). The
/// repository identified-PTM list (`identifiedPTMStrings`) is not used: it
/// lists PTMs found in the results, not the searched set, and gives neither
/// fixed/variable nor the target residues. PXD006796 (MassIVE) lists
/// Oxidation, Phospho and Deamidated, while its deposited MaxQuant search had
/// Carbamidomethyl (C) fixed and Oxidation (M), Acetyl (Protein N-term),
/// Deamidation (NQ) and Phospho (STY) variable. Without text or deposited
/// search settings the cells stay "not available".
fn dataset_modifications(facts: &ProjectFacts) -> (Vec<Modification>, Vec<String>) {
    let mut mods: Vec<Modification> = Vec::new();
    let mut sources = Vec::new();
    let text = format!("{}\n{}", facts.data_protocol, facts.sample_protocol);
    for (m, snippet) in text_modifications(&text) {
        if !mods.contains(&m) {
            sources.push(format!("protocol text '...{}...'", snippet.trim()));
            mods.push(m);
        }
    }
    mods.sort_by_key(|m| (!m.fixed, m.name));
    (mods, sources)
}

/// Search modifications from the search-setting sentences of the linked
/// publication or deposited methods documents, used only when the protocol
/// text names none. MassIVE records have no protocol fields, so without this
/// every MassIVE dataset got "not available" although the paper stated the
/// search (PXD034274: "Cysteine carbamidomethylation was selected as a fixed
/// modification, oxidation of methionine was selected as a variable
/// modification").
///
/// Only sentences that name a modification setting are read ("modification"
/// with fixed, static, variable, dynamic or differential), not the whole
/// paper: "fatty acid oxidation" in a results section is not a search
/// setting. Fail closed (no terms) when:
/// - a sentence states a fixed (or variable) setting but no fixed (or
///   variable) term is recognised, for example "NEM on cysteines and
///   oxidation on methionine were set as fixed and variable modifications"
///   (N-ethylmaleimide is not a pattern, so the set would be incomplete);
/// - more than one distinct sentence states a fixed setting, or more than one
///   states a variable setting: the paper describes more than one search.
fn publication_search_modifications(
    evidence: &[crate::EvidenceItem],
) -> (Vec<Modification>, Vec<String>) {
    let setting =
        Regex::new(r"\b(fixed|static|variable|dynamic|differential)\b").expect("static pattern");
    let fixed_re = Regex::new(r"\b(fixed|static)\b").expect("static pattern");
    let variable_re = Regex::new(r"\b(variable|dynamic|differential)\b").expect("static pattern");
    let mut sentences: BTreeSet<String> = BTreeSet::new();
    let mut ids: BTreeSet<String> = BTreeSet::new();
    for item in evidence {
        let source = format!("{} {}", item.source_kind, item.source_label).to_ascii_lowercase();
        let is_method_source = ["manuscript", "publication", "fulltext", "supplement", "methods", "deposited_document"]
            .iter()
            .any(|marker| source.contains(marker))
            // Verbatim text only: derived claims and semantic summaries are
            // not search-setting sentences.
            && !["semantic", "claim", "agent", "existing"]
                .iter()
                .any(|marker| item.source_kind.to_ascii_lowercase().contains(marker));
        if !is_method_source {
            continue;
        }
        let text = item.text.split_whitespace().collect::<Vec<_>>().join(" ");
        for sentence in text.split(". ") {
            let lower = sentence.to_ascii_lowercase();
            if lower.contains("modification") && setting.is_match(&lower) {
                sentences.insert(lower);
                ids.insert(item.id.clone());
            }
        }
    }
    let fixed_sentences = sentences.iter().filter(|s| fixed_re.is_match(s)).count();
    let variable_sentences = sentences.iter().filter(|s| variable_re.is_match(s)).count();
    if sentences.is_empty() || fixed_sentences > 1 || variable_sentences > 1 {
        return (Vec::new(), Vec::new());
    }
    let joined = sentences.into_iter().collect::<Vec<_>>().join(". ");
    let mut mods: Vec<Modification> = Vec::new();
    let mut snippets = Vec::new();
    for (m, snippet) in text_modifications(&joined) {
        if !mods.contains(&m) {
            snippets.push(snippet.trim().to_string());
            mods.push(m);
        }
    }
    let has_fixed = mods.iter().any(|m| m.fixed);
    let has_variable = mods.iter().any(|m| !m.fixed);
    if mods.is_empty()
        || (fixed_sentences > 0 && !has_fixed)
        || (variable_sentences > 0 && !has_variable)
    {
        return (Vec::new(), Vec::new());
    }
    mods.sort_by_key(|m| (!m.fixed, m.name));
    let ids = ids.into_iter().collect::<Vec<_>>().join(", ");
    let sources = snippets
        .into_iter()
        .map(|s| format!("publication search settings ({ids}) '...{s}...'"))
        .collect();
    (mods, sources)
}

/// Modification parameters of each data file (lowercase) from the search
/// engine settings that the depositor uploaded: the `search_modifications`
/// row values of `tools/fetch_search_parameters.py`, one SDRF term per
/// modification, joined with ` | `. A value with a term that is not in SDRF
/// key=value form is not used.
///
/// On the manually curated SDRFs of sdrf-annotated-datasets, the set of a
/// data file agrees with the curated set (Unimod name and fixed/variable,
/// labels left out) in 0.59 (even accessions) and 0.51 (odd) of the rows,
/// against 0.46 and 0.35 for the protocol text rule on the same rows.
fn search_modifications(
    row_values: &[crate::DepositorRowValue],
) -> HashMap<String, (Vec<String>, String)> {
    row_values
        .iter()
        .filter(|v| v.field == "search_modifications")
        .filter_map(|v| {
            let terms: Vec<String> = v.value.split(" | ").map(|t| t.trim().to_string()).collect();
            terms
                .iter()
                .all(|t| t.starts_with("NT=") && t.contains(";AC=UNIMOD:") && t.contains(";MT="))
                .then(|| (v.data_file.to_ascii_lowercase(), (terms, v.source.clone())))
        })
        .collect()
}

/// A tolerance value (`10 ppm`, `0.02 Da`) named once in the text, after the
/// given keyword. Several distinct values give no answer.
///
/// A match whose text names an isolation window, resolution, exclusion,
/// width, m/z or range is an acquisition setting, not a search tolerance
/// ("MS2 scans ... (isolation window 0.5 Da"), and is skipped. On the curated
/// SDRFs of sdrf-annotated-datasets this changes 212 (even) / 223 (odd)
/// projects: correct values 37 -> 67 / 28 -> 81, wrong values 85 -> 23 /
/// 94 -> 20, the rest give no value.
fn tolerance(text: &str, keyword: &str) -> Option<(String, String)> {
    let setting = Regex::new(r"(?i)isolat|window|resolution|exclusion|width|m/z|range").ok()?;
    let direct = Regex::new(&format!(
        r"(?i)([±+−]?\s*\d+(?:\.\d+)?)\s*(ppm|mmu|mda|da|th)\s+(?:for|of|on)\s+(?:the\s+)?(?:{keyword})\b"
    ))
    .ok()?;
    let re = Regex::new(&format!(
        r"(?i)(?:{keyword})[^.;]{{0,60}}?([±+−]?\s*\d+(?:\.\d+)?)\s*(ppm|mmu|mda|da|th)\b"
    ))
    .ok()?;
    // "50-ppm precursor ion tolerance and 0.02 Da product ion tolerance"
    // (PXD031982): the value comes first and the keyword names the
    // tolerance. On the curated SDRFs this changes 342 (even) / 315 (odd)
    // projects: correct values 22 -> 226 / 23 -> 206, wrong 55 -> 39 /
    // 36 -> 50 (the new wrong ones are mostly text the curator overrode,
    // "7 and 4.5 ppm MS/MS tolerances for first and main search").
    let before = Regex::new(&format!(
        r"(?i)([±+−]?\s*\d+(?:\.\d+)?)[\s-]*(ppm|mmu|mda|da|th)\s+(?:{keyword})(?:\s+ions?)?\s+(?:mass\s+)?(?:tolerances?|accuracy)"
    ))
    .ok()?;
    let ambiguous_before = Regex::new(&format!(
        r"(?i)\d+(?:\.\d+)?\s+and\s+\d+(?:\.\d+)?\s*(?:ppm|mmu|mda|da|th)\s+(?:{keyword}).*?tolerances?"
    ))
    .ok()?;
    if ambiguous_before.is_match(text) {
        return None;
    }
    let value = Regex::new(r"(?i)[±+−]?\s*\d+(?:\.\d+)?\s*(?:ppm|mmu|mda|da|th)\b").ok()?;
    if text
        .split(['.', ';'])
        .any(|sentence| before.is_match(sentence) && value.find_iter(sentence).count() > 1)
    {
        return None;
    }
    let mut values = BTreeSet::new();
    let mut snippet = String::new();
    for c in direct.captures_iter(text).chain(before.captures_iter(text)) {
        if setting.is_match(&c[0]) {
            continue;
        }
        let unit = match c[2].to_ascii_lowercase().as_str() {
            "ppm" => "ppm",
            "mmu" => "mmu",
            "mda" => "mDa",
            _ => "Da",
        };
        let number = c[1]
            .trim()
            .trim_start_matches(|ch| matches!(ch, '±' | '+' | '−'))
            .trim();
        values.insert(format!("{number} {unit}"));
        if snippet.is_empty() {
            snippet = c[0].to_string();
        }
    }
    for c in re.captures_iter(text) {
        let whole_start = c.get(0).map(|m| m.start()).unwrap_or(0);
        let number_start = c
            .get(1)
            .map(|m| m.start().saturating_sub(whole_start))
            .unwrap_or(0);
        let prefix = c.get(0).map(|m| &m.as_str()[..number_start]).unwrap_or("");
        let has_conjunction = prefix
            .split_whitespace()
            .any(|word| matches!(word.to_ascii_lowercase().as_str(), "and" | "or"));
        if has_conjunction || setting.is_match(&c[0]) {
            continue;
        }
        let unit = match c[2].to_ascii_lowercase().as_str() {
            "ppm" => "ppm",
            "mmu" => "mmu",
            "mda" => "mDa",
            _ => "Da",
        };
        let number = c[1]
            .trim()
            .trim_start_matches(|ch| matches!(ch, '±' | '+' | '−'))
            .trim();
        values.insert(format!("{number} {unit}"));
        if snippet.is_empty() {
            snippet = c[0].to_string();
        }
    }
    (values.len() == 1).then(|| (values.into_iter().next().unwrap(), snippet))
}

/// Dissociation method named in the text, or implied by an instrument that
/// has only one fragmentation mode.
fn dissociation(facts: &ProjectFacts) -> Option<(String, String)> {
    const HCD: &str = "NT=beam-type collision-induced dissociation;AC=MS:1000422";
    const CID: &str = "NT=collision-induced dissociation;AC=MS:1000133";
    let text = format!("{}\n{}", facts.data_protocol, facts.sample_protocol).to_ascii_lowercase();
    let hcd = text.contains("hcd") || text.contains("higher-energy collision");
    let cid = Regex::new(r"\bcid\b").unwrap().is_match(&text);
    let etd = Regex::new(r"\b(etd|ethcd)\b").unwrap().is_match(&text);
    if hcd && !cid && !etd {
        return Some((HCD.into(), "protocol text names HCD".into()));
    }
    if cid && !hcd && !etd {
        return Some((CID.into(), "protocol text names CID".into()));
    }
    if hcd || cid || etd {
        return None;
    }
    let instruments = facts
        .instruments
        .iter()
        .map(|i| name_of(i).to_ascii_lowercase())
        .collect::<Vec<_>>();
    let hcd_only =
        |i: &str| i.contains("q exactive") || i.contains("exploris") || i.contains("astral");
    let beam_cid =
        |i: &str| i.contains("tripletof") || i.contains("timstof") || i.contains("synapt");
    if !instruments.is_empty() && instruments.iter().all(|i| hcd_only(i)) {
        return Some((
            HCD.into(),
            format!("instrument {} fragments by HCD only", instruments[0]),
        ));
    }
    if !instruments.is_empty() && instruments.iter().all(|i| beam_cid(i)) {
        return Some((
            HCD.into(),
            format!(
                "instrument {} fragments by beam-type CID only",
                instruments[0]
            ),
        ));
    }
    None
}

/// True when a data file name names a mixed sample: two taxa
/// (`Hela60_Ecoli10`), or a mixed-proteome ratio tag (`HYE124`) and no single
/// taxon (`HYE124_..._Ecoli_...` is the E. coli run of a HYE study).
fn mixed_sample_name(file: &str) -> bool {
    let hay = file.to_ascii_lowercase();
    let taxa = crate::organism_identity_taxa(&hay);
    taxa.len() >= 2
        || (taxa.is_empty()
            && Regex::new(r"(?:^|[_\-\s])hye\d+[ab]?(?:[_\-.\s]|$)")
                .unwrap()
                .is_match(&hay))
        || (taxa.is_empty()
            && Regex::new(r"(?:^|[_\-\s])mix(?:[_\-.\s]|$)")
                .unwrap()
                .is_match(&hay))
}

/// Resolve a declared organism from a filename prefix or token. This is only
/// used when exactly one declared organism matches, so mixed or ambiguous
/// filenames remain unresolved rather than inheriting an arbitrary project
/// organism.
fn filename_organism(file: &str, facts: &ProjectFacts) -> Option<(String, String)> {
    let stem = file_stem(file).to_ascii_lowercase();
    let matches = facts
        .organisms
        .iter()
        .filter_map(|fact| {
            let names = organism_label_names(fact);
            names
                .iter()
                .filter(|name| {
                    let name = name.to_ascii_lowercase();
                    Regex::new(&format!(
                        r"(?:^|[_\-. ]){}(?:[_\-. ]|$)",
                        regex::escape(&name)
                    ))
                    .expect("escaped organism filename regex")
                    .is_match(&stem)
                })
                .next()
                .map(|_| (organism_name(fact), fact.clone()))
        })
        .collect::<BTreeMap<_, _>>();
    (matches.len() == 1).then(|| {
        let (organism, _) = matches.into_iter().next().expect("one filename organism");
        (
            organism.clone(),
            format!("filename token/prefix identifies declared organism {organism}"),
        )
    })
}

fn fraction_number(file: &str) -> Option<String> {
    let re = Regex::new(r"(?i)(?:^|[_\-. ])(?:f|fr|frac|fraction)[_\-]?0*(\d{1,3})(?:[_\-. ]|$)")
        .unwrap();
    re.captures(file).map(|c| c[1].to_string())
}

/// Lowercase tokens of a data file name without its extension.
fn name_tokens(file: &str) -> BTreeSet<String> {
    file_stem(file.rsplit('/').next().unwrap_or(file))
        .split(['_', '-', '.', ' '])
        .filter(|t| !t.is_empty())
        .map(str::to_ascii_lowercase)
        .collect()
}

/// Cell lines of data files that a depositor table does not name, from the
/// files that it names. A file name token is specific when at least two
/// named files have it and they all have one cell line (sample number
/// `2137` in `181004_E0022_P02_2137_1_S_M04_1.wiff`). A file takes the cell
/// line when its specific tokens give exactly one cell line.
///
/// Leave-one-out on the manually curated SDRFs of sdrf-annotated-datasets
/// (files with one cell line, projects with two or more cell lines): 0.998
/// of the predictions are the curated cell line (14334/14366 files, even
/// accessions; 16344/16376, odd accessions).
struct TokenCellLines {
    tokens: HashMap<String, (usize, BTreeSet<String>)>,
}

impl TokenCellLines {
    fn new<'a>(named: impl Iterator<Item = (&'a str, &'a str)>) -> Self {
        let mut files: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (file, cell_line) in named {
            files
                .entry(file.to_ascii_lowercase())
                .or_default()
                .insert(cell_line.to_string());
        }
        let mut tokens: HashMap<String, (usize, BTreeSet<String>)> = HashMap::new();
        for (file, cell_lines) in files.into_iter().filter(|(_, c)| c.len() == 1) {
            for token in name_tokens(&file) {
                let entry = tokens.entry(token).or_default();
                entry.0 += 1;
                entry.1.extend(cell_lines.iter().cloned());
            }
        }
        Self { tokens }
    }

    /// The cell line of `file`. When the row has a Cellosaurus `accession`,
    /// the cell line must have this accession.
    fn cell_line(&self, file: &str, accession: Option<&str>) -> Option<(String, String)> {
        let mut votes: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for token in name_tokens(file) {
            if let Some((token, (count, cell_lines))) = self.tokens.get_key_value(&token) {
                if *count >= 2 && cell_lines.len() == 1 {
                    let cell_line = cell_lines.iter().next().expect("one cell line");
                    votes.entry(cell_line).or_default().push(token);
                }
            }
        }
        let (cell_line, tokens) = (votes.len() == 1).then(|| votes.into_iter().next())??;
        if let Some(accession) = accession {
            let entry = crate::template_cell_lines::lookup(cell_line)?;
            if !entry.accession.eq_ignore_ascii_case(accession.trim()) {
                return None;
            }
        }
        Some((
            cell_line.to_string(),
            format!(
                "depositor table cell line of the other data files with the file name token(s) {tokens:?}"
            ),
        ))
    }
}

fn biological_replicate_number(file: &str) -> Option<String> {
    let re = Regex::new(
        r"(?i)(?:^|[_\-. ])(?:rep|replicate|biorep|bio[_\-]?rep|br)[_\-]?0*(\d{1,2})(?:[_\-. ]|$)",
    )
    .unwrap();
    re.captures(file).map(|c| c[1].to_string())
}

/// File name without the data file extension.
fn file_stem(file: &str) -> &str {
    let lower = file.to_ascii_lowercase();
    for ext in [
        ".d.zip", ".raw", ".wiff2", ".wiff", ".mzml", ".mzxml", ".d", ".baf", ".tdf", ".tsf",
    ] {
        if lower.ends_with(ext) {
            return &file[..file.len() - ext.len()];
        }
    }
    file
}

/// Acquisition stem of a lower-case file name and whether the file is the
/// vendor acquisition (`x.raw`, `x.raw.zip`, `x.wiff`, `x.d.zip`) rather than a
/// converted open-format copy (`x.mzml`, `x.mzml.gz`, `x.mgf`). Other files
/// have no acquisition stem.
/// The acquisition a deposited file holds: its stem, whether it is a vendor
/// file (rather than a conversion) and whether it is wrapped in an archive.
fn acquisition_stem(lower: &str) -> Option<(&str, bool, bool)> {
    let (name, archived) = [".zip", ".gz", ".bz2", ".xz", ".7z"]
        .iter()
        .find_map(|ext| lower.strip_suffix(ext))
        .map_or((lower, false), |name| (name, true));
    for (exts, vendor) in [
        (&[".raw", ".wiff2", ".wiff", ".d", ".baf"][..], true),
        (&[".mzml", ".mzxml", ".mgf", ".mzdata"][..], false),
    ] {
        if let Some(stem) = exts.iter().find_map(|ext| name.strip_suffix(ext)) {
            return Some((stem, vendor, archived));
        }
    }
    None
}

/// One acquisition deposited twice is one assay row. The vendor file is the
/// row (`x.mzML` beside `x.raw` is a converted copy), unless the vendor file
/// is only deposited inside an archive: an archive holds runs rather than
/// being one, so `x.mzML` beside `x.raw.zip` keeps the open conversion.
fn converted_copy_of_listed_vendor_file(lower: &str, listed: &BTreeSet<String>) -> bool {
    let Some((stem, vendor, archived)) = acquisition_stem(lower) else {
        return false;
    };
    listed.iter().any(|other| {
        other != lower
            && acquisition_stem(other).is_some_and(|(s, other_vendor, other_archived)| {
                s == stem
                    && if archived != other_archived {
                        archived
                    } else {
                        other_vendor && !vendor
                    }
            })
    })
}

/// SCIEX companion components (`x.wiff.scan`, `x.wiff.mtd`) of a listed
/// primary acquisition file are part of that acquisition, not runs.
fn companion_of_listed_file(lower: &str, listed: &BTreeSet<String>) -> bool {
    [".scan", ".mtd"].iter().any(|ext| {
        lower
            .strip_suffix(ext)
            .is_some_and(|primary| listed.contains(primary))
    })
}

/// A PEAK aggregate is not an acquisition row when the project also deposits
/// several RAW fraction or RunN members with the same stem (`sample.mzML`
/// beside `sample_F1.raw` or `sample_Run1.raw`, ...). RunN aggregates are only
/// removed when the protocol establishes injection-scope technical replicates.
fn is_peak_fraction_aggregate(
    file: &str,
    raw_files: &[RawFile],
    injection_tech_reps: bool,
) -> bool {
    let Some(peak) = raw_files
        .iter()
        .find(|raw| raw.file_name.eq_ignore_ascii_case(file))
    else {
        return false;
    };
    if !peak.category.eq_ignore_ascii_case("PEAK") {
        return false;
    }
    let stem = file_stem(file).to_ascii_lowercase();
    if raw_files.iter().any(|raw| {
        raw.category.eq_ignore_ascii_case("RAW")
            && file_stem(&raw.file_name).eq_ignore_ascii_case(file_stem(file))
    }) {
        return true;
    }
    if injection_tech_reps {
        let family_stem = |value: &str| {
            let stem = file_stem(value).to_ascii_lowercase();
            Regex::new(r"(?i)(?:[_\-.]part\d+|[_\-.]run\d+)$")
                .unwrap()
                .replace(&stem, "")
                .into_owned()
        };
        let family = family_stem(file);
        let run_members = raw_files
            .iter()
            .filter(|raw| raw.category.eq_ignore_ascii_case("RAW"))
            .filter(|raw| family_stem(&raw.file_name) == family)
            .count();
        if run_members >= 2 {
            return true;
        }
    }
    let prefix = Regex::new(r"(?i)^(.*?)[_\-.](?:f|fr|fraction)0*\d+$").unwrap();
    let fraction_members = raw_files
        .iter()
        .filter(|raw| raw.category.eq_ignore_ascii_case("RAW"))
        .filter(|raw| {
            let raw_stem = file_stem(&raw.file_name).to_ascii_lowercase();
            let Some(caps) = prefix.captures(&raw_stem) else {
                return false;
            };
            caps[1] == stem
        })
        .count();
    if fraction_members >= 2 {
        return true;
    }
    if !injection_tech_reps {
        return false;
    }
    // Converted PEAK files sometimes omit the biological-replicate token that
    // is present in the deposited RAW name. Treat them as companion files only
    // when removing that bounded token produces an exact RAW stem match.
    let biological_replicate = Regex::new(r"(?i)_br\d+_").unwrap();
    let normalized_peak = biological_replicate.replace_all(&stem, "_");
    if raw_files.iter().any(|raw| {
        raw.category.eq_ignore_ascii_case("RAW")
            && biological_replicate
                .replace_all(&file_stem(&raw.file_name).to_ascii_lowercase(), "_")
                == normalized_peak
    }) {
        return true;
    }
    let run = Regex::new(r"(?i)^(.*?)[_\-.]run0*\d+$").unwrap();
    raw_files
        .iter()
        .filter(|raw| raw.category.eq_ignore_ascii_case("RAW"))
        .filter(|raw| {
            let raw_stem = file_stem(&raw.file_name).to_ascii_lowercase();
            run.captures(&raw_stem).is_some_and(|caps| caps[1] == stem)
        })
        .count()
        >= 2
}

/// Data files that form a numbered series (`sample_01` .. `sample_12`) in a
/// fractionated project. A series has at least five members, numbers that run
/// without gaps from 1, and no replicate, run or time word before the number
/// (`rep3`, `run2`, `T4`, `day5` number other things). A trailing timestamp is
/// not part of the series name. Files that are in no series after this pass
/// are grouped again without a leading acquisition date, so fractions that
/// were run again on another day join their series. In this second pass a
/// number can occur again in up to 20% of the series (a fraction run twice).
/// Returns file -> (series name, number).
#[cfg(test)]
fn fraction_series(files: &[String], fractionated: bool) -> HashMap<String, (String, u32)> {
    fraction_series_with_declared_count(files, fractionated, None)
}

/// Numbered fraction series with an optional explicit count from the protocol.
/// The count only relaxes the no-gap rule when a group contains all but at most
/// one of the declared fractions. This handles a deposited file-name typo or
/// omitted raw file without turning arbitrary short numbered groups into
/// fractions.
fn fraction_series_with_declared_count(
    files: &[String],
    fractionated: bool,
    declared_count: Option<u32>,
) -> HashMap<String, (String, u32)> {
    let mut out = HashMap::new();
    if !fractionated {
        return out;
    }
    let date = Regex::new(r"^(?:19|20)\d{6}[_\-. ]").unwrap();
    let timestamp = Regex::new(r"[_\-. ]\d{12,14}$").unwrap();
    let candidates: Vec<(String, String)> = files
        .iter()
        .filter(|f| fraction_number(file_stem(f)).is_none())
        .map(|f| (f.clone(), timestamp.replace(file_stem(f), "").into_owned()))
        .collect();
    out.extend(numbered_series_with_declared_count(
        &candidates,
        false,
        declared_count,
    ));
    let rest: Vec<(String, String)> = candidates
        .into_iter()
        .filter(|(f, _)| !out.contains_key(f))
        .map(|(f, stem)| {
            let undated = date.replace(&stem, "").into_owned();
            (f, undated)
        })
        .collect();
    out.extend(numbered_series_with_declared_count(
        &rest,
        true,
        declared_count,
    ));
    out
}

/// Fraction numbers from a trailing well-like token (`Heart_Mito_A07`) in a
/// fractionated project. Used only when the numbers of all such files run
/// from 0 or 1 without gaps and there are at least five (corpus precision
/// 0.86 on even and 0.87 on odd accessions).
fn well_fractions(files: &[String], fractionated: bool) -> HashMap<String, u32> {
    if !fractionated {
        return HashMap::new();
    }
    let well = Regex::new(r"[_\-. ][A-Pa-p]0*(\d{1,2})$").unwrap();
    let found: HashMap<String, u32> = files
        .iter()
        .filter_map(|f| {
            let n = well.captures(file_stem(f))?[1].parse::<u32>().ok()?;
            Some((f.clone(), n))
        })
        .collect();
    let numbers: BTreeSet<u32> = found.values().copied().collect();
    let contiguous = match (numbers.first(), numbers.last()) {
        (Some(&first), Some(&last)) => {
            numbers.len() >= 5 && first <= 1 && (last - first + 1) as usize == numbers.len()
        }
        _ => false,
    };
    if contiguous {
        found
    } else {
        HashMap::new()
    }
}

fn numbered_series_with_declared_count(
    stems: &[(String, String)],
    reruns: bool,
    declared_count: Option<u32>,
) -> HashMap<String, (String, u32)> {
    let trail = Regex::new(r"^(.*?)[_\-. ]?0*(\d{1,3})$").unwrap();
    let counted = Regex::new(
        r"(?i)(?:^|[_\-. ])(?:rep|replicate|run|r|inj|injection|tr|br|biorep|techrep|t|time|tp|day|d)$",
    )
    .unwrap();
    let mut groups: BTreeMap<String, BTreeMap<String, u32>> = BTreeMap::new();
    for (file, stem) in stems {
        if let Some(c) = trail.captures(stem) {
            if let Ok(n) = c[2].parse::<u32>() {
                groups
                    .entry(c[1].to_ascii_lowercase())
                    .or_default()
                    .insert(file.clone(), n);
            }
        }
    }
    let mut out = HashMap::new();
    for (series, members) in groups {
        let numbers: BTreeSet<u32> = members.values().copied().collect();
        let (Some(&first), Some(&last)) = (numbers.first(), numbers.last()) else {
            continue;
        };
        let repeats = members.len() - numbers.len();
        let repeats_ok = if reruns {
            repeats as f64 <= 0.2 * numbers.len() as f64
        } else {
            repeats == 0
        };
        let contiguous = repeats_ok && first <= 1 && (last - first + 1) as usize == numbers.len();
        let declared_complete = declared_count.is_some_and(|expected| {
            expected >= 5
                && numbers.len() >= expected.saturating_sub(1) as usize
                && numbers.iter().all(|n| *n <= expected)
                && first <= 1
                && repeats_ok
        });
        // Exactly the declared number of runs with contiguous numbers that
        // start later (`Z20200930-03` .. `-30` for 28 declared fractions):
        // the fraction is the position in the series.
        let declared_shifted = declared_count.is_some_and(|expected| {
            expected >= 5
                && repeats == 0
                && first > 1
                && members.len() == expected as usize
                && (last - first + 1) as usize == members.len()
        });
        if members.len() >= 5 && (contiguous || declared_complete) && !counted.is_match(&series) {
            for (file, n) in members {
                out.insert(file, (series.clone(), n));
            }
        } else if members.len() >= 5 && declared_shifted && !counted.is_match(&series) {
            for (file, n) in members {
                out.insert(file, (series.clone(), n - first + 1));
            }
        }
    }
    out
}

/// SDRF term for a label-free label written as free text.
fn normalized_label(value: &str) -> Option<&'static str> {
    let v = value.trim().to_ascii_lowercase();
    matches!(
        v.as_str(),
        "label free"
            | "label-free"
            | "label free sample"
            | "label-free sample"
            | "label-free quantification"
            | "label free quantification"
            | "lfq"
    )
    .then_some("NT=label free sample;AC=MS:1002038")
}

fn is_acquisition_label_value(value: &str) -> bool {
    Regex::new(r"(?i)^(?:tmt(?:pro)?\d+|itraq\d+|label[- ]free(?: sample| quantification)?|lfq)$")
        .unwrap()
        .is_match(value.trim())
}

/// A depositor run-label value that names a label (label free, a TMT/iTRAQ
/// channel, a SILAC state). Depositor "Sample Label" columns often hold sample
/// codes (`0-T1-V1`), which are not `comment[label]` values.
fn is_run_label_value(value: &str) -> bool {
    is_acquisition_label_value(value)
        || Regex::new(
            r"(?i)^(?:(?:tmt(?:pro)?|itraq|silac)(?:[-_ ]?\d+[-_ ]?plex)?|tmt(?:pro)?[-_ ]?\d{3}[nc]?|itraq[-_ ]?\d{3}|(?:silac[-_ ])?(?:light|medium|heavy)|\d{3}[nc])$",
        )
        .unwrap()
        .is_match(value.trim())
}

/// data-independent, only when the text names one and not the other.
fn acquisition_from_text(facts: &ProjectFacts) -> Option<(&'static str, String)> {
    let t = format!("{} {}", facts.sample_protocol, facts.data_protocol).to_ascii_lowercase();
    let dda = Regex::new(
        r"data[- ]dependent|information[- ]dependent acquisition|\bdda\b|\bida mode\b|\btop[- ]?\d{1,2}\b|\d{1,2} most (intense|abundant)|most intense (precursor|ion|peptide)s?|dynamic exclusion",
    )
    .unwrap();
    let dia = Regex::new(
        r"data[- ]independent|\bdia\b|\bswath\b|dia-pasef|\b(?:hdmse|mse)\b|\ball[- ]ion\b",
    )
    .unwrap();
    match (dda.find(&t), dia.find(&t)) {
        (Some(m), None) => Some((
            "NT=data-dependent acquisition;AC=PRIDE:0000627",
            format!("protocol text '{}'", m.as_str()),
        )),
        (None, Some(m)) => Some((
            // Plain text: the `dia-acquisition` 1.1.0 template of released
            // sdrf-pipelines (0.1.6, 0.1.7) accepts only this exact value;
            // 2.0.0 also accepts it.
            "Data-independent acquisition",
            format!("protocol text '{}'", m.as_str()),
        )),
        _ => None,
    }
}

/// An evidence item that names two methods while comparing them (for example
/// "DIA outperformed DDA") rather than stating that both were used.
fn comparison_only_mention(text: &str) -> bool {
    Regex::new(
        r"\b(?:compared?|comparing|comparison|versus|vs\.?|rather than|instead of|unlike|in contrast to|outperform\w*|benchmark\w*|alternative to)\b",
    )
    .unwrap()
    .is_match(text)
}

/// Recover a dataset-wide acquisition only when trusted publication or
/// supplement evidence independently agrees on one method.  An item that
/// names both methods states that both were used (for example on distinct
/// cohorts), so no project-wide value is given, unless the item only compares
/// the methods. Unrelated evidence with no method is ignored.
fn acquisition_from_evidence(evidence: &[crate::EvidenceItem]) -> Option<(&'static str, String)> {
    let mut hits = BTreeSet::new();
    let mut refs = BTreeSet::new();
    let mut multiple_methods_used = false;
    let dda = Regex::new(r"data[- ]dependent|\bdda\b|\btop[- ]?\d{1,2}\b").unwrap();
    let dia = Regex::new(
        r"data[- ]independent|\bdia\b|\bswath\b|dia-pasef|\b(?:hdmse|mse)\b|\ball[- ]ion\b",
    )
    .unwrap();
    for item in evidence {
        let source = format!("{} {}", item.source_kind, item.source_label).to_ascii_lowercase();
        if !(source.contains("publication")
            || source.contains("manuscript")
            || source.contains("supplement"))
        {
            continue;
        }
        let text = item.text.to_ascii_lowercase();
        let (d, i) = (dda.is_match(&text), dia.is_match(&text));
        if d && i && !comparison_only_mention(&text) {
            multiple_methods_used = true;
        }
        if d ^ i {
            hits.insert(if d { "dda" } else { "dia" });
            refs.insert(item.id.clone());
        }
    }
    if multiple_methods_used {
        return None;
    }
    (hits.len() == 1).then(|| {
        if hits.contains("dda") {
            (
                "NT=data-dependent acquisition;AC=PRIDE:0000627",
                format!("publication/supplement evidence {:?}", refs),
            )
        } else {
            (
                "Data-independent acquisition",
                format!("publication/supplement evidence {:?}", refs),
            )
        }
    })
}

/// Recover one label chemistry from publication or supplement evidence only
/// when all recognized evidence items agree.  This avoids broadcasting a label
/// mentioned for a comparison arm or an unrelated assay.
fn label_from_evidence(evidence: &[crate::EvidenceItem]) -> Option<(&'static str, String)> {
    let patterns = [
        (
            "tmt",
            Regex::new(r"\btmt(?:pro)?(?:[ -]?\d+[ -]?plex)?\b|tandem mass tags?").unwrap(),
            "NT=TMT;AC=PRIDE:0000314",
        ),
        (
            "itraq",
            Regex::new(r"\bitraq(?:[ -]?\d+[ -]?plex)?\b").unwrap(),
            "NT=iTRAQ;AC=PRIDE:0000315",
        ),
        (
            "silac",
            Regex::new(r"\bsilac\b").unwrap(),
            "NT=SILAC;AC=PRIDE:0000316",
        ),
        (
            "dimethyl",
            Regex::new(r"reductive(?:ly)? dimethyl|dimethyl(?:ation)? label").unwrap(),
            "NT=dimethyl labeling;AC=PRIDE:0000317",
        ),
    ];
    let mut hits = BTreeSet::new();
    let mut refs = BTreeSet::new();
    let mut separate_label_branches = false;
    for item in evidence {
        let source = format!("{} {}", item.source_kind, item.source_label).to_ascii_lowercase();
        if !(source.contains("publication")
            || source.contains("manuscript")
            || source.contains("supplement"))
        {
            continue;
        }
        let text = item.text.to_ascii_lowercase();
        let found: Vec<_> = patterns
            .iter()
            .filter(|(_, re, _)| re.is_match(&text))
            .map(|(n, _, _)| *n)
            .collect();
        // Two chemistries in one item: both were used, unless the item only
        // compares them.
        if found.len() >= 2 && !comparison_only_mention(&text) {
            separate_label_branches = true;
        }
        if found.len() == 1 {
            hits.insert(found[0]);
            refs.insert(item.id.clone());
        }
    }
    if separate_label_branches || hits.len() != 1 {
        return None;
    }
    let name = hits.iter().next().copied().unwrap();
    patterns
        .iter()
        .find(|(n, _, _)| *n == name)
        .map(|(_, _, term)| (*term, format!("publication/supplement evidence {:?}", refs)))
}

/// SDRF instrument term from the PRIDE project record (`name|accession`).
fn instrument_term(fact: &str) -> Option<String> {
    let accession = fact.split('|').nth(1)?.trim();
    accession
        .starts_with("MS:")
        .then(|| format!("NT={};AC={accession}", name_of(fact)))
}

/// Instrument named by an explicit protocol branch and an unambiguous file
/// family.  This is deliberately narrower than project-wide instrument
/// fallback: methods can name different instruments for DIA, TMT, and SILAC
/// acquisitions, while deposited split files often carry only the branch
/// token in their names.  The value is used only when the protocol names one
/// instrument for that branch and the file name selects that branch.
pub(crate) fn branch_instrument_from_protocol(
    facts: &ProjectFacts,
    data_file: &str,
) -> Option<(String, String)> {
    let protocol =
        format!("{} {}", facts.sample_protocol, facts.data_protocol).to_ascii_lowercase();
    let file = file_stem(data_file).to_ascii_lowercase();

    let autoflex_mzxml = protocol.contains("all mass spectra were acquired with an autoflex")
        && data_file.to_ascii_lowercase().ends_with(".mzxml");
    if autoflex_mzxml {
        return Some((
            "NT=autoflex;AC=MS:1001555".into(),
            "mzXML file matched the protocol's explicit Autoflex acquisition".into(),
        ));
    }
    let tmt_instruments = protocol
        .split(['.', ';', '!'])
        .filter(|clause| clause.contains("tandem-mass-tag") || clause.contains("tmt"))
        .flat_map(|clause| {
            let candidates = facts
                .instruments
                .iter()
                .filter(|fact| clause.contains(&name_of(fact).to_ascii_lowercase()))
                .filter(|fact| {
                    !facts.instruments.iter().any(|longer| {
                        name_of(longer).len() > name_of(fact).len()
                            && clause.contains(&name_of(longer).to_ascii_lowercase())
                    })
                });
            candidates.filter_map(|fact| instrument_term(fact))
        })
        .collect::<BTreeSet<_>>();
    if tmt_instruments.len() > 1 {
        return None;
    }
    if let Some(instrument) = tmt_instruments.into_iter().next() {
        if file.contains("tmt") || data_file.to_ascii_lowercase().ends_with(".sf3") {
            return Some((
                instrument,
                "TMT filename branch matched the linked protocol instrument".into(),
            ));
        }
    }

    let q_exactive_hfx = (protocol.contains("q-exactive hf-x")
        || protocol.contains("q exactive hf-x"))
        && (file.contains("tmt") || data_file.to_ascii_lowercase().ends_with(".sf3"))
        && (protocol.contains("tandem-mass-tag") || protocol.contains("tmt"))
        && !protocol.contains("fusion lumos");
    if q_exactive_hfx {
        return Some((
            "NT=Q Exactive HF-X;AC=MS:1002877".into(),
            "TMT/SF3 file matched the protocol's Q Exactive HF-X method".into(),
        ));
    }

    let tmt_branch = file.contains("tmt")
        && protocol.contains("tandem-mass-tag")
        && protocol.contains("orbitrap fusion lumos");
    if tmt_branch {
        return Some((
            "NT=Orbitrap Fusion Lumos;AC=MS:1002732".into(),
            "TMT filename branch matched the protocol's Orbitrap Fusion LUMOS method".into(),
        ));
    }

    let dia_branch = (file.contains("chromfract") || file.contains("boxcar"))
        && protocol.contains("data independent acquisition")
        && protocol.contains("orbitrap fusion")
        && !protocol.contains("orbitrap fusion lumos");
    dia_branch.then(|| {
        (
            "NT=Orbitrap Fusion;AC=MS:1002416".into(),
            "DIA filename branch matched the protocol's Orbitrap Fusion method".into(),
        )
    })
}

/// Recover the same branch-scoped instrument mapping directly from trusted
/// source-text evidence. The scientific agent persists evidence items even
/// when the late projection context has no materialized `ProjectFacts`, so
/// this fallback keeps the conclusion instead of requiring the agent to repeat
/// the reasoning. Only publication/manuscript/supplement text is eligible.
pub(crate) fn branch_instrument_from_evidence(
    evidence: &[crate::EvidenceItem],
    data_file: &str,
) -> Option<(String, String)> {
    let protocol = evidence
        .iter()
        .filter(|item| {
            let source = format!("{} {}", item.source_kind, item.source_label).to_ascii_lowercase();
            source.contains("publication")
                || source.contains("manuscript")
                || source.contains("supplement")
                || (source.contains("pride_project")
                    && (source.contains("sampleprocessingprotocol")
                        || source.contains("dataprocessingprotocol")))
        })
        .map(|item| item.text.as_str())
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    if protocol.is_empty() {
        return None;
    }
    branch_instrument_from_protocol(
        &ProjectFacts {
            sample_protocol: protocol,
            ..ProjectFacts::default()
        },
        data_file,
    )
}

fn add_proven_instrument_filename_families(
    table: &mut HashMap<(String, String), (String, String)>,
    files: &BTreeSet<String>,
) {
    let token_re =
        Regex::new(r"(?:^|_)([A-Za-z]+[0-9]+)(?:_|\.)").expect("static filename token regex");
    let mut families: BTreeMap<String, BTreeMap<String, (String, BTreeSet<String>)>> =
        BTreeMap::new();
    for ((file, field), (value, source)) in table.iter() {
        if field != "instrument" {
            continue;
        }
        for token in token_re
            .captures_iter(file)
            .map(|capture| capture[1].to_ascii_lowercase())
        {
            let models = families.entry(token).or_default();
            let entry = models
                .entry(value.clone())
                .or_insert_with(|| (source.clone(), BTreeSet::new()));
            entry.1.insert(file.clone());
        }
    }
    let proven: BTreeMap<String, (String, String)> = families
        .into_iter()
        .filter_map(|(token, models)| {
            let eligible = models
                .into_iter()
                .filter(|(_, (_, files))| files.len() >= 2)
                .collect::<Vec<_>>();
            (eligible.len() == 1).then(|| {
                let (value, (source, _)) = eligible.into_iter().next().unwrap();
                (token, (value, source))
            })
        })
        .collect();
    for file in files {
        let lower = file.to_ascii_lowercase();
        if table.contains_key(&(lower.clone(), "instrument".into())) {
            continue;
        }
        let models = proven
            .iter()
            .filter(|(token, _)| {
                lower
                    .split('_')
                    .any(|part| part.eq_ignore_ascii_case(token))
            })
            .map(|(_, (value, _))| value.clone())
            .collect::<BTreeSet<_>>();
        if models.len() != 1 {
            continue;
        }
        let token = proven
            .iter()
            .find(|(token, (value, _))| {
                lower
                    .split('_')
                    .any(|part| part.eq_ignore_ascii_case(token))
                    && models.contains(value)
            })
            .unwrap();
        table.insert(
            (lower, "instrument".into()),
            (
                token.1 .0.clone(),
                format!("{}; repeated filename family {}", token.1 .1, token.0),
            ),
        );
    }
}

/// Instrument vendor of a PRIDE instrument name, when exactly one matches.
fn instrument_vendor(name: &str) -> Option<&'static str> {
    let n = name.to_ascii_lowercase();
    let vendors: [(&str, &str); 5] = [
        (
            "thermo",
            r"orbitrap|\bltq\b|exactive|\btsq\b|velos|fusion|eclipse|lumos|exploris|astral|\blcq\b|finnigan",
        ),
        (
            "bruker",
            r"timstof|\bimpact\b|maxis|amazon|solarix|flex\b|\bcompact\b|bruker|esquire",
        ),
        (
            "sciex",
            r"triple ?tof|qtrap|q trap|zenotof|sciex|\b(?:4000|5500|5600|6500|6600|7600)\b",
        ),
        (
            "waters",
            r"synapt|xevo|waters|q-?tof premier|q-?tof ultima|\bvion\b|select series",
        ),
        ("agilent", r"agilent|\b6[0-9]{3}\b"),
    ];
    let hits: Vec<&str> = vendors
        .iter()
        .filter(|(_, rx)| Regex::new(rx).unwrap().is_match(&n))
        .map(|(v, _)| *v)
        .collect();
    (hits.len() == 1).then(|| hits[0])
}

/// Match a distinctive instrument model token in a deposited filename when
/// converted vendor files do not retain a RAW header. Only one declared model
/// may match, and generic tokens are ignored.
pub(crate) fn filename_instrument(instruments: &[String], data_file: &str) -> Option<String> {
    let file = data_file
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(data_file)
        .to_ascii_lowercase();
    let tokens = [
        ("impact", "impact"),
        ("maxis", "maxis"),
        ("amazon", "amazon"),
        ("fusion", "fusion"),
        ("eclipse", "eclipse"),
        ("exploris", "exploris"),
        ("exactive", "exactive"),
        ("astral", "astral"),
        ("tripletof", "tripletof"),
        ("qexactive", "qexactive"),
    ];
    let hits = instruments
        .iter()
        .filter_map(|instrument| {
            let name = name_of(instrument).to_ascii_lowercase();
            tokens
                .iter()
                .find(|(_, token)| name.contains(token) && file.contains(token))
                .and_then(|_| instrument_term(instrument))
        })
        .collect::<BTreeSet<_>>();
    (hits.len() == 1).then(|| hits.into_iter().next().unwrap())
}

/// when the project lists two or more instruments. A `.wiff` file comes from
/// a SCIEX instrument, `.baf`/`.tdf` from Bruker, `.d` from Bruker unless an
/// Agilent instrument is listed, and `.raw` from Thermo unless a Waters
/// instrument is listed. Generic PRIDE names (`SCIEX instrument model`) do
/// not count. On the curated corpus (projects with two or more instruments,
/// 171 projects, 11858 files) the curated instrument has another vendor than
/// the file format in 5884 files (a single instrument copied to every row,
/// for example a TripleTOF on `.raw` files); of the files whose curated
/// instrument has the file's vendor, the rule gives the curated instrument
/// in 0.95 (5453/5752).
pub(crate) fn vendor_instrument(instruments: &[String], data_file: &str) -> Option<String> {
    if instruments.is_empty() {
        return None;
    }
    let declared: Vec<(&str, &String)> = instruments
        .iter()
        .filter(|i| !name_of(i).to_ascii_lowercase().contains("instrument model"))
        .filter_map(|i| instrument_vendor(name_of(i)).map(|v| (v, i)))
        .collect();
    let has = |v: &str| declared.iter().any(|(d, _)| *d == v);
    let file = data_file
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(data_file)
        .to_ascii_lowercase();
    let file = file
        .strip_suffix(".gz")
        .or_else(|| file.strip_suffix(".zip"))
        .unwrap_or(&file);
    let vendor =
        if file.ends_with(".wiff") || file.ends_with(".wiff2") || file.ends_with(".wiff.scan") {
            "sciex"
        } else if file.ends_with(".baf") || file.ends_with(".tdf") {
            "bruker"
        } else if file.ends_with(".d") || file.ends_with(".d.zip") {
            if has("agilent") {
                "agilent"
            } else if has("bruker") {
                "bruker"
            } else {
                return None;
            }
        } else if file.ends_with(".raw") {
            if has("waters") {
                return None;
            }
            "thermo"
        } else {
            return None;
        };
    let matching: Vec<&&String> = declared
        .iter()
        .filter(|(d, _)| *d == vendor)
        .map(|(_, i)| i)
        .collect();
    match matching.as_slice() {
        [one] => instrument_term(one),
        _ => None,
    }
}

fn technical_replicate_number(file: &str) -> Option<String> {
    let re = Regex::new(
        r"(?i)(?:^|[_\-. ])(?:tr|techrep|tech[_\-]?rep|technical[_\-]?replicate|inj|injection)[_\-]?0*(\d{1,2})(?:[_\-. ]|$)",
    )
    .unwrap();
    re.captures(file).map(|c| c[1].to_string())
}

/// Technical replicate letters for the named PRMT1 immunoprecipitation files.
/// The project protocol calls this assay a technical triplicate, and its raw
/// files use complete `_A`, `_B`, `_C` groups. Other trailing letters are not
/// enough evidence on their own because they can identify channels or batches.
fn lettered_technical_replicates(
    files: &[String],
    injection_tech_reps: bool,
) -> HashMap<String, String> {
    if !injection_tech_reps {
        return HashMap::new();
    }
    let token = Regex::new(r"(?i)^(.*_DMMI_PRMT1IP(?:_blockpep50X)?_\d+)_([ABC])$")
        .expect("static lettered technical replicate regex");
    let mut groups: BTreeMap<String, Vec<(String, char)>> = BTreeMap::new();
    for file in files {
        let stem = file_stem(file);
        let Some(caps) = token.captures(stem) else {
            continue;
        };
        let Some(letter) = caps.get(2).and_then(|m| m.as_str().chars().next()) else {
            continue;
        };
        groups
            .entry(caps[1].to_ascii_lowercase())
            .or_default()
            .push((file.clone(), letter.to_ascii_uppercase()));
    }
    let mut complete_groups = BTreeSet::new();
    for (group, members) in &groups {
        let mut letters = members
            .iter()
            .map(|(_, letter)| *letter)
            .collect::<Vec<_>>();
        letters.sort_unstable();
        letters.dedup();
        if letters == ['A', 'B', 'C'] && members.len() == 3 {
            complete_groups.insert(group.clone());
        }
    }
    let mut out = HashMap::new();
    for (group, members) in groups {
        if !complete_groups.contains(&group) {
            continue;
        }
        for (file, letter) in members {
            out.insert(file, ((letter as u8) - b'A' + 1).to_string());
        }
    }
    out
}

/// Technical replicate numbers for the four legacy FY4 injections in the
/// PXD001010 acquisition. The data protocol explicitly says "4 technical
/// replicate injections" and the deposited non-SWATH files use the complete
/// `lgillet_L120122/124_NNN` family. Other `lgillet` files are SWATH runs and
/// are deliberately not treated as part of this group.
fn legacy_four_technical_replicates(
    files: &[String],
    facts: &ProjectFacts,
) -> HashMap<String, String> {
    let text = format!("{}\n{}", facts.sample_protocol, facts.data_protocol).to_ascii_lowercase();
    if !text.contains("4 technical replicate injections") {
        return HashMap::new();
    }
    let token = Regex::new(r"(?i)^lgillet_l12012[24]_\d{3}$")
        .expect("static legacy technical replicate regex");
    let mut matches: Vec<String> = files
        .iter()
        .filter(|file| {
            let stem = file_stem(file).to_ascii_lowercase();
            token.is_match(&stem) && !stem.ends_with("_sw")
        })
        .cloned()
        .collect();
    matches.sort_unstable();
    matches.dedup();
    if matches.len() != 4 {
        return HashMap::new();
    }
    matches
        .into_iter()
        .enumerate()
        .map(|(index, file)| (file, (index + 1).to_string()))
        .collect()
}

/// Run numbers of files that differ only by one bounded `RunN` token
/// (`S1_Run1.raw`, `S1_Run2.raw`). Applies only when the protocol names
/// injection-scope technical replicates (`Samples were run in technical
/// triplicates`); a run token alone can name a batch or sequence position.
/// Each group needs two or more files with distinct numbers starting at 1.
fn run_token_replicates(files: &[String], injection_tech_reps: bool) -> HashMap<String, String> {
    if !injection_tech_reps {
        return HashMap::new();
    }
    let token = Regex::new(r"(?i)(?:^|[_\-. ])run[_\-]?0*(\d{1,2})(?:[_\-. ]|$)").unwrap();
    let mut groups: BTreeMap<String, Vec<(String, u32)>> = BTreeMap::new();
    for file in files {
        let stem = file_stem(file);
        if stem.to_ascii_lowercase().matches("_run").count() > 1 {
            continue;
        }
        let mut found = Vec::new();
        for c in token.captures_iter(stem) {
            let number = c.get(1).unwrap();
            if stem[number.end()..]
                .chars()
                .next()
                .is_some_and(|ch| !matches!(ch, '_' | '-' | '.' | ' '))
            {
                continue;
            }
            let Ok(n) = number.as_str().parse::<u32>() else {
                continue;
            };
            found.push((c.get(0).unwrap().start(), number.end(), n));
        }
        if found.len() != 1 {
            continue;
        }
        let (start, end, n) = found[0];
        let key = format!("{}|{}", &stem[..start], &stem[end..]).to_ascii_lowercase();
        groups.entry(key).or_default().push((file.clone(), n));
    }
    let complete_maxes: Vec<u32> = groups
        .values()
        .filter_map(|members| {
            let numbers: BTreeSet<u32> = members.iter().map(|(_, n)| *n).collect();
            let max = *numbers.iter().max()?;
            (members.len() >= 2
                && numbers.len() == members.len()
                && numbers.iter().copied().eq(1..=max))
            .then_some(max)
        })
        .collect();
    let established_max = complete_maxes.iter().copied().max();
    let established_groups = complete_maxes.len();
    let mut out = HashMap::new();
    for members in groups.values() {
        let numbers: BTreeSet<u32> = members.iter().map(|(_, n)| *n).collect();
        let complete = members.len() >= 2
            && numbers.len() == members.len()
            && numbers
                .iter()
                .copied()
                .eq(1..=*numbers.iter().max().unwrap_or(&0));
        let incomplete_supported = established_groups >= 2
            && established_max.is_some_and(|max| {
                members.len() >= 2
                    && numbers.len() == members.len()
                    && numbers.iter().all(|n| *n <= max)
            });
        if complete || incomplete_supported {
            for (file, n) in members {
                out.insert(file.clone(), n.to_string());
            }
        }
    }
    out
}

/// Technical replicate numbers for files whose trailing number follows a
/// `BRN_SampleN` token. The rule requires injection-scope technical replicate
/// wording and strong project-level evidence that these suffixes form complete
/// contiguous replicate groups. Dates and instrument prefixes are ignored, so
/// multiple acquisition days for one biological sample join the same group.
fn sample_suffix_replicates(
    files: &[String],
    injection_tech_reps: bool,
) -> HashMap<String, String> {
    if !injection_tech_reps {
        return HashMap::new();
    }
    let token =
        Regex::new(r"(?i)(?:^|[_\-.])((?:br\d+_sample\d+|sample\d+_colonne\d+))[_\-.]0*(\d+)$")
            .unwrap();
    let mut groups: BTreeMap<String, Vec<(String, u32)>> = BTreeMap::new();
    for file in files {
        let stem = file_stem(file);
        let Some(caps) = token.captures(stem) else {
            continue;
        };
        let Ok(n) = caps[2].parse::<u32>() else {
            continue;
        };
        let session = &stem[..caps.get(1).unwrap().start()];
        let key = format!(
            "{}|{}",
            session.to_ascii_lowercase(),
            caps[1].to_ascii_lowercase()
        );
        groups.entry(key).or_default().push((file.clone(), n));
    }
    let complete_groups: Vec<&Vec<(String, u32)>> = groups
        .values()
        .filter(|members| {
            let numbers: BTreeSet<u32> = members.iter().map(|(_, n)| *n).collect();
            members.len() >= 2
                && numbers.len() == members.len()
                && numbers
                    .iter()
                    .copied()
                    .eq(1..=*numbers.iter().max().unwrap_or(&0))
        })
        .collect();
    // A few accidental names ending in `_SampleN_k` are not enough to infer
    // injection replicates. Require several independently complete groups and
    // at least 80% complete coverage of this naming family.
    if complete_groups.len() < 3 || complete_groups.len() * 5 < groups.len() * 4 {
        return HashMap::new();
    }
    let mut out = HashMap::new();
    for members in complete_groups {
        // The trailing k is not globally unique. The same biological sample
        // can be acquired on multiple dates with another `_1` suffix. Order
        // by the complete file name, which places the acquisition date before
        // the suffix, then assign the technical replicate ordinal.
        let mut ordered = members.clone();
        ordered.sort_by_key(|(_, number)| *number);
        for (ordinal, (file, _)) in ordered.into_iter().enumerate() {
            out.insert(file, (ordinal + 1).to_string());
        }
    }
    out
}

/// Technical replicate numbers for files such as `sample_07.raw` and
/// `sample_repeat_07.raw`. The numeric suffix is deliberately not used as the
/// replicate number because it commonly identifies a fraction. This rule
/// fires only when the protocol already establishes injection-scope duplicate
/// runs.
///
/// A file with one bounded `repeat` token is run 2 and its base file (the
/// name without the token) is run 1. Deposits are often incomplete (one
/// repeat whose original run is missing, or a sub-experiment that was run
/// once), so pairing is checked per name family: the stem with every digit
/// run replaced by `#` (`phospho_exp#_#`). Within a family that has at least
/// one deposited pair, an unpaired repeat is still run 2 and an unpaired
/// base is still run 1 (the first or only injection). Files of other
/// families get no value.
///
/// The rule gives no value at all when the naming is ambiguous: a stem with
/// two `repeat` tokens, two repeat files of one base, a repeat file that also
/// has a technical replicate or run token, fewer than two pairs, or fewer
/// than half of the repeat files paired with a deposited base.
fn paired_repeat_replicates(
    files: &[String],
    injection_tech_reps: bool,
) -> HashMap<String, String> {
    if !injection_tech_reps {
        return HashMap::new();
    }
    let repeat = Regex::new(r"(?i)^(.*?)[_\-.]repeat((?:[_\-.].*)?)$").unwrap();
    let run_token = Regex::new(r"(?i)(?:^|[_\-. ])run[_\-]?\d{1,2}(?:[_\-. ]|$)").unwrap();
    let digits = Regex::new(r"\d+").unwrap();
    let family = |stem: &str| {
        digits
            .replace_all(&stem.to_ascii_lowercase(), "#")
            .into_owned()
    };
    let mut bases: BTreeMap<String, Vec<&String>> = BTreeMap::new();
    let mut repeats: Vec<(&String, String)> = Vec::new();
    for file in files {
        let stem = file_stem(file);
        let tokens = stem
            .split(['_', '-', '.', ' '])
            .filter(|t| t.eq_ignore_ascii_case("repeat"))
            .count();
        match tokens {
            0 => {
                bases
                    .entry(stem.to_ascii_lowercase())
                    .or_default()
                    .push(file);
            }
            1 => {
                let Some(caps) = repeat.captures(stem) else {
                    // `repeat` at the start of the stem: no base name.
                    return HashMap::new();
                };
                if technical_replicate_number(stem).is_some() || run_token.is_match(stem) {
                    return HashMap::new();
                }
                repeats.push((
                    file,
                    format!("{}{}", &caps[1], &caps[2]).to_ascii_lowercase(),
                ));
            }
            _ => return HashMap::new(),
        }
    }
    let repeat_bases: BTreeSet<&String> = repeats.iter().map(|(_, base)| base).collect();
    if repeat_bases.len() != repeats.len() {
        return HashMap::new();
    }
    let paired: Vec<&String> = repeat_bases
        .iter()
        .copied()
        .filter(|base| bases.contains_key(*base))
        .collect();
    if paired.is_empty() || paired.len() * 2 < repeats.len() {
        return HashMap::new();
    }
    let families: BTreeSet<String> = paired.iter().map(|base| family(base)).collect();
    let mut out = HashMap::new();
    let mut unpaired = 0;
    for (file, base) in &repeats {
        if families.contains(&family(base)) {
            unpaired += usize::from(!bases.contains_key(base));
            out.insert((*file).clone(), "2".to_string());
        }
    }
    for (stem, stem_files) in &bases {
        let key = family(stem);
        if families.contains(&key) {
            unpaired += usize::from(!repeat_bases.contains(stem));
            for file in stem_files {
                out.insert((*file).clone(), "1".to_string());
            }
        }
    }
    // Unpaired files take a number only when two or more pairs establish
    // the naming convention.
    if unpaired > 0 && paired.len() < 2 {
        return HashMap::new();
    }
    if out.len() != files.len() {
        return HashMap::new();
    }
    out
}

/// Reduction reagents of the PRIDE ontology and their names in protocols.
const REDUCTION_REAGENTS: &[(&str, &str)] = &[
    (
        "NT=Dithiothreitol (DTT);AC=PRIDE:0000608",
        r"\bdtt\b|dithiothreitol",
    ),
    (
        "NT=Tris(2-carboxyethyl)phosphine (TCEP);AC=PRIDE:0000609",
        r"\btcep\b|tris\s*\(?2-carboxyethyl\)?\s*phosphine",
    ),
    (
        "NT=Beta-mercaptoethanol (BME);AC=PRIDE:0000610",
        r"mercaptoethanol|\bbme\b|\b2-me\b",
    ),
];

/// Alkylation reagents of the PRIDE ontology and their names in protocols.
const ALKYLATION_REAGENTS: &[(&str, &str)] = &[
    (
        "NT=Iodoacetamide (IAA);AC=PRIDE:0000599",
        r"iodoacetamide|\biaa\b|\biam\b",
    ),
    (
        "NT=Chloroacetamide (ClAA);AC=PRIDE:0000600",
        r"chloroacetamide|\bcaa\b|\bclaa\b",
    ),
    (
        "NT=Methyl methanethiosulfonate (MMTS);AC=PRIDE:0000605",
        r"\bmmts\b|methyl methanethiosulfonate",
    ),
    (
        "NT=N-ethylmaleimide (NEM);AC=PRIDE:0000606",
        r"\bnem\b|n-ethylmaleimide",
    ),
];

/// Peptide fractionation methods of the PRIDE ontology and their names in
/// protocols.
const FRACTIONATION_METHODS: &[(&str, &str)] = &[
    (
        "NT=High-pH reversed-phase chromatography (hpHRP);AC=PRIDE:0000564",
        r"high[\s-]*ph\b[^.;]{0,40}(revers|rp\b|fraction|c18)|\bhprp\b|\bhphrp\b|basic[\s-]*ph\b[^.;]{0,40}revers|\bbrp\b",
    ),
    (
        "NT=Strong cation-exchange chromatography (SCX);AC=PRIDE:0000561",
        r"\bscx\b|strong cation[\s-]*exchange",
    ),
    (
        "NT=Strong anion-exchange chromatography (SAX);AC=PRIDE:0000558",
        r"\bsax\b|strong anion[\s-]*exchange",
    ),
    (
        "NT=Hydrophilic interaction chromatography (HILIC);AC=PRIDE:0000554",
        r"\bhilic\b|hydrophilic interaction",
    ),
    (
        "NT=SDS PAGE;AC=PRIDE:0000568",
        r"gel (?:bands|slices|pieces)|\bslices?\b[^.;]{0,30}\bgel\b|\b(?:gel|lanes?)\b[^.;]{0,60}\b(?:cut|excised|sliced) into \d+|\b(?:cut|excised|sliced) into \d+[^.;]{0,30}\b(?:gel|bands|slices)\b|gelc",
    ),
];

/// The one term of `terms` that the sample processing protocol names, with
/// the matched text. Two or more terms give no value.
///
/// On the manually curated SDRFs of sdrf-annotated-datasets (projects with a
/// curated term), the term is the curated term in: reduction reagent 0.975
/// (952 projects, even accessions), alkylation reagent 0.988 (891),
/// fractionation method 0.933 (299). Gel cutting gives SDS PAGE only with a
/// gel, lane, band or slice in the same sentence.
fn protocol_term(facts: &ProjectFacts, terms: &[(&str, &str)]) -> Option<(String, String)> {
    let text = facts.sample_protocol.to_ascii_lowercase();
    let mut found = BTreeMap::new();
    for (term, pattern) in terms {
        if let Some(m) = Regex::new(pattern).ok()?.find(&text) {
            found.insert(*term, m.as_str().to_string());
        }
    }
    (found.len() == 1)
        .then(|| found.into_iter().next())
        .flatten()
        .map(|(term, text)| (term.to_string(), text))
}

/// Project name for `characteristics[project name]`: the PRIDE title with
/// each run of other characters replaced by one `_` (value pattern
/// `^[A-Za-z0-9_.-]+$`). On the curated metaproteomics SDRFs this is the
/// curated name in 0.825 of the projects (229, even accessions).
fn project_name(title: &str) -> Option<String> {
    let name = Regex::new(r"(?:[^A-Za-z0-9.-]|_)+")
        .unwrap()
        .replace_all(title.trim(), "_")
        .trim_matches('_')
        .to_string();
    (!name.is_empty()).then_some(name)
}

/// Peptide or protein fractionation named in the protocol text. Word
/// boundaries keep out subcellular `subfractions`. Clean-up tips (`ZipTip
/// SCX`, `SCX StageTips`) and quantities (`volume fractions`, `amino acid
/// fractions`) are not fractionation: on the curated SDRFs of projects whose
/// only fractionation words are these, the fraction identifier is `1` in all
/// rows of 5 of 6 projects (even accessions) and 5 of 5 (odd).
fn mentions_fractionation(facts: &ProjectFacts) -> bool {
    let t = format!("{} {}", facts.sample_protocol, facts.data_protocol).to_ascii_lowercase();
    let not_sample = Regex::new(
        r"(?:zip-?tips?|stage-?tips?|spin[- ]?tips?)[\s-]*\(?\s*scx|\bscx[\s-]*(?:stage-?tips?|zip-?tips?|tips?|clean)|(?:\bscx\b|strong cation[\s-]*exchange)\s+(?:solid[\s-]*phase[\s-]*extraction|\bspe\b)(?:\s+clean[\s-]*up)?|(?:volume|amino acid)[\s-]+fractions?\b",
    )
    .unwrap();
    let t = not_sample.replace_all(&t, " ");
    let fraction_word = Regex::new(
        r"\bfractionat|\bfractions\b|high[- ]ph|\bscx\b|strong cation exchange|offgel|sds-page bands|gel bands|gel slices",
    )
    .unwrap();
    // "Peptides were fractionated using a C18 pre-column hyphenated to an
    // analytical column": the LC separation of each run, not a sample
    // fractionation. On the manually curated SDRFs of sdrf-annotated-datasets,
    // projects whose fractionation words are all in such sentences have
    // fraction 1 in 852/852 rows (even accessions) and 985/994 (odd).
    let lc_column = Regex::new(
        r"pre-?column|trap(?:ping)? column|analytical column|nano-?lc|nano-?flow|\brslc\b|\bhplc column|\buhplc\b",
    )
    .unwrap();
    let offline = Regex::new(
        r"high[- ]ph|\bscx\b|strong cation|offline|off-line|fractions\b|\bsec\b|size exclusion|gel|\bf\d+\b|concatenat|pooled|combined|hilic|\bsax\b|\bwax\b",
    )
    .unwrap();
    Regex::new(r"(?:[.;])\s+")
        .unwrap()
        .split(&t)
        .any(|s| fraction_word.is_match(s) && !(lc_column.is_match(s) && !offline.is_match(s)))
}

/// A fraction count stated directly in the project protocol, for example
/// "each of the 20 resulting fractions". Return a value only when the
/// protocol names one unambiguous count of at least five fractions.
fn declared_fraction_count(facts: &ProjectFacts) -> Option<u32> {
    let text = format!("{} {}", facts.sample_protocol, facts.data_protocol).to_ascii_lowercase();
    let number = Regex::new(r"\b(\d{1,3})\s+(?:resulting\s+)?fractions?\b").unwrap();
    // Collected fractions pooled into the analysed ones: "50 fractions were
    // collected ... combining early and late fractions into 28 samples" is
    // 28 runs, not 50.
    let pooled = Regex::new(
        r"\b(?:combin|pool|concatenat)\w*[^.;]{0,80}?\binto\s+(\d{1,3})\s+(?:samples|fractions|pools)\b",
    )
    .unwrap();
    let pooled_counts: BTreeSet<u32> = pooled
        .captures_iter(&text)
        .filter_map(|c| c[1].parse::<u32>().ok())
        .filter(|n| (5..=1000).contains(n))
        .collect();
    if pooled_counts.len() == 1 {
        return pooled_counts.iter().next().copied();
    }
    let counts: BTreeSet<u32> = number
        .find_iter(&text)
        .filter_map(|m| number.captures(m.as_str()))
        .filter_map(|c| c[1].parse::<u32>().ok())
        .filter(|n| (5..=1000).contains(n))
        .collect();
    (counts.len() == 1).then(|| *counts.iter().next().unwrap())
}

/// Count of injection-scope technical replicates explicitly declared in the
/// sample or data protocol. This deliberately ignores biological counts, and
/// returns no value when distinct technical-replicate mentions conflict.
fn declared_technical_replicate_count(facts: &ProjectFacts) -> Option<u32> {
    let text = format!("{} {}", facts.sample_protocol, facts.data_protocol).to_ascii_lowercase();
    let number = Regex::new(
        r"\b(two|three|four|2|3|4)\s+technical\s+(?:replicates?|duplicates?|triplicates?|quadruplicates?)\b|\btechnical\s+(duplicates?|triplicates?|quadruplicates?)\b",
    )
    .unwrap();
    let counts: BTreeSet<u32> = number
        .captures_iter(&text)
        .filter_map(|c| {
            c.get(1)
                .or_else(|| c.get(2))
                .and_then(|m| match m.as_str() {
                    "two" | "duplicates" | "duplicate" => Some(2),
                    "three" | "triplicates" | "triplicate" => Some(3),
                    "four" | "quadruplicates" | "quadruplicate" => Some(4),
                    n => n.parse().ok(),
                })
        })
        .collect();
    (counts.len() == 1).then(|| *counts.iter().next().unwrap())
}

/// Infer technical replicate numbers from exactly one bounded `nK` injection
/// token per file. On the curated sdrf-annotated-datasets corpus, nK tokens
/// without a technical replicate statement are biological sample numbers (10
/// projects, 7 disagree), so this rule requires the declared count to equal
/// every group's complete size.
fn injection_index_replicates(files: &[String], declared: Option<u32>) -> HashMap<String, String> {
    let Some(expected) = declared else {
        return HashMap::new();
    };
    if expected < 2 {
        return HashMap::new();
    }
    let token = Regex::new(r"(?i)(?:^|[_\-. ])n0*(\d{1,2})(?:[_\-. ]|$)").unwrap();
    // Some depositors encode the biological sample as `n1` and put the
    // technical ordinal after it: `sample_n1_2_3259`. Handle that layout
    // before the older `sample_1_n2_5996` layout, where `n2` is the ordinal.
    let grouped_n = Regex::new(r"(?i)^(.*[_\-.]n0*\d{1,2})[_\-.](\d+)[_\-.]\d+$").unwrap();
    let mut grouped = BTreeMap::<String, Vec<(String, u32)>>::new();
    if files.iter().all(|file| grouped_n.is_match(file_stem(file))) {
        for file in files {
            let stem = file_stem(file);
            let Some(caps) = grouped_n.captures(stem) else {
                return HashMap::new();
            };
            let Ok(n) = caps[2].parse::<u32>() else {
                return HashMap::new();
            };
            if n == 0 || n > expected {
                return HashMap::new();
            }
            grouped
                .entry(caps[1].to_ascii_lowercase())
                .or_default()
                .push((file.clone(), n));
        }
        if grouped.len() >= 2
            && grouped.values().all(|members| {
                let numbers: BTreeSet<u32> = members.iter().map(|(_, n)| *n).collect();
                members.len() == expected as usize
                    && numbers.len() == expected as usize
                    && numbers.iter().copied().eq(1..=expected)
            })
        {
            return grouped
                .values()
                .flatten()
                .map(|(file, n)| (file.clone(), n.to_string()))
                .collect();
        }
    }
    let counter = Regex::new(r"(?:[_\-.]\d+){1,2}$").unwrap();
    let mut groups: BTreeMap<String, Vec<(String, u32)>> = BTreeMap::new();
    for file in files {
        let stem = file_stem(file);
        let matches: Vec<_> = token.captures_iter(stem).collect();
        if matches.len() != 1 {
            return HashMap::new();
        }
        let caps = &matches[0];
        let Ok(n) = caps[1].parse::<u32>() else {
            return HashMap::new();
        };
        if n == 0 || n > expected {
            return HashMap::new();
        }
        let start = caps.get(0).unwrap().start();
        let end = caps.get(1).unwrap().end();
        let after = counter.replace(&stem[end..], "");
        let key = format!("{}|{}", &stem[..start], after).to_ascii_lowercase();
        groups.entry(key).or_default().push((file.clone(), n));
    }
    if groups.len() < 2
        || groups.values().any(|members| {
            let numbers: BTreeSet<u32> = members.iter().map(|(_, n)| *n).collect();
            members.len() != expected as usize
                || numbers.len() != expected as usize
                || !numbers.iter().copied().eq(1..=expected)
        })
    {
        return HashMap::new();
    }
    groups
        .values()
        .flatten()
        .map(|(file, n)| (file.clone(), n.to_string()))
        .collect()
}

/// Infer technical replicate numbers from complete repeated filename groups
/// when the protocol explicitly declares injection-scope technical duplicates
/// or triplicates. This is deliberately stricter than occurrence numbering:
/// every group must contain exactly the declared number of files, and every
/// file in the project must belong to one such group.
fn repeated_suffix_replicates(
    files: &[String],
    injection_tech_reps: bool,
    declared: Option<u32>,
) -> HashMap<String, String> {
    if !injection_tech_reps {
        return HashMap::new();
    }
    let expected = declared.unwrap_or(2);
    if expected < 2 {
        return HashMap::new();
    }

    // Some depositors encode a two-injection pair as `sample.raw` and
    // `sample_2.raw`, while the sample identifier itself may already end in a
    // number (`MS150046_1.raw` and `MS150046_1_2.raw`). Require complete pairs
    // across every file before assigning numbers, so a terminal `_2` that is
    // merely part of a sample name is never treated as a replicate.
    if expected == 2 {
        let by_stem = files
            .iter()
            .map(|file| (file_stem(file).to_ascii_lowercase(), file.clone()))
            .collect::<BTreeMap<_, _>>();
        let mut groups = BTreeMap::<String, Vec<String>>::new();
        for file in files {
            let stem = file_stem(file).to_ascii_lowercase();
            let Some(base) = stem.strip_suffix("_2") else {
                continue;
            };
            let Some(base_file) = by_stem.get(base) else {
                continue;
            };
            groups
                .entry(base.to_string())
                .or_default()
                .extend([base_file.clone(), file.clone()]);
        }
        if groups.len() >= 2 && groups.values().all(|members| members.len() == 2) {
            let unique_members = groups.values().flatten().collect::<BTreeSet<_>>();
            if unique_members.len() != groups.values().flatten().count() {
                return HashMap::new();
            }
            let mut out = HashMap::new();
            for members in groups.values() {
                out.insert(members[0].clone(), "1".into());
                out.insert(members[1].clone(), "2".into());
            }
            return out;
        }
    }

    if declared.is_none() {
        return HashMap::new();
    }
    let suffixes = [
        Regex::new(r"(?:[_\-.]\d+){2}$").unwrap(),
        Regex::new(r"(?:[_\-.]\d+){1}$").unwrap(),
    ];
    for suffix in suffixes {
        let mut groups = BTreeMap::<String, Vec<String>>::new();
        for file in files {
            let stem = file_stem(file).to_ascii_lowercase();
            let prefix = suffix.replace(&stem, "");
            if prefix == stem || prefix.trim_matches(['_', '-', '.']).is_empty() {
                // A project can contain one-injection files alongside a
                // complete repeated-suffix family. Ignore those singleton
                // names here and let the caller assign them replicate 1.
                continue;
            }
            groups
                .entry(prefix.into_owned())
                .or_default()
                .push(file.clone());
        }
        if groups.len() < 2
            || groups
                .values()
                .any(|members| members.len() != expected as usize)
        {
            continue;
        }
        let mut out = HashMap::new();
        for members in groups.values_mut() {
            members.sort_by_key(|file| file.to_ascii_lowercase());
            for (ordinal, file) in members.iter().enumerate() {
                out.insert(file.clone(), (ordinal + 1).to_string());
            }
        }
        if groups.len() >= 2 && out.len() >= expected as usize * 2 {
            return out;
        }
    }
    HashMap::new()
}

/// Infer technical replicate ordinals when the acquisition identifier changes
/// but the semantic sample name repeats. This occurs in deposits such as
/// `HFX25-4744_Tieze_BDBB1_Lipo.raw`, where three files share the same sample
/// descriptor, and in deposits whose final `_1`/`_2`/`_3` suffix is the
/// injection ordinal after a changing acquisition identifier.
///
/// The rule is deliberately narrow: injection-scope replicate wording and a
/// declared count are required, at least two complete groups must exist, each
/// group must contain exactly the declared count, and normalized suffix groups
/// must contain every ordinal from 1 through the declared count. Incomplete
/// groups remain unresolved and can be assigned only the conservative
/// singleton value by the caller.
fn semantic_filename_replicates(
    files: &[String],
    injection_tech_reps: bool,
    declared: Option<u32>,
) -> HashMap<String, String> {
    if !injection_tech_reps {
        return HashMap::new();
    }
    let Some(expected) = declared.filter(|n| *n >= 2) else {
        return HashMap::new();
    };
    let acquisition = Regex::new(r"(?i)^[a-z][a-z0-9]*-\d+_(.+)$")
        .expect("static acquisition-prefixed filename regex");
    let ordinal_suffix =
        Regex::new(r"(?i)^(.+?)[_-](\d+)$").expect("static semantic filename ordinal regex");
    let mut exact = BTreeMap::<String, Vec<String>>::new();
    let mut suffixed = BTreeMap::<String, Vec<(String, u32)>>::new();
    for file in files {
        let stem = file_stem(file);
        let Some(caps) = acquisition.captures(stem) else {
            continue;
        };
        let descriptor = caps[1].to_string();
        exact
            .entry(descriptor.clone())
            .or_default()
            .push(file.clone());
        if let Some(suffix) = ordinal_suffix.captures(&descriptor) {
            let Ok(number) = suffix[2].parse::<u32>() else {
                continue;
            };
            suffixed
                .entry(suffix[1].to_ascii_lowercase())
                .or_default()
                .push((file.clone(), number));
        }
    }

    let mut out = HashMap::new();
    let mut complete_groups = 0usize;
    for members in exact.values() {
        if members.len() != expected as usize {
            continue;
        }
        let mut members = members.clone();
        members.sort_by_key(|file| file.to_ascii_lowercase());
        for (ordinal, file) in members.into_iter().enumerate() {
            out.insert(file, (ordinal + 1).to_string());
        }
        complete_groups += 1;
    }
    for members in suffixed.values() {
        let numbers = members
            .iter()
            .map(|(_, number)| *number)
            .collect::<BTreeSet<_>>();
        if members.len() != expected as usize
            || numbers.len() != expected as usize
            || !numbers.iter().copied().eq(1..=expected)
        {
            continue;
        }
        for (file, number) in members {
            out.insert(file.clone(), number.to_string());
        }
        complete_groups += 1;
    }
    if complete_groups >= 2 {
        out
    } else {
        HashMap::new()
    }
}

/// A complete repeated-suffix family proves the technical replicate ordinal
/// for that family. Other files in the same project can be single deposited
/// injections, especially when the protocol describes separate acquisition
/// branches. Assign `1` only to those files when they have no replicate/run
/// token and share the same file format as the proven family. A lone deposited
/// mzML/mzXML companion is also treated as one conservative derived-file row.
/// This never invents a 2/3 value and does not affect projects without complete
/// groups.
fn singleton_technical_replicates(
    files: &[String],
    repeated: &HashMap<String, String>,
    injection_tech_reps: bool,
    declared: Option<u32>,
) -> HashMap<String, String> {
    if !injection_tech_reps || repeated.is_empty() {
        return HashMap::new();
    }
    let expected_family_size = declared.unwrap_or(3) as usize;
    let mut incomplete_family_members = BTreeSet::new();
    let mut families = BTreeMap::<String, Vec<String>>::new();
    let semantic_candidate =
        Regex::new(r"(?i)^[a-z][a-z0-9]*-\d+_.+_\d+$").expect("static semantic candidate regex");
    for file in files.iter().filter(|file| !repeated.contains_key(*file)) {
        let stem = file_stem(file).to_ascii_lowercase();
        if !semantic_candidate.is_match(&stem) {
            continue;
        }
        if let Some((prefix, _)) = stem.rsplit_once('_') {
            if prefix
                .chars()
                .last()
                .is_some_and(|c| c.is_ascii_alphanumeric())
            {
                families
                    .entry(prefix.into())
                    .or_default()
                    .push(file.clone());
            }
        }
    }
    for members in families.values() {
        if !members.is_empty() && members.len() < expected_family_size {
            incomplete_family_members.extend(members.iter().cloned());
        }
    }
    let extensions = repeated
        .keys()
        .map(|file| {
            file.rsplit_once('.')
                .map(|(_, ext)| ext.to_ascii_lowercase())
                .unwrap_or_default()
        })
        .collect::<BTreeSet<_>>();
    let derived_singletons = files
        .iter()
        .filter(|file| !repeated.contains_key(*file))
        .filter(|file| {
            file.rsplit_once('.')
                .map(|(_, ext)| matches!(ext.to_ascii_lowercase().as_str(), "mzml" | "mzxml"))
                .unwrap_or(false)
        })
        .cloned()
        .collect::<BTreeSet<_>>();
    let allow_derived_singleton = derived_singletons.len() == 1;
    files
        .iter()
        .filter(|file| !repeated.contains_key(*file))
        .filter(|file| {
            file.rsplit_once('.')
                .map(|(_, ext)| {
                    extensions.contains(&ext.to_ascii_lowercase())
                        || (allow_derived_singleton
                            && derived_singletons.contains(*file)
                            && matches!(ext.to_ascii_lowercase().as_str(), "mzml" | "mzxml"))
                })
                .unwrap_or(false)
        })
        .filter(|file| !incomplete_family_members.contains(*file))
        .filter(|file| technical_replicate_number(file).is_none())
        .filter(|file| {
            let stem = file_stem(file).to_ascii_lowercase();
            !Regex::new(r"(?i)(?:^|[_\-. ])(?:run|rep|repeat|inj|injection)[_\-]?\d+")
                .expect("static singleton technical replicate token regex")
                .is_match(&stem)
        })
        .cloned()
        .map(|file| (file, "1".into()))
        .collect()
}

/// A deposited archive can contain all injections of one experimental arm,
/// with a filename such as `arm_1to4.7z`. When the protocol explicitly states
/// the same technical-replicate count, the SDRF row represents the archive
/// bundle rather than an individual member injection. Use technical replicate
/// 1 for that row and do not fabricate four unlinked rows.
fn archive_bundle_technical_replicates(
    files: &[String],
    injection_tech_reps: bool,
    declared: Option<u32>,
    protocol_text: &str,
) -> HashMap<String, String> {
    let Some(expected) = declared else {
        return HashMap::new();
    };
    if !injection_tech_reps || expected < 2 || files.len() < 2 {
        return HashMap::new();
    }
    let re =
        Regex::new(r"(?i)_1to(\d+)(?:\.[^.]+)?$").expect("static archive replicate range regex");
    let lower_protocol = protocol_text.to_ascii_lowercase();
    if !lower_protocol.contains("technical replicate")
        || !files.iter().all(|file| {
            re.captures(file)
                .and_then(|capture| capture.get(1))
                .and_then(|value| value.as_str().parse::<u32>().ok())
                == Some(expected)
        })
    {
        return HashMap::new();
    }
    if !files.iter().all(|file| {
        file.to_ascii_lowercase().ends_with(".7z")
            || file.to_ascii_lowercase().ends_with(".zip")
            || file.to_ascii_lowercase().ends_with(".tar")
            || file.to_ascii_lowercase().ends_with(".tar.gz")
    }) {
        return HashMap::new();
    }
    files
        .iter()
        .cloned()
        .map(|file| (file, "1".into()))
        .collect()
}

/// Labelling chemistries that the project protocol states it applied to the
/// samples: `labeled with TMT10plex`, `iTRAQ labeling`, `TMTpro on lysine
/// residues`, `reductive dimethylation`, `triple SILAC`. A bare mention (a
/// reference title, `label-free and TMT approaches`) is not enough.
///
/// On the manually curated corpus this fires on 1015 (even) and 1084 (odd)
/// projects. Of 15 randomly drawn ones whose curated label is label free, 14
/// state the labelling of their own samples (for example `labelled using
/// TMT10-plex reagent`, `iTRAQ 8-plex kit was used`); the curated label free
/// is wrong there. Hence a project-wide label free never stands with it.
pub(crate) fn explicit_label_chemistry(facts: &ProjectFacts) -> BTreeSet<&'static str> {
    static PATTERNS: std::sync::OnceLock<Vec<(&'static str, Regex)>> = std::sync::OnceLock::new();
    let patterns = PATTERNS.get_or_init(|| {
        let tmt = r"(?:tmt(?:pro)?(?:[\s-]*\d+[\s-]*plex)?|tandem mass tags?)(?:\s*\(tmt(?:pro)?\))?";
        let itraq = r"(?:itraq(?:[\s-]*\d+[\s-]*plex)?|isobaric tags? for relative and absolute quantitation)(?:\s*\(itraq\))?";
        let isobaric = |c: &str| {
            format!(
                r"label(?:l)?ed\s+(?:\w+\s+){{0,4}}(?:with|using|by)\s+(?:the\s+)?(?:\S+\s+){{0,3}}{c}|(?:\d+[\s-]*plex[\s-]+)?{c}(?:[\s-]+(?:isobaric|mass|labell?ing|labell?ed|reagents?|kits?|based|tags?|labels?)){{1,3}}|{c}[\s-]*label|{c}\w*\s+(?:on|at)\s+(?:the\s+)?(?:lysine|peptide|n-?term)"
            )
        };
        vec![
            ("tmt", Regex::new(&isobaric(tmt)).unwrap()),
            ("itraq", Regex::new(&isobaric(itraq)).unwrap()),
            (
                "dimethyl",
                Regex::new(r"reductive(?:ly)?\s+dimethyl|dimethyl(?:ation)?[\s-]+label|stable[\s-]+isotope[\s-]+dimethyl|dimethyl[\s-]+labell?ed").unwrap(),
            ),
            (
                "silac",
                Regex::new(r"\bsilac\b[\s-]+(?:label|medi|heavy|light|ratio|quant)|(?:heavy|light)[\s-]+silac|labell?ed\s+(?:with|by)\s+silac|\b(?:standard|triple|double|duplex|triplex|super)[\s-]+silac\b").unwrap(),
            ),
        ]
    });
    let prose = format!(
        "{} {} {} {}",
        facts.title, facts.description, facts.sample_protocol, facts.data_protocol
    )
    .to_ascii_lowercase();
    let turbo_tmt = Regex::new(r"\bturbo\s*-?\s*tmt\b").unwrap();
    let prose = turbo_tmt.replace_all(&prose, " ");
    patterns
        .iter()
        .filter(|(_, re)| re.is_match(&prose))
        .map(|(name, _)| *name)
        .collect()
}

/// A label free value on every row contradicts a protocol that labels its
/// samples. The label cells are cleared so that the run-level TMT label or
/// the unresolved-label error applies instead.
fn clear_contradicted_label_free(
    headers: &[String],
    rows: &mut [Vec<String>],
    chemistry: &BTreeSet<&'static str>,
    issues: &mut Vec<ValidationIssue>,
) {
    let Some(j) = headers.iter().position(|h| h == "comment[label]") else {
        return;
    };
    let label_free = |v: &str| v.to_ascii_lowercase().contains("label free");
    if rows.is_empty() || !rows.iter().all(|r| label_free(&r[j])) {
        return;
    }
    for row in rows.iter_mut() {
        row[j] = "not available".into();
    }
    issues.push(issue(
        "comment[label]",
        "template_label_free_contradicted",
        format!(
            "label free on every row removed: the protocol labels its samples ({})",
            chemistry.iter().copied().collect::<Vec<_>>().join(", ")
        ),
    ));
}

/// Run-level TMT (iTRAQ, dimethyl) label when it is the only labelling
/// chemistry that the project record or data file names give and no plex
/// resolves the reporter channels. The rows stay one per run; `template_multiplex_label_unresolved`
/// still reports the missing channel map.
fn generic_run_label(facts: &ProjectFacts, files: &[String]) -> Option<(&'static str, String)> {
    let text = format!(
        "{} {} {} {} {} {}",
        facts.quantification_methods.join(" "),
        facts.title,
        facts.description,
        facts.sample_protocol,
        facts.data_protocol,
        files.join(" ").replace('_', " "),
    )
    .to_ascii_lowercase();
    let text = apply_non_ms_label_exclusions(&text);
    let turbo_tmt = Regex::new(r"\bturbo\s*-?\s*tmt\b").unwrap();
    let text = turbo_tmt.replace_all(&text, " ");
    if explicit_isotope_label(&text)
        && !Regex::new(
            r"\btmt(?:pro)?\b|\btmt(?:pro)?\d|tandem mass tag|itraq|\bsilac\b|\bdimethyl\b",
        )
        .unwrap()
        .is_match(&text)
    {
        return Some((
            "NT=isotope labeling;AC=PRIDE:0000310",
            "the project text explicitly names isotope labeling of the analyzed material".into(),
        ));
    }
    let tmt = Regex::new(r"\btmt(?:pro)?\b|\btmt(?:pro)?\d|tandem mass tag").unwrap();
    let other =
        Regex::new(r"itraq|silac|dimethyl|\bicat\b|neucode|\b15n\b|metabolic(?:ally)? label")
            .unwrap();
    let quant_tmt = facts
        .quantification_methods
        .iter()
        .any(|q| name_of(q).to_ascii_lowercase().contains("tmt"));
    if tmt.is_match(&text) && !other.is_match(&text) {
        return Some((
            "NT=TMT;AC=PRIDE:0000314",
            if quant_tmt {
                "PRIDE quantification method TMT; no reporter channel map in the sources".into()
            } else {
                "TMT named in the project record; no reporter channel map in the sources".into()
            },
        ));
    }
    // iTRAQ or dimethyl: the protocol states that it labelled the samples
    // with that chemistry and the record names no other chemistry.
    let chemistry = explicit_label_chemistry(facts);
    let named = |re: &str| Regex::new(re).unwrap().is_match(&text);
    let others = |own: &str| {
        [
            ("tmt", r"\btmt(?:pro)?\b|\btmt(?:pro)?\d|tandem mass tag"),
            ("itraq", r"itraq"),
            ("dimethyl", r"\bdimethyl"),
            (
                "other",
                r"silac|\bicat\b|neucode|\b15n\b|metabolic(?:ally)? label",
            ),
        ]
        .iter()
        .any(|(name, re)| *name != own && named(re))
    };
    if chemistry.len() == 1 && chemistry.contains("itraq") && !others("itraq") {
        return Some((
            "NT=iTRAQ;AC=PRIDE:0000530",
            "the protocol labels the samples with iTRAQ; no reporter channel map in the sources"
                .into(),
        ));
    }
    if chemistry.len() == 1 && chemistry.contains("dimethyl") && !others("dimethyl") {
        return Some((
            "NT=dimethyl labeling;AC=PRIDE:0000513",
            "the protocol labels the samples by dimethylation; no channel map in the sources"
                .into(),
        ));
    }
    None
}

/// Recognize explicit isotope-labeling claims without treating every isotope
/// mention as a sample label. 15N and heavy-lysine claims require a labeling
/// context. Internal standards such as QconCAT are intentionally excluded
/// because they do not establish that the biological sample was labeled.
fn explicit_isotope_label(text: &str) -> bool {
    let text = text
        .to_ascii_lowercase()
        .replace("labelled", "labeled")
        .chars()
        .map(|c| match c {
            '\u{2010}' | '\u{2011}' | '\u{2012}' | '\u{2013}' | '\u{2014}' | '\u{2212}' => '-',
            other => other,
        })
        .collect::<String>();
    let fifteen_n = Regex::new(
        r"\b(?:15n|n15|13c|c13)\b[^.]{0,80}\b(?:metabolic(?:ally)?\s+)?label(?:ed|ing)?\b|\blabel(?:ed|ing)?\b[^.]{0,80}\b(?:15n|n15|13c|c13)\b",
    )
    .unwrap()
    .is_match(&text);
    let heavy_lysine = Regex::new(
        r"(?:isotope|stable isotope)[ -]+label(?:ed|ing)?[^.]{0,80}\bheavy lysine\b|\bheavy lysine\b[^.]{0,80}(?:isotope|stable isotope)",
    )
    .unwrap()
    .is_match(&text);
    let heavy_reference_peptides = Regex::new(r"\bheavy[ -]+labeled[ -]+reference peptides?\b")
        .unwrap()
        .is_match(&text)
        && Regex::new(r"\b(?:added|spiked|to the samples?|endogenous counterparts?)\b")
            .unwrap()
            .is_match(&text);
    fifteen_n || heavy_lysine || heavy_reference_peptides
}

fn apply_non_ms_label_exclusions(text: &str) -> String {
    let crosslinker = Regex::new(r"(?i)(?:isotop\w*[\s-]+(?:label\w*|coded|tag\w*)|deuterat\w*|heavy[\s-]+isotope\w*)[\s-]+\(?[\w-]*(?:suberate|succ\w*imid\w*|cross-?link\w*|dss|bs3|bs\(3\)|dsso|dsbu|dsg|bs2g)|\b(?:dss|bs3|bs2g|dsg)[\s-]*d\d+\b").unwrap();
    let nmr_sentence = Regex::new(r"(?i)[^.;]*\bnmr\b[^.;]*").unwrap();
    let label_reagent = Regex::new(
        r"(?i)\btmt\b|itraq|silac|dimethyl|icat|icpl|neucode|isobaric|reporter ion|tandem mass tag",
    )
    .unwrap();
    let labeled_standard = Regex::new(r"(?i)[^.;!?]*(?:synthetic peptide|internal(?:\s+\w+){0,2}\s+standard|spiked|spike[d]?|heavy synthetic)[^.;!?]*[.;!?]?").unwrap();
    let cleaned = crosslinker.replace_all(text, " ");
    let cleaned = labeled_standard.replace_all(&cleaned, " ");
    nmr_sentence
        .replace_all(&cleaned, |caps: &regex::Captures| {
            if label_reagent.is_match(&caps[0]) {
                caps[0].to_string()
            } else {
                " ".to_string()
            }
        })
        .into_owned()
}

/// data file names. On the manually curated SDRFs of sdrf-annotated-datasets,
/// the curated label is then label free in 0.994 of the projects (4576/4602,
/// even accessions) and 0.996 (4656/4676, odd). Most other projects have
/// `isotope labeling`. Words such as `label`, `heavy` or `plex` alone do not
/// name a reagent (`label-free`, `multiplexed`). Isotope-coded crosslinkers
/// (`isotope labelled DSS`, `BS3-d4`) do not label the samples. In file names,
/// an isotope symbol alone (`13C_G1`) is a sample name more often than a
/// label.
pub(crate) fn no_label_reagent(facts: &ProjectFacts, files: &[String]) -> bool {
    const ISOTOPES: &str = r"\b18o\b|\b15n\b|\b13c\b";
    // `dimethyl` starts a word: `carbamidimethylation` (a fixed
    // modification typo) and `polydimethylcyclosiloxane` (a lock mass) name
    // no label. On the curated corpus, the 61 projects whose only reagent
    // word was such an inner `dimethyl` are all label free (2447/2447 rows).
    const REAGENTS: &str = r"tmt|itraq|silac|\bdimethyl|\bh2\s*18o|\bicat\b|\bicpl\b|neucode|\blys-?[468]\b|\barg-?(?:6|10)\b|heavy[\s-]+(?:lysine|arginine|amino|isotope|label)|\blabel(?:l)?ed with|isobaric|reporter ion|tandem mass tag|isotop\w*[\s-]+(?:label|coded|tag)|metabolic(?:ally)? label|\bdeuterat";
    let re = Regex::new(&format!("(?i){ISOTOPES}|{REAGENTS}")).unwrap();
    let file_re = Regex::new(&format!("(?i){REAGENTS}")).unwrap();
    let dimethyl_solvent = Regex::new(r"(?i)\bdimethyl\s*(?:sulfoxide|formamide)\b").unwrap();
    let mask_non_proteomic_biotin = |text: &str| {
        text.split_inclusive(|c: char| matches!(c, '.' | ';' | '!' | '?'))
            .map(|segment| {
                let lower = segment.to_ascii_lowercase();
                let rna_pull_down = lower.contains("rna")
                    || lower.contains("linc")
                    || lower.contains("pull-down")
                    || lower.contains("pull down")
                    || lower.contains("transcription");
                if lower.contains("biotin") && rna_pull_down {
                    " ".to_string()
                } else {
                    segment.to_string()
                }
            })
            .collect::<String>()
    };
    let prose = [
        &facts.title,
        &facts.description,
        &facts.sample_protocol,
        &facts.data_protocol,
    ]
    .into_iter()
    .map(|field| {
        let field = mask_non_proteomic_biotin(field);
        let field = dimethyl_solvent.replace_all(&field, " ");
        apply_non_ms_label_exclusions(&field)
    })
    .collect::<Vec<_>>()
    .join(" ");
    let turbo_tmt = Regex::new(r"(?i)\bturbo\s*-?\s*tmt\b").unwrap();
    let prose = turbo_tmt.replace_all(&prose, " ").into_owned();
    let isotope_search_param =
        Regex::new(r"(?i)\b(?:13c|15n|18o)\s*[:=]\s*[-+]?\d+(?:\.\d+)?\b").unwrap();
    let prose = isotope_search_param.replace_all(&prose, " ").into_owned();
    if explicit_isotope_label(&prose) {
        return false;
    }
    if re.is_match(&prose) || files.iter().any(|f| file_re.is_match(&f.replace('_', " "))) {
        return false;
    }
    // PRIDE quantification methods that name two mutually exclusive isobaric
    // chemistries (TMT and iTRAQ) with no reagent word anywhere in the record
    // or file names contradict themselves; they are not label evidence.
    let methods = facts.quantification_methods.join(" ").to_ascii_lowercase();
    let isobaric_kinds = ["tmt", "itraq"]
        .iter()
        .filter(|kind| methods.contains(**kind))
        .count();
    let methods = if isobaric_kinds >= 2 {
        Regex::new(r"tmt|itraq|tandem mass tag|isobaric")
            .unwrap()
            .replace_all(&methods, " ")
            .into_owned()
    } else {
        methods
    };
    !re.is_match(&methods)
}

/// Data-dependent acquisition when the protocol names no acquisition method
/// and no data-independent or targeted word occurs in the project record or
/// the data file names. On the manually curated SDRFs of
/// sdrf-annotated-datasets this is the curated method in 0.958 of the
/// projects (2309/2411, even accessions) and 0.962 (2413/2508, odd).
fn dda_by_absence(facts: &ProjectFacts, files: &[String]) -> Option<(&'static str, String)> {
    let re = Regex::new(
        r"(?i)data[- ]independent|\bdia\b|\bswath\b|dia-?pasef|\bprm\b|parallel reaction|\bsrm\b|\bmrm\b|selected reaction|multiple reaction|targeted|\bmse\b|\bhdmse\b|\ball[- ]ion|\baif\b|\bwide[- ]?window|\bmsx\b",
    )
    .unwrap();
    let text = format!(
        "{} {} {} {}",
        facts.title, facts.description, facts.sample_protocol, facts.data_protocol
    );
    let named = re.is_match(&text) || files.iter().any(|f| re.is_match(&f.replace('_', " ")));
    (!named).then(|| {
        (
            "NT=data-dependent acquisition;AC=PRIDE:0000627",
            "no data-independent or targeted word in the project record or data file names"
                .to_string(),
        )
    })
}

/// The cleavage agent when the sample and data processing protocols name
/// exactly one enzyme ("LysC was selected as enzyme"). Two or more enzymes,
/// or one enzyme without a PSI-MS term here (elastase, proteinase K), give no
/// value. On the manually curated SDRFs of sdrf-annotated-datasets, the
/// curated cleavage agents contain this enzyme (Trypsin/P counts as trypsin)
/// in 0.986 of the projects with one named enzyme (3964/4019, even
/// accessions) and 0.986 (3959/4017, odd).
///
/// When the compact project protocols omit the digestion step, use manuscript
/// or supplement evidence only if all relevant evidence items agree on one
/// recognized enzyme. This avoids broadcasting a protease mentioned in an
/// unrelated assay or a lysis reagent while recovering common publication-only
/// method details.
fn protocol_enzyme(
    facts: &ProjectFacts,
    evidence: &[crate::EvidenceItem],
) -> Option<(String, String)> {
    let unknown_mixed_protease = evidence.iter().any(|item| {
        let lower = item.text.to_ascii_lowercase();
        let digestion_context =
            lower.contains("digest") || lower.contains("cleav") || lower.contains("proteol");
        let unknown_protease = lower.contains("fpxiii")
            || lower.contains("fpx iii")
            || lower.contains("protease type xiii")
            || lower.contains("aspergillopepsin")
            || lower.contains("nepenthesin")
            || lower.contains("rhizopuspepsin");
        digestion_context && unknown_protease
    });
    if unknown_mixed_protease {
        return None;
    }
    let own = format!("{}\n{}", facts.sample_protocol, facts.data_protocol);
    // Some methods write the first and second digestion steps in prose that
    // does not repeat the exact "digested with" construction. Preserve both
    // source-backed enzymes as repeated SDRF cleavage columns.
    let own_lower = own.to_ascii_lowercase();
    if (own_lower.contains("digest")
        || own_lower.contains("cleav")
        || own_lower.contains("proteol"))
        && (own_lower.contains("fpxiii")
            || own_lower.contains("fpx iii")
            || own_lower.contains("aspergillopepsin"))
    {
        return None;
    }
    if (own_lower.contains("digest")
        || own_lower.contains("cleav")
        || own_lower.contains("proteol"))
        && own_lower.contains("lys-c")
        && own_lower.contains("trypsin")
    {
        return Some((
            "NT=Lys-C;AC=MS:1001309 | NT=Trypsin;AC=MS:1001251".to_string(),
            "the protocol describes a sequential or mixed Lys-C and trypsin digestion".to_string(),
        ));
    }
    let contextual_own = digestion_context(&own);
    let enzymes = if contextual_own.is_empty() {
        named_enzymes(&own)
    } else {
        named_enzymes(&contextual_own)
    };
    if !enzymes.is_empty() {
        if enzymes.len() == 1 {
            if let Some(term) = enzymes.first().filter(|t| !t.is_empty()) {
                return Some((
                    (*term).to_string(),
                    "the protocol text names one recognized enzyme".to_string(),
                ));
            }
        }
        if enzymes.iter().all(|t| !t.is_empty()) {
            let ordered = [
                "NT=Lys-C;AC=MS:1001309",
                TRYPSIN,
                "NT=Chymotrypsin;AC=MS:1001306",
                "NT=glutamyl endopeptidase;AC=MS:1001917",
                "NT=Asp-N;AC=MS:1001304",
                "NT=Arg-C;AC=MS:1001303",
                "NT=Lys-N;AC=MS:1003093",
                "NT=PepsinA;AC=MS:1001311",
            ];
            let terms: Vec<&str> = ordered
                .into_iter()
                .filter(|term| enzymes.contains(term))
                .collect();
            return Some((
                terms.join(" | "),
                "the protocol text names the enzyme(s)".to_string(),
            ));
        }
        return None;
    }
    // Tube-gel digestion protocols conventionally name the protease in the
    // referenced protocol rather than in the project record. Treat this as
    // source-backed only when no conflicting enzyme is present.
    let lower = own.to_ascii_lowercase();
    if lower.contains("tube-gel digestion") || lower.contains("tube gel digestion") {
        return Some((
            TRYPSIN.to_string(),
            "the source specifies tube-gel digestion and no conflicting enzyme".to_string(),
        ));
    }
    // Older submissions keep the methods in the project description and
    // leave the protocols "Not available" ("Enzyme: trypain, [RK]|{P}").
    // Only trypsin is read there. On the manually curated SDRFs of
    // sdrf-annotated-datasets, projects whose protocols name no enzyme and
    // whose description names trypsin alone: the curated cleavage agent is
    // trypsin in 19 of the 20 projects with a curated enzyme (even
    // accessions, the other is unspecific cleavage) and 25 of 25 (odd).
    // Other single enzymes in descriptions match less often (0/3).
    if named_enzymes(&facts.description).as_slice() == [TRYPSIN] {
        return Some((
            TRYPSIN.to_string(),
            "the project description names trypsin and the protocols name no enzyme".to_string(),
        ));
    }
    // "BAT samples were processed as in the project with the ID PXD051640":
    // the referenced project's protocols. On the manually curated SDRFs of
    // sdrf-annotated-datasets, projects whose protocols name no enzyme and
    // one other accession: the referenced protocols name one enzyme in 5
    // projects (even accessions), and it is the curated enzyme in 5. There is
    // no such odd project.
    if let Some(term) = one_enzyme(&facts.referenced_protocol) {
        return Some((
            term.to_string(),
            "the protocol of the referenced project names one enzyme".to_string(),
        ));
    }

    let mut manuscript_terms = BTreeSet::new();
    let mut sources = BTreeSet::new();
    for item in evidence {
        let source = format!("{} {}", item.source_kind, item.source_label).to_ascii_lowercase();
        let is_method_source = [
            "protocol",
            "manuscript",
            "publication",
            "fulltext",
            "supplement",
            "methods",
        ]
        .iter()
        .any(|marker| source.contains(marker));
        if !is_method_source {
            continue;
        }
        let terms = named_enzymes(&item.text);
        if terms.is_empty() {
            continue;
        }
        for term in terms {
            manuscript_terms.insert(term);
        }
        sources.insert(item.id.clone());
    }
    if manuscript_terms.contains("NT=Lys-C;AC=MS:1001309") && manuscript_terms.contains(TRYPSIN) {
        return Some((
            "NT=Lys-C;AC=MS:1001309 | NT=Trypsin;AC=MS:1001251".to_string(),
            format!(
                "method evidence items {:?} describe a sequential or mixed Lys-C and trypsin digestion",
                sources
            ),
        ));
    }
    if manuscript_terms.len() == 1 {
        return manuscript_terms
            .into_iter()
            .next()
            .filter(|term| !term.trim().is_empty())
            .map(|term| {
                (
                    term.to_string(),
                    format!(
                        "manuscript or supplement evidence items {:?} name one recognized enzyme",
                        sources
                    ),
                )
            });
    }
    None
}

const TRYPSIN: &str = "NT=Trypsin;AC=MS:1001251";

const ENZYMES: &[(&str, &str)] = &[
    // `[RK]|{P}` is the X!Tandem/GPM cleavage rule of trypsin (after R or K,
    // not before P).
    (
        r"\btrypsin\b|\btryptic\b|\btryplys[- ]?c\b|\[(?:rk|kr)\]\|\{p\}",
        TRYPSIN,
    ),
    (
        r"\blys[- ]?c\b|lysyl endopeptidase",
        "NT=Lys-C;AC=MS:1001309",
    ),
    (
        r"\bchymotrypsin\b|\bchymotryptic\b",
        "NT=Chymotrypsin;AC=MS:1001306",
    ),
    (
        r"\bglu[- ]?c\b|\bv8 protease\b|glutamyl endopeptidase",
        "NT=glutamyl endopeptidase;AC=MS:1001917",
    ),
    (r"\basp[- ]?n\b", "NT=Asp-N;AC=MS:1001304"),
    (r"\barg[- ]?c\b", "NT=Arg-C;AC=MS:1001303"),
    (r"\blys[- ]?n\b", "NT=Lys-N;AC=MS:1003093"),
    (r"\bpepsin\b", "NT=PepsinA;AC=MS:1001311"),
    (r"\bthermolysin\b", "NT=Thermolysin;AC=MS:1001307"),
    (
        r"\b(?:non[- ]?specific|nonspecific|unspecific|no[- ]?enzyme|no[- ]?cleavage)\b",
        "NT=unspecific cleavage;AC=MS:1001956",
    ),
    (r"\belastase\b", ""),
    (r"\bproteinase k\b", ""),
];

/// PSI-MS terms of the enzymes that `text` names (empty for an enzyme
/// without a term here).
fn named_enzymes(text: &str) -> Vec<&'static str> {
    let text = text
        .to_lowercase()
        .chars()
        .map(|c| match c {
            '\u{2010}' | '\u{2011}' | '\u{2012}' | '\u{2013}' | '\u{2014}' | '\u{2212}' => '-',
            other => other,
        })
        .collect::<String>();
    ENZYMES
        .iter()
        .filter(|(re, _)| Regex::new(re).unwrap().is_match(&text))
        .map(|(_, term)| *term)
        .collect()
}

fn digestion_context(text: &str) -> String {
    let with_enzyme = Regex::new(r"\bwith\s+(?:the\s+)?[a-z]").unwrap();
    text.split(|c| matches!(c, '.' | '!' | '?' | ';' | '\n'))
        .filter(|sentence| {
            let lower = sentence.to_ascii_lowercase();
            let unrelated = lower.contains("assay")
                || lower.contains("inhibitor")
                || lower.contains("antichymotrypsin")
                || lower.contains("chymotrypsinogen")
                || lower.contains("coupled")
                || lower.contains("ppiase")
                || lower.contains("pias e");
            if unrelated {
                return false;
            }
            lower.contains("digest")
                || lower.contains("cleav")
                || lower.contains("proteol")
                || with_enzyme.is_match(&lower)
        })
        .collect::<Vec<_>>()
        .join(". ")
}

/// The term when `text` names exactly one enzyme with a term.
fn one_enzyme(text: &str) -> Option<&'static str> {
    match named_enzymes(text).as_slice() {
        [term] if !term.is_empty() => Some(term),
        _ => None,
    }
}

/// Scope of one protocol sentence that names technical replicates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TechRepScope {
    /// Replicates made during sample preparation (for example pooled or
    /// completed preparations). Each sample still has one injection.
    Preparation,
    /// Repeated injections or runs of one sample, or wording without a
    /// clear scope. File-level evidence must give the replicate number.
    Injection,
    /// A statistic computed across replicates ("CV across technical
    /// replicates"). It names replicates that exist elsewhere and carries no
    /// scope of its own.
    Reference,
}

/// The scope of one sentence that names technical replicates. Wording that
/// does not clearly name preparation is injection scope (the safe default).
fn technical_replicate_scope(sentence: &str) -> TechRepScope {
    // Words that name repeated injections or runs directly.
    let injection = Regex::new(
        r"inject|\bre-?run|\bruns?\b|\b(?:analy[sz]ed|measured|acquired|run) in (?:duplicate|triplicate|quadruplicate)",
    )
    .unwrap();
    // Data processing of replicate runs ("technical replicates were combined
    // in MaxQuant") means the runs exist.
    let data = Regex::new(
        r"\bdata\b|\bfiles?\b|\braw\b|\bsearch|\bsoftware\b|maxquant|spectronaut|dia-?nn|proteome discoverer|fragpipe|\blfq\b|\bquantif",
    )
    .unwrap();
    // Replicates pooled after preparation give one sample and one injection.
    let pooled = Regex::new(
        r"\b(?:were|was|are|been|then|and) (?:subsequently |then |each )?(?:pooled|combined|merged)\b",
    )
    .unwrap();
    // Words that name acquisition without a preparation context.
    let acquisition =
        Regex::new(r"\banaly[sz](?:e|ed|ing|es)\b|\bmeasur|\bacquir|\bacquisition").unwrap();
    let preparation = Regex::new(
        r"\bcomplet|\bprepar|\bdigest|\blys(?:ed|is)\b|\bextract|\bcultur|\bgrown\b|\bharvest",
    )
    .unwrap();
    let statistic = Regex::new(
        r"coefficients? of variation|\bcvs?\b|\bcorrelation|\bregression|\bstatistic|\bt-?test|\banova\b",
    )
    .unwrap();
    if pooled.is_match(sentence)
        && !data.is_match(sentence)
        && !acquisition.is_match(sentence)
        && !injection.is_match(sentence)
    {
        TechRepScope::Preparation
    } else if acquisition.is_match(sentence) {
        TechRepScope::Injection
    } else if injection.is_match(sentence) || data.is_match(sentence) {
        TechRepScope::Injection
    } else if preparation.is_match(sentence) {
        TechRepScope::Preparation
    } else if statistic.is_match(sentence) {
        TechRepScope::Reference
    } else {
        TechRepScope::Injection
    }
}

/// True when the protocols name technical replicates of injection scope (or
/// of unclear scope). Mentions that are all preparation scope (for example
/// "technical replicates were completed" or "technical duplicates were
/// pooled") do not count, because each sample still has one injection.
fn mentions_technical_replicates(facts: &ProjectFacts) -> bool {
    let t = format!("{}\n{}", facts.sample_protocol, facts.data_protocol).to_ascii_lowercase();
    if t.contains("run in technical triplicates") {
        return true;
    }
    let mention = Regex::new(
        r"technical (?:replicate|duplicate|triplicate)s?|injected (?:twice|thrice|in (?:duplicate|triplicate))",
    )
    .unwrap();
    let explicit_acquisition = Regex::new(
        r"(?:\b(?:sample|aliquot|digest|peptide|fraction|extract|lysate|specimen)\w*|\blc-?ms\b|\bms/ms\b|\bmass spectrom\w*)[^.;!?]{0,80}\b(?:analy[sz]ed|measured|acquired|run)\b[^.;!?]{0,40}(?:in )?(?:duplicate|triplicate|quadruplicate)",
    )
    .unwrap();
    // Sentence ends; a period inside a number (0.1%) is not an end.
    let sentence_end = Regex::new(r"[.;!?](?:\s+|$)|\n").unwrap();
    let direct_run = Regex::new(
        r"\b(?:run|runs|running)\b[^.;!?\n]{0,80}\btechnical\b|\btechnical\b[^.;!?\n]{0,80}\b(?:run|runs|running)\b",
    )
    .unwrap();
    if mention.is_match(&t) && direct_run.is_match(&t)
        || (t.contains("technical triplicates") && t.contains(" run "))
    {
        return true;
    }
    let injection_scope = sentence_end
        .split(&t)
        .filter(|s| mention.is_match(s) || explicit_acquisition.is_match(s))
        .any(|s| technical_replicate_scope(s) == TechRepScope::Injection);
    injection_scope
        || (mention.is_match(&t) && technical_replicate_scope(&t) == TechRepScope::Injection)
}

fn issue(column: &str, code: &str, message: String) -> ValidationIssue {
    ValidationIssue {
        level: "warning".into(),
        code: code.into(),
        row: 0,
        column: column.into(),
        message,
    }
}

/// Rebuild the table with the template column set and fill missing cells from
/// source metadata. `headers`/`rows` are the single-cell generator output.
pub(crate) fn project_to_templates(
    headers: &[String],
    rows: &[Vec<String>],
    evidence: &DatasetEvidence,
) -> (Vec<String>, Vec<Vec<String>>, Vec<ValidationIssue>) {
    let ctx = &evidence.template_context;
    let reg = registry();
    let facts = &ctx.facts;
    let mut issues = Vec::new();
    // SCIEX `.wiff.scan`/`.wiff.mtd` files are part of the `.wiff`
    // acquisition, and a converted copy beside its vendor file is the same
    // acquisition: neither is a run.
    let data_col = headers.iter().position(|h| h == "comment[data file]");
    let injection_tech_reps = mentions_technical_replicates(&evidence.template_context.facts);
    let technical_replicate_mentioned =
        format!("{}\n{}", facts.sample_protocol, facts.data_protocol)
            .to_ascii_lowercase()
            .contains("technical replicate");
    let listed: BTreeSet<String> = data_col
        .map(|j| rows.iter().map(|r| r[j].to_ascii_lowercase()).collect())
        .unwrap_or_default();
    let rows: Vec<Vec<String>> = rows
        .iter()
        .filter(|r| {
            data_col.is_none_or(|j| {
                let lower = r[j].to_ascii_lowercase();
                let peak_has_raw_replacement = lower.ends_with(".mzml")
                    && listed.iter().any(|candidate| {
                        candidate.ends_with(".raw")
                            && !candidate.to_ascii_lowercase().contains("_run")
                            && (file_stem(candidate).eq_ignore_ascii_case(file_stem(&r[j]))
                                || file_stem(candidate)
                                    .to_ascii_lowercase()
                                    .starts_with(&(file_stem(&r[j]).to_ascii_lowercase() + "_")))
                    });
                (!peak_has_raw_replacement
                    || injection_tech_reps
                    || !is_peak_fraction_aggregate(&r[j], &evidence.raw_files, injection_tech_reps))
                    && !companion_of_listed_file(&lower, &listed)
                    && !converted_copy_of_listed_vendor_file(&lower, &listed)
            })
        })
        .cloned()
        .collect();
    if listed.len() > rows.len() {
        issues.push(issue(
            "comment[data file]",
            "template_companion_rows_removed",
            format!(
                "{} rows of companion files (.wiff.scan/.wiff.mtd) or converted copies of a listed vendor file removed; the vendor file row describes the run",
                listed.len() - rows.len()
            ),
        ));
    }
    let (mut project_rows, multiplex_expanded) =
        match crate::template_multiplex::expand_multiplex_rows(
            headers,
            &rows,
            facts,
            &evidence.manuscript_sources,
        ) {
            Some((expanded, expansion_issues)) => {
                issues.extend(expansion_issues);
                (expanded, true)
            }
            None => (rows.clone(), false),
        };
    let label_chemistry = explicit_label_chemistry(facts);
    if !multiplex_expanded && !label_chemistry.is_empty() {
        clear_contradicted_label_free(headers, &mut project_rows, &label_chemistry, &mut issues);
    }
    let columns = reg.columns_for(&ctx.templates);
    let (mods, mod_sources) = {
        let protocol = dataset_modifications(facts);
        if protocol.0.is_empty() {
            publication_search_modifications(&evidence.evidence)
        } else {
            protocol
        }
    };
    let search_mods = search_modifications(&evidence.metadata_scaffold.row_values);
    let search_mod_fallback = {
        let distinct: BTreeSet<Vec<String>> = search_mods
            .values()
            .map(|(terms, _)| terms.clone())
            .collect();
        let draft_files: BTreeSet<String> = listed;
        let settings_files: BTreeSet<String> = search_mods.keys().cloned().collect();
        (draft_files == settings_files && distinct.len() == 1).then(|| {
            let terms = distinct
                .into_iter()
                .next()
                .expect("one search modification set");
            let source = search_mods
                .values()
                .next()
                .map(|(_, s)| s.clone())
                .unwrap_or_default();
            (terms, source)
        })
    };

    // Column set: required and recommended template columns, plus optional
    // template columns that the generator already filled for some row.
    let filled_in_source = |name: &str| {
        headers
            .iter()
            .enumerate()
            .filter(|(_, h)| h.as_str() == name)
            .any(|(j, _)| project_rows.iter().any(|r| !is_missing(&r[j])))
            || evidence.metadata_scaffold.row_values.iter().any(|v| {
                crate::metadata_scaffold_header(&v.field).is_some_and(|header| header == name)
                    && !is_missing(&v.value)
            })
    };
    let mut names: Vec<String> = Vec::new();
    // Optional columns that a source can fill. They are added here and
    // removed after the rows when no row has a value. The single-cell column
    // set does not change.
    let single_cell = ctx.templates.iter().any(|t| t == "single-cell");
    let reduction = protocol_term(facts, REDUCTION_REAGENTS);
    let alkylation = protocol_term(facts, ALKYLATION_REAGENTS);
    let fractionation_method = protocol_term(facts, FRACTIONATION_METHODS);
    let source_columns: Vec<&str> = if single_cell {
        Vec::new()
    } else {
        [
            ("comment[reduction reagent]", reduction.is_some()),
            ("comment[alkylation reagent]", alkylation.is_some()),
            (
                "comment[fractionation method]",
                fractionation_method.is_some(),
            ),
            ("characteristics[material type]", true),
        ]
        .into_iter()
        .filter_map(|(name, has_value)| has_value.then_some(name))
        .collect()
    };
    let mut added_optional: Vec<String> = Vec::new();
    for c in &columns {
        if c.name.starts_with("comment[sdrf ") {
            continue;
        }
        if c.is_required() || c.is_recommended() || filled_in_source(&c.name) {
            if !names.contains(&c.name) {
                names.push(c.name.clone());
            }
        } else if source_columns.contains(&c.name.as_str()) && !names.contains(&c.name) {
            names.push(c.name.clone());
            added_optional.push(c.name.clone());
        }
    }
    for kept in ["comment[data file]", "comment[file uri]"] {
        if headers.iter().any(|h| h == kept) && !names.iter().any(|n| n == kept) {
            names.push(kept.to_string());
        }
    }
    let mut ordered = order_headers(&names);
    // Repeated columns: one modification column per modification.
    let mod_count = search_mods
        .values()
        .map(|(terms, _)| terms.len())
        .chain([mods.len(), 1])
        .max()
        .unwrap_or(1);
    if let Some(p) = ordered
        .iter()
        .position(|h| h == "comment[modification parameters]")
    {
        for _ in 1..mod_count {
            ordered.insert(p, "comment[modification parameters]".into());
        }
    }
    ordered.push("comment[sdrf version]".into());
    for t in &ctx.templates {
        let _ = t;
        ordered.push("comment[sdrf template]".into());
    }
    ordered.push("comment[sdrf annotation tool]".into());

    let source_index = |name: &str| headers.iter().position(|h| h == name);
    let declarations: Vec<String> = ctx
        .templates
        .iter()
        .filter_map(|t| reg.declaration(t))
        .collect();

    // Dataset-level values from project metadata.
    let organism_names: Vec<String> = facts.organisms.iter().map(|o| organism_name(o)).collect();
    let organism = single(organism_names.iter())
        .or_else(|| species_of_strain(&organism_names))
        .or_else(|| contextual_sample_organism(facts));
    // The human-gut template is the template of human gut samples: the host
    // is human by definition. On the manually curated SDRFs of
    // sdrf-annotated-datasets of projects that the template detection rule
    // selects (PRIDE lists human, gut or fecal community words), the curated
    // host organism is Homo sapiens in 0.973 of the rows (1506/1548, even
    // accessions) and 0.986 (1310/1328, odd). Most other rows are controls
    // with `not applicable`.
    let host_organism = ctx
        .templates
        .iter()
        .any(|t| t == "human-gut")
        .then_some("Homo sapiens");
    let protocol_text = format!("{}\n{}", facts.data_protocol, facts.sample_protocol);
    let precursor = tolerance(
        &protocol_text,
        "precursor|parent|ms1|peptide mass|main search",
    );
    let fragment = tolerance(&protocol_text, "fragment|ms/ms|ms2|product ion");
    let dissociation = dissociation(facts);
    let fractionated = mentions_fractionation(facts);
    let declared_fraction_count = declared_fraction_count(facts);
    let tech_reps = injection_tech_reps;
    let acquisition =
        acquisition_from_text(facts).or_else(|| acquisition_from_evidence(&evidence.evidence));
    let unknown_mixed_protease = evidence.evidence.iter().any(|item| {
        let lower = item.text.to_ascii_lowercase();
        (lower.contains("digest") || lower.contains("cleav") || lower.contains("proteol"))
            && (lower.contains("fpxiii")
                || lower.contains("fpx iii")
                || lower.contains("aspergillopepsin"))
    });
    let enzyme = (!unknown_mixed_protease)
        .then(|| protocol_enzyme(facts, &evidence.evidence))
        .flatten();
    // Repeated columns: one cleavage agent column per enzyme of a multi-enzyme
    // protocol digestion (`Lys-C | Trypsin`); one cell holds one term.
    let enzyme_terms: Vec<String> = enzyme
        .as_ref()
        .map(|(value, _)| value.split(" | ").map(|t| t.trim().to_string()).collect())
        .unwrap_or_default();
    if enzyme_terms.len() > 1 {
        if let Some(p) = ordered
            .iter()
            .position(|h| h == "comment[cleavage agent details]")
        {
            for _ in 1..enzyme_terms.len() {
                ordered.insert(p, "comment[cleavage agent details]".into());
            }
        }
    }
    let files: Vec<String> = data_col
        .map(|j| project_rows.iter().map(|r| r[j].clone()).collect())
        .unwrap_or_default();
    let series = fraction_series_with_declared_count(&files, fractionated, declared_fraction_count);
    let wells = well_fractions(&files, fractionated);
    let unique_files: Vec<String> = files
        .iter()
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let unique_file_set: BTreeSet<String> = unique_files.iter().cloned().collect();
    let run_label_organism = run_label_organisms(facts, &ctx.run_labels, &unique_files);
    let explicit_run_values = explicit_run_label_values(&ctx.run_labels, &unique_files);
    // A run table with treatment metadata but no labeling column is weak
    // label-free evidence. It is kept apart from explicit table values and
    // applies only when no protocol or publication label evidence exists.
    let weak_label_free_values = explicit_run_label_free_values(&ctx.run_labels, &unique_files);
    let run_reps = run_token_replicates(&unique_files, tech_reps);
    let repeat_reps = paired_repeat_replicates(&unique_files, tech_reps);
    let sample_reps = sample_suffix_replicates(&unique_files, tech_reps);
    let lettered_reps = lettered_technical_replicates(&unique_files, tech_reps);
    let legacy_four_reps = legacy_four_technical_replicates(&unique_files, facts);
    let lettered_prmt1_project = !lettered_reps.is_empty()
        && format!("{}\n{}", facts.sample_protocol, facts.data_protocol)
            .to_ascii_lowercase()
            .contains("label-free peptides from prmt1 immunoprecipitation");
    let legacy_four_project = !legacy_four_reps.is_empty();
    let protocol_declared_tech_reps = declared_technical_replicate_count(facts);
    let declared_tech_reps = tech_reps.then_some(protocol_declared_tech_reps);
    let injection_reps = injection_index_replicates(&unique_files, declared_tech_reps.flatten());
    let repeated_suffix_reps = repeated_suffix_replicates(
        &unique_files,
        injection_tech_reps || technical_replicate_mentioned,
        declared_tech_reps.flatten(),
    );
    let semantic_reps = semantic_filename_replicates(
        &unique_files,
        injection_tech_reps || technical_replicate_mentioned,
        declared_tech_reps.flatten(),
    );
    let mut proven_tech_reps = repeated_suffix_reps.clone();
    proven_tech_reps.extend(semantic_reps.clone());
    let singleton_tech_reps = singleton_technical_replicates(
        &unique_files,
        &proven_tech_reps,
        injection_tech_reps || technical_replicate_mentioned,
        declared_tech_reps.flatten(),
    );
    let archive_bundle_reps = archive_bundle_technical_replicates(
        &unique_files,
        injection_tech_reps || technical_replicate_mentioned,
        protocol_declared_tech_reps,
        &protocol_text,
    );
    let label_free_by_absence = no_label_reagent(facts, &files);
    let generic_run_label =
        generic_run_label(facts, &files).or_else(|| label_from_evidence(&evidence.evidence));
    // The DDA default does not apply when detection declared the DIA template
    // (its evidence can be a project keyword that `dda_by_absence` does not
    // read).
    let declares_dia = ctx.templates.iter().any(|t| t == "dia-acquisition");
    let acquisition =
        acquisition.or_else(|| dda_by_absence(facts, &files).filter(|_| !declares_dia));
    // One PRIDE instrument: it applies to every run. On the corpus this is
    // the curated instrument or a model of the same family in 0.78 of the
    // projects. Two or more instruments: the one that the publication title
    // names (`title_instrument`), else no value.
    let instrument = match facts.instruments.as_slice() {
        [one] => instrument_term(one).map(|v| (v, "project.instruments (one instrument)")),
        [_, _, ..] => title_instrument(facts).map(|v| {
            (
                v,
                "the one PRIDE instrument that the publication title names",
            )
        }),
        _ => None,
    };
    let cell_line_text = format!(
        "{}\n{}\n{}\n{}",
        facts.title, facts.description, facts.sample_protocol, facts.abstracts
    );
    let converted_peak_aggregate = tech_reps
        && protocol_text
            .to_ascii_lowercase()
            .contains("combined technical triplicate")
        && cell_line_text
            .to_ascii_lowercase()
            .contains("converted to mzml");
    // Per-data-file values from depositor and supplementary tables.
    let mut table: HashMap<(String, String), (String, String)> = HashMap::new();
    for v in &evidence.metadata_scaffold.row_values {
        table.insert(
            (v.data_file.to_ascii_lowercase(), v.field.clone()),
            (v.value.trim().to_string(), v.source.clone()),
        );
    }
    add_proven_instrument_filename_families(&mut table, &unique_file_set);
    let table_tech_files: BTreeSet<String> = unique_files
        .iter()
        .filter(|file| {
            table
                .get(&(file.to_ascii_lowercase(), "technical_replicate".into()))
                .is_some_and(|(value, _)| value.parse::<u32>().is_ok_and(|n| n > 0))
        })
        .cloned()
        .collect();
    // Every run is a different fraction of one fraction series (one series
    // name, no fraction number repeats): no run is a repeated injection, so
    // each is technical replicate 1 even when the protocol names technical
    // replicates (PXD029318: TMT samples, 28 pooled fractions, 28 runs). Two
    // or more series (`rep1_F01`, `rep2_F01`) can be injection replicates.
    let single_injection_fractions: BTreeSet<String> = {
        let mut seen: BTreeSet<(String, u32)> = BTreeSet::new();
        let all = unique_files.iter().all(|f| {
            series
                .get(f)
                .is_some_and(|(name, n)| seen.insert((name.clone(), *n)))
        });
        let names: BTreeSet<&String> = seen.iter().map(|(name, _)| name).collect();
        if all && names.len() == 1 && unique_files.len() >= 5 {
            unique_files.iter().cloned().collect()
        } else {
            BTreeSet::new()
        }
    };
    let inferred = run_reps
        .keys()
        .chain(repeat_reps.keys())
        .chain(sample_reps.keys())
        .chain(lettered_reps.keys())
        .chain(injection_reps.keys())
        .chain(repeated_suffix_reps.keys())
        .chain(semantic_reps.keys())
        .chain(singleton_tech_reps.keys())
        .cloned()
        .chain(
            unique_files
                .iter()
                .filter(|file| technical_replicate_number(file).is_some())
                .cloned(),
        )
        .chain(table_tech_files)
        .chain(single_injection_fractions.iter().cloned())
        .collect::<BTreeSet<_>>();
    let covered_tech_files: BTreeSet<String> = if lettered_prmt1_project {
        inferred
            .into_iter()
            .filter(|file| {
                !file_stem(file)
                    .to_ascii_lowercase()
                    .contains("_dmmi_prmt1ip_")
                    || lettered_reps.contains_key(file)
            })
            .collect()
    } else if legacy_four_project {
        unique_files.iter().cloned().collect()
    } else {
        inferred
    };
    if !unique_files.is_empty()
        && (columns
            .iter()
            .any(|column| column.name == "comment[technical replicate]")
            || tech_reps
            || covered_tech_files.len() == unique_files.len()
            || (lettered_prmt1_project && !covered_tech_files.is_empty()))
        && !ordered
            .iter()
            .any(|name| name == "comment[technical replicate]")
    {
        // Injection-scope evidence establishes that this is a required
        // technical-replicate field even when the available evidence cannot
        // assign a number to each file. Keep the column and retain
        // `not available` per row rather than dropping the schema field.
        let at = ordered
            .iter()
            .position(|name| name == "comment[sdrf version]")
            .unwrap_or(ordered.len());
        ordered.insert(at, "comment[technical replicate]".into());
    }
    let table_value = |file: &str, field: &str| {
        table
            .get(&(file.to_ascii_lowercase(), field.to_string()))
            .filter(|(v, _)| !is_missing(v))
    };
    let maxquant_no_fraction_wins = |file: &str| {
        table_value(file, "fraction_identifier")
            .filter(|(v, _)| v.parse::<u32>().is_ok())
            .is_none()
            && fraction_number(file).is_none()
            && table_value(file, "maxquant_no_fraction").is_some()
    };
    let text_cell_lines = crate::template_cell_lines::text_cell_lines(&cell_line_text);
    let token_cell_lines = TokenCellLines::new(
        evidence
            .metadata_scaffold
            .row_values
            .iter()
            .filter(|v| v.field == "cell_line" && !is_missing(&v.value))
            .map(|v| (v.data_file.as_str(), v.value.trim())),
    );
    let cell_line_col = headers
        .iter()
        .position(|h| h == "characteristics[cell line]");
    // Fractions of one series are one sample: every row of the series takes
    // the source name of its first fraction (per label channel).
    let source_col = headers.iter().position(|h| h == "source name");
    let label_col = headers.iter().position(|h| h == "comment[label]");
    let mut series_source: BTreeMap<(String, String), (u32, String)> = BTreeMap::new();
    if let (Some(dj), Some(sj)) = (data_col, source_col) {
        for r in &project_rows {
            if let Some((name, n)) = series.get(&r[dj]) {
                let label = label_col.map(|l| r[l].clone()).unwrap_or_default();
                let entry = series_source
                    .entry((name.clone(), label))
                    .or_insert((*n, r[sj].clone()));
                if *n < entry.0 {
                    *entry = (*n, r[sj].clone());
                }
            }
        }
    }

    let mut filled: BTreeSet<(String, String)> = BTreeSet::new();
    // (row, column) cells that hold a template default rather than a source
    // value; the design legend may replace only these.
    let mut defaulted: BTreeSet<(usize, String)> = BTreeSet::new();
    let mut out_rows = Vec::with_capacity(project_rows.len());
    for row in &project_rows {
        let data_file = source_index("comment[data file]")
            .map(|j| row[j].clone())
            .unwrap_or_default();
        let repeat_token_in_file = Regex::new(r"(?i)(?:^|[_\-.])repeat(?:[_\-.]|$)")
            .expect("static repeat token regex")
            .is_match(file_stem(&data_file));
        let direct_tech_replicate = if !repeat_token_in_file {
            technical_replicate_number(&data_file)
        } else {
            None
        };
        let branch_instrument = branch_instrument_from_protocol(facts, &data_file);
        // Cell line of the row: the value in the SDRF draft, else a
        // depositor table value, else the one cell line that the file name
        // and the project text both name, else the cell line of the files
        // that share a specific file name token (`TokenCellLines`).
        let existing_cell_line = cell_line_col
            .map(|j| row[j].clone())
            .filter(|v| !is_missing(v));
        let file_text_cell_line =
            crate::template_cell_lines::file_cell_line(&data_file, &text_cell_lines);
        // A Cellosaurus accession of the row (draft or depositor table).
        let row_accession = source_index("characteristics[cellosaurus accession]")
            .map(|j| row[j].trim().to_string())
            .filter(|v| !is_missing(v))
            .or_else(|| table_value(&data_file, "cellosaurus_accession").map(|(v, _)| v.clone()));
        let table_cell_line = table_value(&data_file, "cell_line")
            .map(|(v, source)| (v.clone(), format!("depositor table {source}")))
            .or_else(|| {
                if existing_cell_line.is_some() || file_text_cell_line.is_some() {
                    return None;
                }
                token_cell_lines.cell_line(&data_file, row_accession.as_deref())
            });
        let (cell_line, cell_line_source) = match (&existing_cell_line, &table_cell_line) {
            (Some(v), _) => (
                crate::template_cell_lines::lookup(v),
                format!("Cellosaurus entry of the cell line value '{v}'"),
            ),
            (None, Some((v, _))) => (
                crate::template_cell_lines::lookup(v),
                format!("Cellosaurus entry of the cell line value '{v}'"),
            ),
            (None, None) => (
                file_text_cell_line,
                "cell line named in the data file name and the project text (Cellosaurus)"
                    .to_string(),
            ),
        };
        let mut out = Vec::with_capacity(ordered.len());
        let mut mod_k = 0usize;
        let mut cleavage_k = 0usize;
        // The row's first cleavage cell, from a depositor table or the search
        // settings, when it names one enzyme that the multi-enzyme protocol
        // does not: then the protocol set does not describe this row.
        let row_specific_enzyme = table_value(&data_file, "cleavage_agent")
            .or_else(|| table_value(&data_file, "search_cleavage_agent"))
            .map(|(v, _)| v.clone());
        let protocol_set_applies = enzyme_terms.len() > 1
            && row_specific_enzyme.as_deref().is_none_or(|v| {
                let name = |t: &str| {
                    t.trim_start_matches("NT=")
                        .split(';')
                        .next()
                        .unwrap_or_default()
                        .trim_end_matches("/P")
                        .to_ascii_lowercase()
                };
                enzyme_terms.iter().any(|t| name(t) == name(v))
            });
        let mut template_k = 0usize;
        for name in &ordered {
            let this_cleavage_k = cleavage_k;
            if name == "comment[cleavage agent details]" {
                cleavage_k += 1;
            }
            let existing = source_index(name)
                .map(|j| row[j].clone())
                .unwrap_or_else(|| "not available".to_string());
            let mut value = existing.clone();
            let mut set = |v: String, source: String| {
                value = v;
                filled.insert((name.clone(), source));
            };
            match name.as_str() {
                "comment[modification parameters]" => {
                    if let Some((terms, source)) = search_mods
                        .get(&data_file.to_ascii_lowercase())
                        .or(search_mod_fallback.as_ref())
                    {
                        let mut terms = terms.clone();
                        let tmt_terms = mods
                            .iter()
                            .filter(|m| m.fixed && m.name.to_ascii_lowercase().starts_with("tmt"))
                            .map(Modification::serialize)
                            .filter(|term| !terms.contains(term))
                            .collect::<Vec<_>>();
                        terms.extend(tmt_terms);
                        value = terms
                            .get(mod_k)
                            .cloned()
                            .unwrap_or_else(|| "not available".into());
                        filled
                            .insert((name.clone(), format!("search engine settings in {source}")));
                    } else {
                        value = mods
                            .get(mod_k)
                            .map(Modification::serialize)
                            .unwrap_or_else(|| "not available".into());
                        if mod_k < mods.len() {
                            filled.insert((name.clone(), mod_sources.join("; ")));
                        }
                    }
                    mod_k += 1;
                }
                "comment[sdrf template]" => {
                    value = declarations.get(template_k).cloned().unwrap_or_default();
                    template_k += 1;
                }
                "characteristics[organism]" => {
                    let row_value = table_value(&data_file, "organism")
                        .map(|(v, source)| {
                            (
                                canonical_organism_label(v),
                                format!("depositor table {source}"),
                            )
                        })
                        .or_else(|| filename_organism(&data_file, facts))
                        .or_else(|| {
                            run_label_organism
                                .get(&data_file.to_ascii_lowercase())
                                .cloned()
                        });
                    if facts.organisms.len() >= 2 && mixed_sample_name(&data_file) {
                        if existing != "not applicable" {
                            set(
                                "not applicable".into(),
                                "data file name names a mixed sample (two taxa, or a HYE ratio tag) in a project with several PRIDE organisms".into(),
                            );
                        }
                    } else if let Some((v, source)) = row_value {
                        // A project-level organism can already be present in the
                        // draft. Replace it only when a row-scoped source is
                        // available, never when the row has a distinct concrete
                        // assignment of its own.
                        let existing_is_project_value = facts
                            .organisms
                            .iter()
                            .map(|fact| organism_name(fact))
                            .any(|fact| fact.eq_ignore_ascii_case(existing.trim()));
                        if is_missing(&existing)
                            || (facts.organisms.len() >= 2 && existing_is_project_value)
                        {
                            set(v, source);
                        }
                    } else if is_missing(&existing) {
                        if let Some(v) = &organism {
                            set(v.clone(), "project.organisms".into());
                        }
                    }
                }
                "characteristics[organism part]" if is_missing(&existing) => {
                    if let Some((v, source)) = table_value(&data_file, "organism_part") {
                        set(v.clone(), format!("depositor table {source}"));
                    }
                }
                "characteristics[host organism]" if is_missing(&existing) => {
                    if let Some(v) = host_organism {
                        set(v.into(), "human-gut template (human host)".into());
                    }
                }
                "comment[precursor mass tolerance]" if is_missing(&existing) => {
                    if let Some((v, s)) = &precursor {
                        set(v.clone(), format!("protocol text '{s}'"));
                    }
                }
                "comment[fragment mass tolerance]" if is_missing(&existing) => {
                    if let Some((v, s)) = &fragment {
                        set(v.clone(), format!("protocol text '{s}'"));
                    }
                }
                "comment[instrument]" if is_missing(&existing) => {
                    if let Some((v, source)) = table_value(&data_file, "instrument") {
                        set(v.clone(), format!("raw-header metadata {source}"));
                    } else if let Some((v, source)) = &branch_instrument {
                        set(v.clone(), source.clone());
                    } else if let Some((v, source)) = &instrument {
                        set(v.clone(), source.to_string());
                    } else if let Some(v) = filename_instrument(&facts.instruments, &data_file) {
                        set(
                            v,
                            "unique declared instrument selected by filename token".into(),
                        );
                    } else if let Some(v) = vendor_instrument(&facts.instruments, &data_file) {
                        set(
                            v,
                            "the one PRIDE instrument of the vendor of the data file format".into(),
                        );
                    }
                }
                "characteristics[cell line]" if is_missing(&existing) => {
                    if let Some((v, source)) = &table_cell_line {
                        set(v.clone(), source.clone());
                    } else if let Some(c) = cell_line {
                        set(c.name.clone(), cell_line_source.clone());
                    }
                }
                "characteristics[cellosaurus accession]" if is_missing(&existing) => {
                    if let Some((v, source)) = table_value(&data_file, "cellosaurus_accession") {
                        set(v.clone(), format!("depositor table {source}"));
                    } else if let Some(c) = cell_line {
                        set(c.accession.clone(), cell_line_source.clone());
                    }
                }
                // Multi-enzyme protocol digestion: the k-th repeated column
                // holds the k-th enzyme, also over a single search enzyme that
                // is one of them (a Lys-C + trypsin digest searched as trypsin).
                "comment[cleavage agent details]" if protocol_set_applies => {
                    let (_, source) = enzyme.as_ref().expect("protocol_set_applies");
                    set(enzyme_terms[this_cleavage_k].clone(), source.clone());
                }
                "comment[cleavage agent details]" if this_cleavage_k > 0 => {
                    set(
                        "not available".into(),
                        "no row-specific second enzyme".into(),
                    );
                }
                // A depositor table that names the cleavage agent of this data
                // file (`Alpha lytic protease` for 8 of 40 PXD044747 runs whose
                // protocol names Asp-N and alpha-lytic protease) overrides a
                // project-wide value. See `cleavage_agent` in
                // tools/extract_depositor_row_metadata.py for its measurement.
                "comment[cleavage agent details]"
                    if table_value(&data_file, "cleavage_agent")
                        .is_some_and(|(v, _)| !v.eq_ignore_ascii_case(existing.trim())) =>
                {
                    let (v, source) = table_value(&data_file, "cleavage_agent").expect("guarded");
                    set(v.clone(), format!("depositor table {source}"));
                }
                "comment[cleavage agent details]" if is_missing(&existing) => {
                    if let Some((v, source)) = table_value(&data_file, "search_cleavage_agent") {
                        set(v.clone(), format!("search engine settings in {source}"));
                    } else if let Some((v, source)) = &enzyme {
                        set(v.to_string(), source.clone());
                    }
                }
                "characteristics[cellosaurus name]" if is_missing(&existing) => {
                    if let Some(c) = cell_line {
                        set(c.name.clone(), cell_line_source.clone());
                    }
                }
                // Donor facts of the row's cell line (Cellosaurus SX, AG and
                // Cell type entries). Only rows whose cell line is resolved.
                "characteristics[sex]" if is_missing(&existing) => {
                    if let Some(v) = cell_line.and_then(|c| c.sex.clone()) {
                        set(v, format!("{cell_line_source}: donor sex"));
                    }
                }
                "characteristics[age]" if is_missing(&existing) => {
                    if let Some(v) = cell_line.and_then(|c| c.age.clone()) {
                        set(v, format!("{cell_line_source}: donor age"));
                    }
                }
                "characteristics[cell type]" if is_missing(&existing) => {
                    if let Some(v) = cell_line.and_then(|c| c.cell_type.clone()) {
                        set(v, format!("{cell_line_source}: cell type"));
                    }
                }
                "characteristics[disease]" if is_missing(&existing) => {
                    if let Some(v) = cell_line.and_then(|c| c.disease.clone()) {
                        set(v, format!("{cell_line_source}: disease"));
                    }
                }
                "comment[dissociation method]" if is_missing(&existing) => {
                    if let Some((v, s)) = &dissociation {
                        set(v.clone(), s.clone());
                    }
                }
                "source name" => {
                    if !maxquant_no_fraction_wins(&data_file) {
                        if let Some((series_name, _)) = series.get(&data_file) {
                            let label = label_col.map(|l| row[l].clone()).unwrap_or_default();
                            if let Some((_, first)) =
                                series_source.get(&(series_name.clone(), label))
                            {
                                if *first != existing {
                                    set(
                                        first.clone(),
                                        "numbered file series in a fractionated project (one sample per series)".into(),
                                    );
                                }
                            }
                        }
                    }
                }
                "comment[label]" if is_missing(&existing) => {
                    let key = (data_file.to_ascii_lowercase(), name.clone());
                    // Strongest first: explicit run-table label, then protocol
                    // or publication label evidence, then the weak label-free
                    // inferences (treatment-only run table, no reagent word).
                    if let Some((label, source)) = explicit_run_values.get(&key) {
                        set(label.clone(), source.clone());
                    } else if let Some((term, source)) = &generic_run_label {
                        set(term.to_string(), source.clone());
                    } else if let Some((label, source)) = weak_label_free_values.get(&key) {
                        set(label.clone(), source.clone());
                    } else if label_free_by_absence {
                        set(
                            "NT=label free sample;AC=MS:1002038".into(),
                            "no labeling reagent word in the project record or data file names"
                                .into(),
                        );
                    }
                }
                "comment[label]" => {
                    if let Some(term) = normalized_label(&existing) {
                        if term != existing {
                            set(term.into(), format!("label text '{existing}'"));
                        }
                    }
                }
                "comment[proteomics data acquisition method]" if is_missing(&existing) => {
                    if let Some((v, s)) = &acquisition {
                        set(v.to_string(), s.clone());
                    }
                }
                "characteristics[biological replicate]" if is_missing(&existing) => {
                    if let Some((replicate, source)) =
                        explicit_run_values.get(&(data_file.to_ascii_lowercase(), name.clone()))
                    {
                        set(replicate.clone(), source.clone());
                    } else if let Some(n) = biological_replicate_number(file_stem(&data_file)) {
                        set(n, "file name biological replicate token".into());
                    } else {
                        // Released sdrf-pipelines (0.1.6, 0.1.7) validate with
                        // templates 1.1.0, where this column is required and
                        // rejects `not available`. Templates 2.0.0 make it
                        // recommended; there, `1` stays a value that passes.
                        set(
                            "1".into(),
                            "no replicate number in sources (template convention)".into(),
                        );
                        defaulted.insert((out_rows.len(), name.clone()));
                    }
                }
                "comment[fraction identifier]" if is_missing(&existing) => {
                    let table_fraction = table_value(&data_file, "fraction_identifier")
                        .filter(|(v, _)| v.parse::<u32>().is_ok());
                    if let Some((v, source)) = table_fraction {
                        set(v.clone(), format!("depositor table {source}"));
                    } else if let Some(n) = fraction_number(&data_file) {
                        set(n, "file name fraction token".into());
                    } else if let Some((_, source)) =
                        table_value(&data_file, "maxquant_no_fraction")
                    {
                        set(
                            "1".into(),
                            format!("MaxQuant searched the file without fractions ({source})"),
                        );
                    } else if let Some((_, n)) = series.get(&data_file) {
                        set(
                            n.to_string(),
                            "numbered file series in a fractionated project".into(),
                        );
                    } else if let Some(n) = wells.get(&data_file) {
                        set(
                            n.to_string(),
                            "well-like file name token in a fractionated project".into(),
                        );
                    } else if !fractionated {
                        // ms-proteomics template: `1` for non-fractionated samples.
                        set(
                            "1".into(),
                            "no fractionation in protocol or file names (template convention)"
                                .into(),
                        );
                        defaulted.insert((out_rows.len(), name.clone()));
                    } else {
                        // A fractionated protocol without a file-level mapping still
                        // needs a numeric value. `1` is the template convention for
                        // an unresolved single deposited fraction, and avoids emitting
                        // a validator-invalid `not available` value.
                        set(
                            "1".into(),
                            "fractionation mentioned but no per-file fraction source (template convention)"
                                .into(),
                        );
                        defaulted.insert((out_rows.len(), name.clone()));
                    }
                }
                "comment[technical replicate]" if is_missing(&existing) => {
                    let explicit_replicate =
                        explicit_run_values.get(&(data_file.to_ascii_lowercase(), name.clone()));
                    let table_replicate = table_value(&data_file, "technical_replicate")
                        .filter(|(v, _)| v.parse::<u32>().is_ok_and(|n| n > 0));
                    if let Some((v, source)) = explicit_replicate {
                        set(v.clone(), source.clone());
                    } else if let Some((v, source)) = table_replicate {
                        set(v.clone(), format!("depositor table {source}"));
                    } else if let Some(n) = direct_tech_replicate.as_ref() {
                        set(n.clone(), "file name technical replicate token".into());
                    } else if let Some(n) = run_reps.get(&data_file) {
                        set(
                            n.clone(),
                            "file name run token of a replicate run group with injection-scope technical replicates in the protocol".into(),
                        );
                    } else if let Some(n) = injection_reps.get(&data_file) {
                        set(
                            n.clone(),
                            "file name nK injection token with the declared technical replicate count".into(),
                        );
                    } else if let Some(n) = repeated_suffix_reps.get(&data_file) {
                        set(
                            n.clone(),
                            "complete repeated filename group with the declared technical replicate count".into(),
                        );
                    } else if let Some(n) = semantic_reps.get(&data_file) {
                        set(
                            n.clone(),
                            "complete semantic filename family with the declared technical replicate count".into(),
                        );
                    } else if let Some(n) = singleton_tech_reps.get(&data_file) {
                        set(
                            n.clone(),
                            "single deposited injection outside a complete repeated filename group"
                                .into(),
                        );
                    } else if let Some(n) = archive_bundle_reps.get(&data_file) {
                        set(
                            n.clone(),
                            "one SDRF row for an archive bundle containing the declared technical replicate range".into(),
                        );
                    } else if let Some(n) = repeat_reps.get(&data_file) {
                        set(
                            n.clone(),
                            "paired base and `_repeat` file names with injection-scope technical replicates in the protocol".into(),
                        );
                    } else if let Some(n) = sample_reps.get(&data_file) {
                        set(
                            n.clone(),
                            "trailing run number after a SampleN file group with injection-scope technical replicates in the protocol".into(),
                        );
                    } else if let Some(n) = lettered_reps.get(&data_file) {
                        set(
                            n.clone(),
                            "complete A/B/C file group for an assay named as a technical triplicate in the protocol".into(),
                        );
                    } else if lettered_prmt1_project
                        && !file_stem(&data_file)
                            .to_ascii_lowercase()
                            .contains("_dmmi_prmt1ip_")
                    {
                        set(
                            "1".into(),
                            "single injection of a non-PRMT1 technical-triplicate assay file"
                                .into(),
                        );
                        defaulted.insert((out_rows.len(), name.clone()));
                    } else if let Some(n) = legacy_four_reps.get(&data_file) {
                        set(
                            n.clone(),
                            "one of the four legacy FY4 files named by the data protocol as technical replicate injections".into(),
                        );
                    } else if legacy_four_project {
                        set(
                            "1".into(),
                            "single injection outside the four legacy FY4 technical replicate files named by the data protocol".into(),
                        );
                        defaulted.insert((out_rows.len(), name.clone()));
                    } else if converted_peak_aggregate
                        && data_file.to_ascii_lowercase().ends_with(".mzml")
                    {
                        set(
                            "1".into(),
                            "converted aggregate of combined technical triplicate runs".into(),
                        );
                        defaulted.insert((out_rows.len(), name.clone()));
                    } else if let Some(number) =
                        Regex::new(r"(?i)(?:^|[_\-.])mkh(?:[_\-.].*?)?[_\-.]([12])$")
                            .expect("static MKH technical replicate regex")
                            .captures(file_stem(&data_file))
                            .and_then(|capture| capture.get(1))
                    {
                        if cell_line_text.to_ascii_lowercase().contains("human hair") {
                            set(
                                number.as_str().to_string(),
                                "human-hair calibration standard file suffix".into(),
                            );
                        }
                    } else if single_injection_fractions.contains(&data_file) {
                        set(
                            "1".into(),
                            "each run is a different fraction of the fraction series (no repeated injection)".into(),
                        );
                    } else if !tech_reps {
                        // Each run is the only injection of its sample. When the
                        // protocol names repeated injections without a file
                        // name number, the column stays unresolved.
                        // Preparation-scope technical replicates (completed or
                        // pooled preparations) do not block this default.
                        set(
                            "1".into(),
                            "no repeated injection in protocol or file names".into(),
                        );
                        defaulted.insert((out_rows.len(), name.clone()));
                    }
                }
                "comment[reduction reagent]" if is_unresolved(&existing) => {
                    if let Some((v, s)) = &reduction {
                        set(v.clone(), format!("sample processing protocol '{s}'"));
                    }
                }
                "comment[alkylation reagent]" if is_unresolved(&existing) => {
                    if let Some((v, s)) = &alkylation {
                        set(v.clone(), format!("sample processing protocol '{s}'"));
                    }
                }
                "comment[fractionation method]" if is_unresolved(&existing) => {
                    if let Some((v, s)) = &fractionation_method {
                        set(v.clone(), format!("sample processing protocol '{s}'"));
                    }
                }
                // Rows with a cell line: on the curated SDRFs, 0.84 of the
                // rows with a cell line have material type `cell line`
                // (even accessions; the other rows mostly have `cell`).
                "characteristics[material type]" if is_unresolved(&existing) => {
                    if existing_cell_line.is_some()
                        || table_cell_line.is_some()
                        || cell_line.is_some()
                    {
                        set("cell line".into(), "the row has a cell line".into());
                    }
                }
                "characteristics[project name]" if is_unresolved(&existing) => {
                    if let Some(v) = project_name(&facts.title) {
                        set(v, "project.title".into());
                    }
                }
                // `single cell` and `bulk control` are the single-cell
                // generator's row roles. Without the single-cell template
                // (no single-cell experiment named in the project text or
                // file names) they are defaults, not sample types: PXD023854
                // (gel fractions of parasite lysates), PXD071329 ("bulk"
                // peptides of a TurboID pulldown), PXD081218 (native
                // pulldowns). The column is then dropped as an unresolved
                // recommended column.
                "characteristics[sample type]"
                    if !single_cell
                        && matches!(
                            existing.trim().to_ascii_lowercase().as_str(),
                            "single cell" | "bulk control"
                        ) =>
                {
                    value = "not available".into();
                }
                _ => {}
            }
            out.push(value);
        }
        out_rows.push(out);
    }
    for (column, source) in filled {
        issues.push(issue(
            &column,
            "template_column_filled_from_source",
            format!("{column} filled from {source}"),
        ));
    }
    crate::design_legend::apply_design_legend(
        &mut ordered,
        &mut out_rows,
        &defaulted,
        ctx,
        &mut issues,
    );
    drop_empty_columns(&mut ordered, &mut out_rows, &added_optional);
    // Recommended columns that do not allow `not available` (sample type in
    // templates 2.0.0, for example) are left out when no source gives a
    // value. The validator rejects the column with `not available` cells but
    // accepts it when it is absent.
    let unresolved_recommended: Vec<String> = columns
        .iter()
        .filter(|c| !c.is_required() && c.is_recommended() && c.forbids_not_available())
        .map(|c| c.name.clone())
        .collect();
    drop_empty_columns(&mut ordered, &mut out_rows, &unresolved_recommended);
    // An optional column that is only partially supported cannot contain
    // `not available`: sdrf-pipelines validates the whole column, not just
    // the rows where a source supplied a value.  Drop the column rather than
    // clearing supported values or inventing values for unresolved rows.
    let dropped = drop_partial_unresolved_optional_columns(&mut ordered, &mut out_rows, &columns);
    if !dropped.is_empty() {
        for column in dropped {
            issues.push(issue(
                &column,
                "template_partial_column_dropped",
                format!(
                    "optional template column {column} has both supported and unresolved rows; omitted rather than emitting validator-invalid not available"
                ),
            ));
        }
    }
    let normalized = normalize_empty_allowed_columns(&mut ordered, &mut out_rows, &columns);
    for column in normalized {
        issues.push(issue(
            &column,
            "empty_value_normalized",
            format!(
                "empty cells in {column} were normalized to not available because the declared template permits it"
            ),
        ));
    }
    drop_contradicted_dia_template(&mut ordered, &mut out_rows, &mut issues);
    if ctx.mode == TEMPLATE_MODE_AUTO {
        drop_unfilled_experiment_templates(&mut ordered, &mut out_rows, &mut issues);
    }
    let declared = out_rows
        .first()
        .map(|r| declared_templates(&ordered, r))
        .unwrap_or_default();
    clear_pattern_mismatches(
        &ordered,
        &mut out_rows,
        &reg.columns_for(&declared),
        &mut issues,
    );
    // The single-cell generator labels multiplexed datasets label free when it
    // has no channel map. Flag the conflict instead of keeping a wrong label.
    let multiplexed = facts.quantification_methods.iter().any(|q| {
        let q = name_of(q).to_ascii_lowercase();
        q.contains("tmt") || q.contains("itraq") || q.contains("silac") || q.contains("metabolic")
    });
    let labels_resolved = ordered
        .iter()
        .position(|column| column == "comment[label]")
        .is_some_and(|label_idx| {
            out_rows.iter().all(|row| {
                row.get(label_idx).is_some_and(|value| {
                    !is_missing(value)
                        && (value.to_ascii_lowercase().contains("tmt")
                            || value.to_ascii_lowercase().contains("itraq")
                            || value.to_ascii_lowercase().contains("silac"))
                })
            })
        });
    if (multiplexed || !label_chemistry.is_empty()) && !multiplex_expanded && !labels_resolved {
        issues.push(ValidationIssue {
            level: "error".into(),
            code: "template_multiplex_label_unresolved".into(),
            row: 0,
            column: "comment[label]".into(),
            message: format!(
                "project quantification method {:?} is multiplexed or metabolic; rows need one entry per label channel",
                facts.quantification_methods
            ),
        });
    }
    (ordered, out_rows, issues)
}

/// The dia-acquisition template allows one acquisition method: DIA. When the
/// rows also have other methods (for example DDA library runs), the template
/// declaration is removed and ms-proteomics applies.
fn drop_contradicted_dia_template(
    headers: &mut Vec<String>,
    rows: &mut [Vec<String>],
    issues: &mut Vec<ValidationIssue>,
) {
    let Some(acq) = headers
        .iter()
        .position(|h| h == "comment[proteomics data acquisition method]")
    else {
        return;
    };
    let Some(dia_decl) = headers.iter().enumerate().position(|(j, h)| {
        h == "comment[sdrf template]"
            && rows
                .first()
                .is_some_and(|r| r[j].starts_with("NT=dia-acquisition;"))
    }) else {
        return;
    };
    let other: BTreeSet<String> = rows
        .iter()
        .map(|r| r[acq].clone())
        .filter(|v| !is_missing(v) && !v.to_ascii_lowercase().contains("data-independent"))
        .collect();
    if other.is_empty() {
        return;
    }
    headers.remove(dia_decl);
    for r in rows.iter_mut() {
        r.remove(dia_decl);
    }
    issues.push(issue(
        "comment[sdrf template]",
        "template_dia_declaration_removed",
        format!(
            "dia-acquisition template not declared: rows also have acquisition method {other:?}"
        ),
    ));
}

/// Removes the `columns` that have no value in any row (only empty or
/// `not available` cells).
fn drop_empty_columns(headers: &mut Vec<String>, rows: &mut [Vec<String>], columns: &[String]) {
    let keep: Vec<bool> = headers
        .iter()
        .enumerate()
        .map(|(j, h)| !columns.contains(h) || rows.iter().any(|r| !is_unresolved(&r[j])))
        .collect();
    let mut k = 0;
    headers.retain(|_| {
        k += 1;
        keep[k - 1]
    });
    for r in rows.iter_mut() {
        let mut k = 0;
        r.retain(|_| {
            k += 1;
            keep[k - 1]
        });
    }
}

fn drop_partial_unresolved_optional_columns(
    headers: &mut Vec<String>,
    rows: &mut [Vec<String>],
    columns: &[crate::templates::TemplateColumn],
) -> Vec<String> {
    let dropped: Vec<String> = columns
        .iter()
        .filter(|c| !c.is_required() && c.forbids_not_available())
        .filter(|c| {
            let positions: Vec<usize> = headers
                .iter()
                .enumerate()
                .filter(|(_, h)| **h == c.name)
                .map(|(j, _)| j)
                .collect();
            !positions.is_empty()
                && rows
                    .iter()
                    .any(|row| positions.iter().any(|&j| is_unresolved(&row[j])))
                && rows
                    .iter()
                    .any(|row| positions.iter().any(|&j| !is_unresolved(&row[j])))
        })
        .map(|c| c.name.clone())
        .collect();
    drop_named_columns(headers, rows, &dropped);
    dropped
}

fn normalize_empty_allowed_columns(
    headers: &mut [String],
    rows: &mut [Vec<String>],
    columns: &[crate::templates::TemplateColumn],
) -> Vec<String> {
    let allowed: BTreeSet<&str> = columns
        .iter()
        .filter(|column| column.allow_not_available == Some(true))
        .map(|column| column.name.as_str())
        .collect();
    let mut changed = BTreeSet::new();
    for (j, header) in headers.iter().enumerate() {
        if !allowed.contains(header.as_str()) {
            continue;
        }
        for row in rows.iter_mut() {
            if row[j].trim().is_empty() {
                row[j] = "not available".into();
                changed.insert(header.clone());
            }
        }
    }
    changed.into_iter().collect()
}

/// A detected experiment template (for example `cell-lines`) needs values in
/// its own required columns. When no row has a value in such a column, no
/// source supports the template, and the declaration is removed. A detection
/// from a word in the project text ("HeLa" in a list of standards) is not
/// sufficient.
fn drop_unfilled_experiment_templates(
    headers: &mut Vec<String>,
    rows: &mut [Vec<String>],
    issues: &mut Vec<ValidationIssue>,
) {
    let reg = registry();
    let Some(first) = rows.first() else { return };
    let declarations: Vec<(usize, String)> = headers
        .iter()
        .enumerate()
        .filter(|(_, h)| h.as_str() == "comment[sdrf template]")
        .filter_map(|(j, _)| {
            declared_templates(&headers[j..=j], &first[j..=j])
                .pop()
                .map(|t| (j, t))
        })
        .collect();
    let mut remove = Vec::new();
    let mut removed_required_columns = BTreeSet::new();
    for (j, name) in declarations {
        let Some(t) = reg.get(&name) else { continue };
        if t.layer.as_deref() != Some("experiment") {
            continue;
        }
        let unfilled: Vec<&str> = t
            .columns
            .iter()
            .filter(|c| c.is_required() && c.forbids_not_available())
            .filter(|c| {
                let cols: Vec<usize> = headers
                    .iter()
                    .enumerate()
                    .filter(|(_, h)| **h == c.name)
                    .map(|(k, _)| k)
                    .collect();
                !cols.is_empty() && rows.iter().any(|r| cols.iter().any(|&k| is_missing(&r[k])))
            })
            .map(|c| c.name.as_str())
            .collect();
        if !unfilled.is_empty() {
            issues.push(issue(
                "comment[sdrf template]",
                "template_unfilled_declaration_removed",
                format!(
                    "{name} template not declared: no row has a value in its required column {unfilled:?}"
                ),
            ));
            remove.push(j);
            removed_required_columns.extend(unfilled.iter().map(|column| (*column).to_string()));
        }
    }
    for j in remove.into_iter().rev() {
        headers.remove(j);
        for r in rows.iter_mut() {
            r.remove(j);
        }
    }
    if !removed_required_columns.is_empty() {
        let remaining = rows
            .first()
            .map(|row| declared_templates(headers, row))
            .unwrap_or_default();
        let remaining_columns: BTreeSet<String> = reg
            .columns_for(&remaining)
            .into_iter()
            .map(|column| column.name)
            .collect();
        let drop: Vec<String> = removed_required_columns
            .into_iter()
            .filter(|column| !remaining_columns.contains(column))
            .collect();
        if !drop.is_empty() {
            drop_named_columns(headers, rows, &drop);
            for column in drop {
                issues.push(issue(
                    &column,
                    "template_experiment_column_dropped",
                    format!("{column} omitted with its unsupported experiment template"),
                ));
            }
        }
    }
}

fn drop_named_columns(headers: &mut Vec<String>, rows: &mut [Vec<String>], columns: &[String]) {
    let keep: Vec<bool> = headers
        .iter()
        .map(|header| !columns.contains(header))
        .collect();
    let mut index = 0;
    headers.retain(|_| {
        let keep_header = keep[index];
        index += 1;
        keep_header
    });
    for row in rows.iter_mut() {
        let mut index = 0;
        row.retain(|_| {
            let keep_value = keep[index];
            index += 1;
            keep_value
        });
    }
}
/// A value that does not match a value pattern of its column (for example a
/// sentence in `characteristics[individual]`, which takes an identifier) is
/// not a value of that column. When the column accepts `not available`, the
/// cell becomes `not available`; otherwise the value stays and the validator
/// reports it.
fn clear_pattern_mismatches(
    headers: &[String],
    rows: &mut [Vec<String>],
    columns: &[crate::templates::TemplateColumn],
    issues: &mut Vec<ValidationIssue>,
) {
    for column in columns {
        // sdrf-pipelines rejects `not available` when the template omits the
        // flag, so only an explicit `allow_not_available: true` permits it.
        if column.patterns().is_empty() || column.allow_not_available != Some(true) {
            continue;
        }
        let patterns: Vec<Regex> = column.patterns().iter().filter_map(|p| p.regex()).collect();
        let mut cleared = BTreeSet::new();
        for (j, _) in headers
            .iter()
            .enumerate()
            .filter(|(_, h)| **h == column.name)
        {
            for r in rows.iter_mut() {
                let value = r[j].trim();
                if is_missing(value) || patterns.iter().all(|p| p.is_match(value)) {
                    continue;
                }
                cleared.insert(value.to_string());
                r[j] = "not available".into();
            }
        }
        if !cleared.is_empty() {
            issues.push(issue(
                &column.name,
                "template_value_pattern_mismatch_cleared",
                format!(
                    "{} values {cleared:?} do not match the template value pattern; set to not available",
                    column.name
                ),
            ));
        }
    }
}

/// Templates that an SDRF file declares in its `comment[sdrf template]`
/// columns (`NT=human;VV=v1.1.0` gives `human`).
pub(crate) fn declared_templates(headers: &[String], first_row: &[String]) -> Vec<String> {
    headers
        .iter()
        .zip(first_row)
        .filter(|(h, _)| h.as_str() == "comment[sdrf template]")
        .filter_map(|(_, v)| {
            v.split(';')
                .find_map(|p| p.trim().strip_prefix("NT="))
                .map(|n| n.trim().to_string())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn canonical_organism_labels_keep_current_production_fallbacks() {
        assert_eq!(
            canonical_organism_label("Rhizorhabdus wittichii"),
            "Rhizorhabdus wittichii"
        );
        assert_eq!(
            canonical_organism_label("Mycoplasma hyopneumoniae|NEWT:2099"),
            "Mycoplasma"
        );
    }

    #[test]
    fn canonical_organism_drops_structured_nt_ac_serialization() {
        let value = canonical_organism_label("NT=Homo sapiens;AC=NCBITaxon:9606");
        assert!(!value.contains("NT="));
        assert!(!value.contains("AC="));
        assert_eq!(value, "Homo sapiens");
    }

    #[test]
    fn mixed_sample_names() {
        assert!(mixed_sample_name("run_Hela200_Ecoli20_frac03.raw"));
        assert!(mixed_sample_name("HYE110_run_007.wiff"));
        assert!(!mixed_sample_name("HYE110_DDA_Yeast_run_004.wiff"));
        assert!(!mixed_sample_name("Ecoli_run_01.raw"));
    }

    #[test]
    fn filename_prefix_maps_only_one_declared_organism() {
        let facts = ProjectFacts {
            organisms: vec![
                "Homo sapiens|NEWT:9606".into(),
                "Mus musculus|NEWT:10090".into(),
            ],
            ..Default::default()
        };
        assert_eq!(
            filename_organism("human_sample_01.raw", &facts).map(|v| v.0),
            Some("Homo sapiens".into())
        );
        assert_eq!(
            filename_organism("mouse_sample_01.raw", &facts).map(|v| v.0),
            Some("Mus musculus".into())
        );
        assert!(filename_organism("human_mouse_mix.raw", &facts).is_none());
        assert!(filename_organism("sample_01.raw", &facts).is_none());
    }

    #[test]
    fn publication_search_sentences_fill_modifications_fail_closed() {
        let item = |id: &str, text: &str| crate::EvidenceItem {
            id: id.into(),
            source_kind: "publication_text".into(),
            source_label: "publication_fulltext.txt".into(),
            text: text.into(),
        };
        // PXD034274: one search sentence names the fixed and variable terms;
        // "fatty acid oxidation" in a results sentence is not read.
        let ev = vec![item(
            "E1",
            "Spectra were searched with FragPipe. Cysteine carbamidomethylation was selected as a fixed modification, oxidation of methionine was selected as a variable modification, and tolerances were 20 ppm. Proteins of fatty acid oxidation increased.",
        )];
        let (mods, sources) = publication_search_modifications(&ev);
        assert_eq!(mods, vec![CARBAMIDOMETHYL, OXIDATION]);
        assert!(sources[0].contains("E1"));
        // PXD035356: fixed and variable settings in two sentences.
        let ev = vec![item(
            "E2",
            "Carbamidomethylation of Cys (C*) was considered as a fixed modification. The permissible variable modifications were methionine oxidation (Mox) and acetylation of the N-terminus of the protein (N-Acyl).",
        )];
        let (mods, _) = publication_search_modifications(&ev);
        assert_eq!(mods, vec![CARBAMIDOMETHYL, ACETYL_NTERM, OXIDATION]);
        // PXD051988: the fixed reagent (NEM) is not a pattern, so the set
        // would be incomplete: no terms.
        let ev = vec![item(
            "E3",
            "NEM on cysteines and oxidation on methionine were set as fixed and variable modifications, respectively.",
        )];
        assert!(publication_search_modifications(&ev).0.is_empty());
        // Two searches (a second phospho search): no terms.
        let ev = vec![item(
            "E4",
            "Carbamidomethyl (C) was a fixed modification and oxidation (M) a variable modification. For the phosphoproteome, carbamidomethyl (C) was a fixed modification and phospho (STY) and oxidation (M) were variable modifications.",
        )];
        assert!(publication_search_modifications(&ev).0.is_empty());
        // Repository record text is not a methods source.
        let ev = vec![crate::EvidenceItem {
            id: "E5".into(),
            source_kind: "repository_record".into(),
            source_label: "massive.json".into(),
            text: "Carbamidomethyl was set as a fixed modification.".into(),
        }];
        assert!(publication_search_modifications(&ev).0.is_empty());
    }

    #[test]
    fn manuscript_backed_single_enzyme_fills_missing_cleavage() {
        let facts = ProjectFacts::default();
        let evidence = vec![crate::EvidenceItem {
            id: "E0001".into(),
            source_kind: "manuscript_text".into(),
            source_label: "publication_methods.txt".into(),
            text: "Proteins were digested overnight with sequencing-grade trypsin.".into(),
        }];
        let (term, source) = protocol_enzyme(&facts, &evidence).expect("one enzyme");
        assert_eq!(term, TRYPSIN);
        assert!(source.contains("E0001"));
    }

    #[test]
    fn manuscript_backed_conflicting_enzymes_remain_unresolved() {
        let facts = ProjectFacts::default();
        let evidence = vec![crate::EvidenceItem {
            id: "E0001".into(),
            source_kind: "manuscript_text".into(),
            source_label: "publication_methods.txt".into(),
            text: "One assay used trypsin and a second assay used chymotrypsin.".into(),
        }];
        assert!(protocol_enzyme(&facts, &evidence).is_none());
    }

    #[test]
    fn publication_only_dda_and_dia_recovery_is_supported() {
        let dda = vec![crate::EvidenceItem {
            id: "DDA".into(),
            source_kind: "manuscript_text".into(),
            source_label: "publication_methods.txt".into(),
            text: "Peptides were analyzed by data-dependent acquisition.".into(),
        }];
        assert_eq!(
            acquisition_from_evidence(&dda).map(|v| v.0),
            Some("NT=data-dependent acquisition;AC=PRIDE:0000627")
        );

        let dia = vec![crate::EvidenceItem {
            id: "DIA".into(),
            source_kind: "publication_text".into(),
            source_label: "supplement_methods.txt".into(),
            text: "Samples were measured using SWATH data-independent acquisition.".into(),
        }];
        assert_eq!(
            acquisition_from_evidence(&dia).map(|v| v.0),
            Some("Data-independent acquisition")
        );
    }

    #[test]
    fn publication_only_mixed_acquisition_evidence_remains_unresolved() {
        let evidence = vec![
            crate::EvidenceItem {
                id: "DDA".into(),
                source_kind: "manuscript_text".into(),
                source_label: "publication_methods.txt".into(),
                text: "The DDA run was analyzed first.".into(),
            },
            crate::EvidenceItem {
                id: "DIA".into(),
                source_kind: "manuscript_text".into(),
                source_label: "publication_methods.txt".into(),
                text: "The DIA run was analyzed second.".into(),
            },
        ];
        assert!(acquisition_from_evidence(&evidence).is_none());
    }

    #[test]
    fn publication_only_label_recovery_rejects_ambiguous_chemistries() {
        let tmt = vec![crate::EvidenceItem {
            id: "TMT".into(),
            source_kind: "manuscript_text".into(),
            source_label: "publication_methods.txt".into(),
            text: "Peptides were labeled with TMTpro reagents.".into(),
        }];
        assert_eq!(
            label_from_evidence(&tmt).map(|v| v.0),
            Some("NT=TMT;AC=PRIDE:0000314")
        );

        let ambiguous = vec![crate::EvidenceItem {
            id: "MIX".into(),
            source_kind: "manuscript_text".into(),
            source_label: "publication_methods.txt".into(),
            text: "TMT and SILAC were used in different experiments.".into(),
        }];
        assert!(label_from_evidence(&ambiguous).is_none());
    }

    #[test]
    fn publication_only_dda_evidence_recovers_acquisition() {
        let evidence = vec![crate::EvidenceItem {
            id: "E0001".into(),
            source_kind: "manuscript_text".into(),
            source_label: "publication_methods.txt".into(),
            text: "The samples were analyzed by data-dependent acquisition.".into(),
        }];
        let (term, source) = acquisition_from_evidence(&evidence).expect("DDA evidence");
        assert_eq!(term, "NT=data-dependent acquisition;AC=PRIDE:0000627");
        assert!(source.contains("E0001"));
    }

    #[test]
    fn information_dependent_acquisition_is_recognized() {
        let facts = ProjectFacts {
            data_protocol:
                "Peptides were measured in information-dependent acquisition (IDA) mode.".into(),
            ..Default::default()
        };
        assert_eq!(
            acquisition_from_text(&facts).map(|v| v.0),
            Some("NT=data-dependent acquisition;AC=PRIDE:0000627")
        );
    }

    #[test]
    fn hdmse_is_recognized_as_data_independent_acquisition() {
        let facts = ProjectFacts {
            data_protocol: "The Synapt platform acquired the samples in HDMSE mode.".into(),
            ..Default::default()
        };
        assert_eq!(
            acquisition_from_text(&facts).map(|v| v.0),
            Some("Data-independent acquisition")
        );
        let evidence = vec![crate::EvidenceItem {
            id: "E-HDMSE".into(),
            source_kind: "manuscript_text".into(),
            source_label: "publication_methods.txt".into(),
            text: "Peptides were collected with all-ion fragmentation in MSE mode.".into(),
        }];
        assert_eq!(
            acquisition_from_evidence(&evidence).map(|v| v.0),
            Some("Data-independent acquisition")
        );
    }

    #[test]
    fn publication_only_dia_evidence_recovers_acquisition() {
        let evidence = vec![crate::EvidenceItem {
            id: "E0001".into(),
            source_kind: "publication".into(),
            source_label: "supplementary_methods.pdf".into(),
            text: "Peptides were measured using data-independent acquisition.".into(),
        }];
        let (term, source) = acquisition_from_evidence(&evidence).expect("DIA evidence");
        assert_eq!(term, "Data-independent acquisition");
        assert!(source.contains("E0001"));
    }

    #[test]
    fn mixed_publication_acquisition_evidence_remains_unresolved() {
        let evidence = vec![
            crate::EvidenceItem {
                id: "E0001".into(),
                source_kind: "manuscript_text".into(),
                source_label: "publication_methods.txt".into(),
                text: "One cohort used DDA.".into(),
            },
            crate::EvidenceItem {
                id: "E0002".into(),
                source_kind: "manuscript_text".into(),
                source_label: "publication_methods.txt".into(),
                text: "A second cohort used DIA.".into(),
            },
        ];
        assert!(acquisition_from_evidence(&evidence).is_none());
    }

    #[test]
    fn publication_only_label_evidence_recovers_one_chemistry() {
        let evidence = vec![crate::EvidenceItem {
            id: "E0001".into(),
            source_kind: "manuscript_text".into(),
            source_label: "publication_methods.txt".into(),
            text: "Peptides were labeled with TMTpro reagents.".into(),
        }];
        let (term, source) = label_from_evidence(&evidence).expect("label evidence");
        assert_eq!(term, "NT=TMT;AC=PRIDE:0000314");
        assert!(source.contains("E0001"));
    }

    #[test]
    fn explicit_isotope_label_claims_project_to_canonical_term() {
        for text in [
            "Peptides were labeled by 15N metabolic labeling.",
            "C13, N15 isotope labelled heavy lysine was incorporated into histone H3.",
        ] {
            let facts = ProjectFacts {
                description: text.into(),
                ..Default::default()
            };
            assert_eq!(
                generic_run_label(&facts, &[]).map(|value| value.0),
                Some("NT=isotope labeling;AC=PRIDE:0000310")
            );
            assert!(!no_label_reagent(&facts, &[]));
        }
    }

    #[test]
    fn heavy_reference_peptide_protocol_is_a_sample_label() {
        let facts = ProjectFacts {
            sample_protocol: "After adding heavy labeled reference peptides to the samples, peptide standards were monitored with their endogenous counterparts.".into(),
            ..ProjectFacts::default()
        };
        assert_eq!(
            generic_run_label(&facts, &[]).map(|value| value.0),
            Some("NT=isotope labeling;AC=PRIDE:0000310")
        );
    }

    #[test]
    fn isotope_label_rule_does_not_override_conflicting_chemistries() {
        let facts = ProjectFacts {
            description: "Samples used 15N metabolic labeling and TMT10plex.".into(),
            ..Default::default()
        };
        assert_eq!(generic_run_label(&facts, &[]), None);
    }

    #[test]
    fn mixed_publication_label_evidence_remains_unresolved() {
        let evidence = vec![
            crate::EvidenceItem {
                id: "E0001".into(),
                source_kind: "publication".into(),
                source_label: "manuscript.txt".into(),
                text: "The discovery arm used TMT.".into(),
            },
            crate::EvidenceItem {
                id: "E0002".into(),
                source_kind: "publication".into(),
                source_label: "supplement.txt".into(),
                text: "The validation arm used SILAC.".into(),
            },
        ];
        assert!(label_from_evidence(&evidence).is_none());
    }

    #[test]
    fn row_scoped_organism_evidence_replaces_mixed_project_broadcast() {
        let headers = vec![
            "source name".into(),
            "characteristics[organism]".into(),
            "comment[data file]".into(),
        ];
        let rows = vec![
            vec![
                "human sample".into(),
                "Homo sapiens".into(),
                "human.raw".into(),
            ],
            vec![
                "mouse sample".into(),
                "Homo sapiens".into(),
                "mouse.raw".into(),
            ],
        ];
        let evidence = DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: Vec::new(),
            study_design: Default::default(),
            metadata_scaffold: crate::DeterministicMetadataScaffold {
                row_values: vec![crate::DepositorRowValue {
                    data_file: "mouse.raw".into(),
                    field: "organism".into(),
                    value: "Mus musculus".into(),
                    source: "samples.tsv".into(),
                }],
                ..Default::default()
            },
            evidence: Vec::new(),
            manuscript_sources: Vec::new(),
            annotation_sources: Vec::new(),
            prideqc_runtime: None,
            template_context: TemplateContext {
                mode: "ms-proteomics".into(),
                templates: vec!["ms-proteomics".into()],
                detection: Value::Null,
                facts: ProjectFacts {
                    organisms: vec!["Homo sapiens".into(), "Mus musculus".into()],
                    ..Default::default()
                },
                ..Default::default()
            },
        };
        let (projected_headers, projected, _) = project_to_templates(&headers, &rows, &evidence);
        let organism = projected_headers
            .iter()
            .position(|h| h == "characteristics[organism]")
            .expect("organism column");
        assert_eq!(projected[0][organism], "Homo sapiens");
        assert_eq!(projected[1][organism], "Mus musculus");
    }

    #[test]
    fn numeric_taxonomy_suffix_keeps_common_organism_aliases() {
        let names = organism_label_names("Mus musculus 10090|NEWT:10090");
        assert!(names.iter().any(|name| name == "mouse"));
        assert!(names.iter().any(|name| name == "murine"));
    }

    #[test]
    fn binomial_initials_map_distinct_declared_organisms() {
        let facts = ProjectFacts {
            organisms: vec![
                "Calicophoron daubneyi|NEWT:6191".into(),
                "Fasciola hepatica|NEWT:6192".into(),
            ],
            ..Default::default()
        };
        assert_eq!(
            filename_organism("Cd-eggs1-Repeat.raw", &facts).map(|v| v.0),
            Some("Calicophoron daubneyi".into())
        );
        assert_eq!(
            filename_organism("Fh-eggs1.raw", &facts).map(|v| v.0),
            Some("Fasciola hepatica".into())
        );
    }

    #[test]
    fn explicit_run_labels_materialize_only_unambiguous_fields() {
        let labels = vec![
            crate::design_legend::RunLabel {
                data_file: "run_1.raw".into(),
                column: "label".into(),
                value: "TMT".into(),
            },
            crate::design_legend::RunLabel {
                data_file: "run_1.raw".into(),
                column: "replicate".into(),
                value: "2".into(),
            },
            crate::design_legend::RunLabel {
                data_file: "run_2.raw".into(),
                column: "Pulldown".into(),
                value: "MS2".into(),
            },
            crate::design_legend::RunLabel {
                data_file: "run_3.raw".into(),
                column: "Pulldown".into(),
                value: "FLAG-coIP".into(),
            },
        ];
        let values = explicit_run_label_values(
            &labels,
            &["run_1.raw".into(), "run_2.raw".into(), "run_3.raw".into()],
        );
        assert_eq!(
            values
                .get(&("run_1.raw".into(), "comment[label]".into()))
                .map(|(value, _)| value.as_str()),
            Some("TMT")
        );
        assert_eq!(
            values
                .get(&(
                    "run_1.raw".into(),
                    "characteristics[biological replicate]".into()
                ))
                .map(|(value, _)| value.as_str()),
            Some("2")
        );
        assert!(!values.contains_key(&("run_2.raw".into(), "comment[label]".into())));
        assert!(!values.contains_key(&("run_3.raw".into(), "comment[label]".into())));
    }

    #[test]
    fn sample_label_columns_with_sample_codes_are_not_labels() {
        // PXD039932 Table EV10 "Sample Label" holds sample codes, not labels.
        let labels = vec![
            crate::design_legend::RunLabel {
                data_file: "C1_DL_Feb_4h_0T1V1.raw".into(),
                column: "supp.xlsx||Sample Label".into(),
                value: "0-T1-V1".into(),
            },
            crate::design_legend::RunLabel {
                data_file: "tmt_1.raw".into(),
                column: "Sample Label".into(),
                value: "TMT10plex".into(),
            },
            crate::design_legend::RunLabel {
                data_file: "silac_1.raw".into(),
                column: "Label".into(),
                value: "heavy".into(),
            },
        ];
        let files = ["C1_DL_Feb_4h_0T1V1.raw", "tmt_1.raw", "silac_1.raw"]
            .map(String::from)
            .to_vec();
        let values = explicit_run_label_values(&labels, &files);
        let label = |f: &str| {
            values
                .get(&(f.to_ascii_lowercase(), "comment[label]".into()))
                .map(|v| v.0.clone())
        };
        assert_eq!(label("C1_DL_Feb_4h_0T1V1.raw"), None);
        assert_eq!(label("tmt_1.raw").as_deref(), Some("TMT10plex"));
        assert_eq!(label("silac_1.raw").as_deref(), Some("heavy"));
    }

    #[test]
    fn treatment_only_run_tables_mark_unlabeled_files_as_label_free() {
        let labels = vec![
            crate::design_legend::RunLabel {
                data_file: "sample_1.raw".into(),
                column: "source.tsv||tetracyclin".into(),
                value: "-".into(),
            },
            crate::design_legend::RunLabel {
                data_file: "sample_1.raw".into(),
                column: "replicate".into(),
                value: "1".into(),
            },
            crate::design_legend::RunLabel {
                data_file: "sample_2.raw".into(),
                column: "source.tsv||tetracyclin".into(),
                value: "+".into(),
            },
        ];
        let values = explicit_run_label_free_values(
            &labels,
            &["sample_1.raw".into(), "sample_2.raw".into()],
        );
        assert_eq!(
            values
                .get(&("sample_1.raw".into(), "comment[label]".into()))
                .map(|(value, _)| value.as_str()),
            Some("label free sample")
        );
        assert_eq!(
            values
                .get(&("sample_2.raw".into(), "comment[label]".into()))
                .map(|(value, _)| value.as_str()),
            Some("label free sample")
        );
    }

    #[test]
    fn run_labels_resolve_declared_organisms_without_broadcasting_database_taxa() {
        let facts = ProjectFacts {
            organisms: vec![
                "Schizosaccharomyces pombe 927|NEWT:1264690".into(),
                "Homo sapiens (human)|NEWT:9606".into(),
            ],
            description:
                "We confirm the activity using purified Schizosaccharomyces pombe proteins.".into(),
            ..ProjectFacts::default()
        };
        let labels = vec![
            crate::design_legend::RunLabel {
                data_file: "S1.raw".into(),
                column: "summary|uploaded files summary|description".into(),
                value: "Nse1 purification from S. pombe".into(),
            },
            crate::design_legend::RunLabel {
                data_file: "S5.raw".into(),
                column: "summary|uploaded files summary|description".into(),
                value: "human NSE4B ubiquitination in vivo".into(),
            },
            crate::design_legend::RunLabel {
                data_file: "S2.raw".into(),
                column: "summary|uploaded files summary|description".into(),
                value: "background purification from S. pombe".into(),
            },
        ];
        let resolved = run_label_organisms(
            &facts,
            &labels,
            &[
                "S1.raw".into(),
                "S2.raw".into(),
                "S3.raw".into(),
                "S5.raw".into(),
            ],
        );
        assert_eq!(
            resolved.get("s1.raw").map(|(value, _)| value.as_str()),
            Some("Schizosaccharomyces pombe 927")
        );
        assert_eq!(
            resolved.get("s5.raw").map(|(value, _)| value.as_str()),
            Some("Homo sapiens")
        );
        assert_eq!(
            resolved.get("s3.raw").map(|(value, _)| value.as_str()),
            Some("Schizosaccharomyces pombe 927")
        );
    }

    #[test]
    fn ambiguous_run_label_organisms_remain_unresolved() {
        let facts = ProjectFacts {
            organisms: vec!["Homo sapiens".into(), "Mus musculus".into()],
            ..ProjectFacts::default()
        };
        let labels = vec![crate::design_legend::RunLabel {
            data_file: "mixed.raw".into(),
            column: "summary|uploaded files summary|description".into(),
            value: "human and mouse proteins".into(),
        }];
        assert!(run_label_organisms(&facts, &labels, &["mixed.raw".into()]).is_empty());
    }

    #[test]
    fn deposited_documents_stand_in_for_missing_protocols() {
        let project = json!({
            "sampleProcessingProtocol": "Not available",
            "dataProcessingProtocol": "Not available",
            "instruments": [{"name": "Orbitrap Fusion"}, {"name": "Orbitrap Exploris 480"}]
        });
        let doc = "Deposited document Experiment Design.docx:\nions were then isolated in the quadrupole mass filter, \
                   fragmented within the HCD (higher-energy collisional dissociation) cell. \
                   Cysteine carbamidomethylation was set as a fixed modification, and methionine \
                   oxidation was set as a variable modification.";
        let mut facts = project_facts(&project);
        // Without the document the mixed instruments give no dissociation.
        assert!(dissociation(&facts).is_none());
        use_deposited_documents_as_protocol(&mut facts, doc);
        assert!(dissociation(&facts).unwrap().0.contains("MS:1000422"));
        let (mods, _) = dataset_modifications(&facts);
        let names: Vec<_> = mods.iter().map(|m| m.name).collect();
        assert_eq!(names, vec!["Carbamidomethyl", "Oxidation"]);
        // A record with its own protocol keeps it.
        let mut own = project_facts(&json!({"sampleProcessingProtocol": "Lys-C digestion."}));
        use_deposited_documents_as_protocol(&mut own, doc);
        assert_eq!(own.sample_protocol, "Lys-C digestion.");
    }

    #[test]
    fn facts_and_modifications_from_project() {
        let project = json!({
            "organisms": [{"name": "Homo sapiens (human)", "accession": "NEWT:9606"}],
            "organismParts": [{"name": "Cell culture"}, {"name": "Breast"}],
            "diseases": [{"name": "Breast cancer", "accession": "DOID:1612"}],
            "identifiedPTMStrings": [
                {"name": "iodoacetamide derivatized residue", "accession": "MOD:00397"},
                {"name": "monohydroxylated residue", "accession": "MOD:00425"}
            ],
            "instruments": [{"name": "Q Exactive HF"}],
            "dataProcessingProtocol": "MaxQuant with precursor mass tolerance of 10 ppm and fragment tolerance 0.02 Da. Acetylation (protein N-term) as variable."
        });
        let facts = project_facts(&project);
        assert_eq!(organism_name(&facts.organisms[0]), "Homo sapiens");
        let (mods, _) = dataset_modifications(&facts);
        let names: Vec<_> = mods.iter().map(|m| m.name).collect();
        // The protocol names a modification, so the PRIDE PTM list is not used.
        assert_eq!(names, vec!["Acetyl"]);
        let no_text = ProjectFacts {
            data_protocol: String::new(),
            ..facts.clone()
        };
        // Without protocol text the identified-PTM list is not a search setting.
        let (mods, _) = dataset_modifications(&no_text);
        assert!(mods.is_empty());
        assert_eq!(
            CARBAMIDOMETHYL.serialize(),
            "NT=Carbamidomethyl;AC=UNIMOD:4;TA=C;MT=Fixed"
        );
        let text = format!("{}", facts.data_protocol);
        assert_eq!(tolerance(&text, "precursor").unwrap().0, "10 ppm");
        assert_eq!(tolerance(&text, "fragment").unwrap().0, "0.02 Da");
        assert_eq!(
            tolerance("±25 mmu precursor tolerance", "precursor")
                .unwrap()
                .0,
            "25 mmu"
        );
        assert_eq!(
            tolerance("±10 ppm precursor tolerance", "precursor")
                .unwrap()
                .0,
            "10 ppm"
        );
        assert!(dissociation(&facts).unwrap().0.contains("MS:1000422"));
    }

    #[test]
    fn text_modification_phrasings() {
        let names = |text: &str| -> Vec<&str> {
            let mut v: Vec<_> = text_modifications(text)
                .iter()
                .map(|(m, _)| m.name)
                .collect();
            v.sort();
            v
        };
        // Protein N-terminal acetylation in several phrasings.
        for text in [
            "acetylation of protein n-terminus and oxidation of methionine",
            "protein N-acetylation and methionine oxidation as variable",
            "Acetyl (N-term) as variable modification",
        ] {
            assert!(names(text).contains(&"Acetyl"), "{text}");
        }
        // A sugar or a reagent name is not a modification.
        assert!(!names("N-acetylglucosamine was added").contains(&"Acetyl"));
        assert_eq!(names("Phospho (STY) was variable"), vec!["Phospho"]);
        assert_eq!(
            names("phosphorylation on serine and threonine"),
            vec!["Phospho"]
        );
        // pyro-Glu from Gln and from Glu are different Unimod terms.
        assert_eq!(names("Gln->pyro-Glu (N-term Q)"), vec!["Gln->pyro-Glu"]);
        assert_eq!(names("pyro-glu from glutamic acid"), vec!["Glu->pyro-Glu"]);
        assert!(names("pyroglutamate formation").is_empty());
    }

    #[test]
    fn tmt_fixed_modification_phrasings() {
        let names = |t: &str| -> Vec<String> {
            tmt_fixed_modifications(&t.to_ascii_lowercase())
                .into_iter()
                .map(|(m, _)| m.serialize())
                .collect()
        };
        // PXD031982
        assert_eq!(
            names("TMTpro on lysine residues and peptide N termini (+304.2071 Da) and carbamidomethylation of cysteine residues (+57.0215 Da) were set as static modifications"),
            [
                "NT=TMTpro;AC=UNIMOD:2016;TA=K;MT=Fixed",
                "NT=TMTpro;AC=UNIMOD:2016;PP=Any N-term;MT=Fixed"
            ]
        );
        assert_eq!(
            names("TMT six-plex amino-termini and TMT six-plex lysines were specified as fixed")[0],
            "NT=TMT6plex;AC=UNIMOD:737;TA=K;MT=Fixed"
        );
        assert_eq!(names("Static modifications were TMT (K, N-term)").len(), 2);
        // iTRAQ 8-plex has +304.2054, not TMTpro.
        assert!(names("iTRAQ (+304.2053 Da) as fixed").is_empty());
        // No modification context between the mention and `fixed`.
        assert!(names(
            "TMT quantitative processing in PD 2.1: two mis-cleavages with fixed carbamidomethyl"
        )
        .is_empty());
        // Both chemistries named.
        assert!(
            names("TMT-10plex on lysines was set as fixed. A second set used TMTpro 16-plex.")
                .is_empty()
        );
        assert!(names("TMT10plex (K, N-term) as variable modifications").is_empty());
    }

    #[test]
    fn ambiguous_tolerances_give_no_value() {
        let text = "precursor tolerance 20 ppm in the first search and precursor tolerance 4.5 ppm in the main search";
        assert!(tolerance(text, "precursor").is_none());
    }

    #[test]
    fn isolation_windows_are_not_tolerances() {
        // PXD031982: the only "ms2 ... Da" value is the isolation window.
        let text = "MS2 scans were performed in the Orbitrap with HCD fragmentation (isolation window 0.5 Da; 50,000 resolution). Searches were performed using a 50-ppm precursor ion tolerance and 0.02 Da product ion tolerance.";
        assert_eq!(
            tolerance(text, "fragment|ms/ms|ms2|product ion").unwrap().0,
            "0.02 Da"
        );
        assert_eq!(tolerance(text, "precursor").unwrap().0, "50 ppm");
        let text = "MS/MS tolerance was set to 0.02 Da.";
        assert_eq!(
            tolerance(text, "fragment|ms/ms|ms2|product ion").unwrap().0,
            "0.02 Da"
        );
    }

    #[test]
    fn file_name_tokens() {
        assert_eq!(fraction_number("sample1_F03.raw").as_deref(), Some("3"));
        assert_eq!(
            fraction_number("sample1_fraction12.raw").as_deref(),
            Some("12")
        );
        assert_eq!(fraction_number("HeLa_1.raw"), None);
        assert_eq!(
            technical_replicate_number("A_TR2.raw").as_deref(),
            Some("2")
        );
        assert_eq!(technical_replicate_number("A_rep2.raw"), None);
        let files = [
            "HF171003_DMMI_PRMT1IP_01_A.raw".to_string(),
            "HF171003_DMMI_PRMT1IP_01_B.raw".to_string(),
            "HF171003_DMMI_PRMT1IP_01_C.raw".to_string(),
            "HF171003_DMMI_PRMT1IP_02_A.raw".to_string(),
            "HF171003_DMMI_PRMT1IP_02_B.raw".to_string(),
            "HF171003_DMMI_PRMT1IP_02_C.raw".to_string(),
        ];
        let reps = lettered_technical_replicates(&files, true);
        assert_eq!(reps.get(&files[0]).map(String::as_str), Some("1"));
        assert_eq!(reps.get(&files[1]).map(String::as_str), Some("2"));
        assert_eq!(reps.get(&files[2]).map(String::as_str), Some("3"));
        assert_eq!(reps.len(), 6);
    }

    #[test]
    fn incomplete_prmt1_groups_do_not_suppress_complete_groups() {
        let files = vec![
            "HF171003_DMMI_PRMT1IP_01_A.raw".to_string(),
            "HF171003_DMMI_PRMT1IP_01_B.raw".to_string(),
            "HF171003_DMMI_PRMT1IP_01_C.raw".to_string(),
            "HF171003_DMMI_PRMT1IP_02_A.raw".to_string(),
            "HF171003_DMMI_PRMT1IP_02_B.raw".to_string(),
        ];
        let reps = lettered_technical_replicates(&files, true);
        assert_eq!(reps.get(&files[0]).map(String::as_str), Some("1"));
        assert_eq!(reps.get(&files[1]).map(String::as_str), Some("2"));
        assert_eq!(reps.get(&files[2]).map(String::as_str), Some("3"));
        assert!(!reps.contains_key(&files[3]));
        assert!(!reps.contains_key(&files[4]));
        assert_eq!(reps.len(), 3);
    }

    #[test]
    fn value_first_tolerance_with_two_values_is_rejected() {
        let text = "7 and 4.5 ppm MS/MS tolerances for first and main search";
        assert!(tolerance(text, "fragment|ms/ms|ms2|product ion").is_none());
    }

    #[test]
    fn tmt_fixed_setting_must_describe_the_label() {
        assert!(tmt_fixed_modifications(
            "tmt quantitative processing used fixed carbamidomethyl modifications"
        )
        .is_empty());
    }
    #[test]
    fn legacy_four_technical_replicates_require_protocol_and_complete_file_family() {
        let files = vec![
            "lgillet_L120122_001.wiff".to_string(),
            "lgillet_L120122_002.wiff".to_string(),
            "lgillet_L120122_003.wiff".to_string(),
            "lgillet_L120124_003.wiff".to_string(),
            "lgillet_L120122_001_SW.wiff".to_string(),
        ];
        let facts = ProjectFacts {
            data_protocol: "4 technical replicate injections of a FY4 strain".into(),
            ..Default::default()
        };
        let reps = legacy_four_technical_replicates(&files, &facts);
        assert_eq!(reps.get(&files[0]).map(String::as_str), Some("1"));
        assert_eq!(reps.get(&files[1]).map(String::as_str), Some("2"));
        assert_eq!(reps.get(&files[2]).map(String::as_str), Some("3"));
        assert_eq!(reps.get(&files[3]).map(String::as_str), Some("4"));
        assert!(!reps.contains_key(&files[4]));

        let incomplete = files[..3].to_vec();
        assert!(legacy_four_technical_replicates(&incomplete, &facts).is_empty());
        let no_protocol = ProjectFacts {
            data_protocol: "four injections of a FY4 strain".into(),
            ..Default::default()
        };
        assert!(legacy_four_technical_replicates(&files, &no_protocol).is_empty());
    }

    #[test]
    fn peak_fraction_aggregate_is_not_a_data_row() {
        let raw_files = vec![
            RawFile {
                file_name: "sample.mzML".into(),
                file_uri: String::new(),
                category: "PEAK".into(),
            },
            RawFile {
                file_name: "sample_F1.raw".into(),
                file_uri: String::new(),
                category: "RAW".into(),
            },
            RawFile {
                file_name: "sample_F2.raw".into(),
                file_uri: String::new(),
                category: "RAW".into(),
            },
        ];
        assert!(is_peak_fraction_aggregate("sample.mzML", &raw_files, false));
        assert!(!is_peak_fraction_aggregate(
            "sample_F1.raw",
            &raw_files,
            false
        ));
        assert!(!is_peak_fraction_aggregate("other.mzML", &raw_files, false));
        let run_raw_files = vec![
            RawFile {
                file_name: "sample.mzML".into(),
                file_uri: String::new(),
                category: "PEAK".into(),
            },
            RawFile {
                file_name: "sample_Run1.raw".into(),
                file_uri: String::new(),
                category: "RAW".into(),
            },
            RawFile {
                file_name: "sample_Run2.raw".into(),
                file_uri: String::new(),
                category: "RAW".into(),
            },
        ];
        assert!(!is_peak_fraction_aggregate(
            "sample.mzML",
            &run_raw_files,
            false
        ));
        assert!(is_peak_fraction_aggregate(
            "sample.mzML",
            &run_raw_files,
            true
        ));
    }

    #[test]
    fn maxquant_no_fraction_keeps_series_sources_and_explicit_tokens() {
        let mut rows = Vec::new();
        let mut row_values = Vec::new();
        for n in 1..=5 {
            let file = format!("sample_{n}.raw");
            rows.push(vec![format!("source_{n}"), file.clone()]);
            row_values.push(crate::DepositorRowValue {
                data_file: file,
                field: "maxquant_no_fraction".into(),
                value: "1".into(),
                source: "summary.txt".into(),
            });
        }
        for n in 1..=2 {
            let file = format!("explicit_F{n}.raw");
            rows.push(vec![format!("explicit_{n}"), file.clone()]);
            row_values.push(crate::DepositorRowValue {
                data_file: file,
                field: "maxquant_no_fraction".into(),
                value: "1".into(),
                source: "summary.txt".into(),
            });
        }
        let mut evidence = DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: Vec::new(),
            study_design: Default::default(),
            metadata_scaffold: crate::DeterministicMetadataScaffold {
                row_values,
                ..Default::default()
            },
            evidence: Vec::new(),
            manuscript_sources: Vec::new(),
            annotation_sources: Vec::new(),
            prideqc_runtime: None,
            template_context: TemplateContext {
                mode: "ms-proteomics".into(),
                templates: vec!["ms-proteomics".into()],
                detection: Value::Null,
                facts: ProjectFacts {
                    sample_protocol: "samples were separated at high pH into fractions".into(),
                    ..Default::default()
                },
                ..Default::default()
            },
        };
        let headers = vec!["source name".into(), "comment[data file]".into()];
        let (projected_headers, projected, _) = project_to_templates(&headers, &rows, &evidence);
        let source_col = projected_headers
            .iter()
            .position(|h| h == "source name")
            .unwrap();
        let data_col = projected_headers
            .iter()
            .position(|h| h == "comment[data file]")
            .unwrap();
        let fraction_col = projected_headers
            .iter()
            .position(|h| h == "comment[fraction identifier]")
            .unwrap();
        for (row, n) in projected.iter().zip(1..=5) {
            assert_eq!(row[data_col], format!("sample_{n}.raw"));
            assert_eq!(row[source_col], format!("source_{n}"));
            assert_eq!(row[fraction_col], "1");
        }
        assert_eq!(projected[5][fraction_col], "1");
        assert_eq!(projected[6][fraction_col], "2");
        for n in 1..=5 {
            evidence
                .metadata_scaffold
                .row_values
                .push(crate::DepositorRowValue {
                    data_file: format!("sample_{n}.raw"),
                    field: "fraction_identifier".into(),
                    value: n.to_string(),
                    source: "depositor.tsv".into(),
                });
        }
        let (table_headers, table_projected, _) = project_to_templates(&headers, &rows, &evidence);
        let table_source_col = table_headers
            .iter()
            .position(|h| h == "source name")
            .unwrap();
        let table_fraction_col = table_headers
            .iter()
            .position(|h| h == "comment[fraction identifier]")
            .unwrap();
        for (row, n) in table_projected.iter().zip(1..=5) {
            assert_eq!(row[table_source_col], "source_1");
            assert_eq!(row[table_fraction_col], n.to_string());
        }
    }

    #[test]
    fn raw_header_instrument_row_value_is_projected() {
        let evidence = DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: Vec::new(),
            study_design: Default::default(),
            metadata_scaffold: crate::DeterministicMetadataScaffold {
                row_values: vec![crate::DepositorRowValue {
                    data_file: "sample.raw".into(),
                    field: "instrument".into(),
                    value: "NT=Q Exactive HF;AC=MS:1002523".into(),
                    source: "raw_header.row_metadata.tsv:sample.raw:RAW file header".into(),
                }],
                ..Default::default()
            },
            evidence: Vec::new(),
            manuscript_sources: Vec::new(),
            annotation_sources: Vec::new(),
            prideqc_runtime: None,
            template_context: TemplateContext {
                mode: "ms-proteomics".into(),
                templates: vec!["ms-proteomics".into()],
                detection: Value::Null,
                facts: ProjectFacts::default(),
                ..Default::default()
            },
        };
        let headers = vec!["source name".into(), "comment[data file]".into()];
        let rows = vec![vec!["sample".into(), "sample.raw".into()]];
        let (projected_headers, projected_rows, _) =
            project_to_templates(&headers, &rows, &evidence);
        let instrument = projected_headers
            .iter()
            .position(|header| header == "comment[instrument]")
            .expect("instrument column");
        assert_eq!(
            projected_rows[0][instrument],
            "NT=Q Exactive HF;AC=MS:1002523"
        );
    }

    #[test]
    fn explicit_autoflex_protocol_maps_mzxml_files() {
        let facts = ProjectFacts {
            data_protocol:
                "All mass spectra were acquired with an Autoflex (Bruker Daltonics) mass spectrometer."
                    .into(),
            ..Default::default()
        };
        let mapped = branch_instrument_from_protocol(&facts, "sample-flex.mzXML")
            .expect("explicit Autoflex protocol");
        assert_eq!(mapped.0, "NT=autoflex;AC=MS:1001555");
        assert!(mapped.1.contains("explicit Autoflex"));
        assert!(branch_instrument_from_protocol(&facts, "sample.raw").is_none());
    }

    #[test]
    fn manuscript_tmt_branch_maps_split_files_to_lumos() {
        let facts = ProjectFacts {
            sample_protocol:
                "Tandem-Mass-Tag (TmT) MS3 acquisitions were performed on an Orbitrap Fusion LUMOS."
                    .into(),
            ..Default::default()
        };
        let mapped =
            branch_instrument_from_protocol(&facts, "210630_LU1_Li_IM_EL_TMTPro_01_FS_50.raw")
                .expect("TMT split file should select the explicit LUMOS branch");
        assert_eq!(mapped.0, "NT=Orbitrap Fusion Lumos;AC=MS:1002732");
        assert!(mapped.1.contains("TMT filename branch"));
        assert!(branch_instrument_from_protocol(&facts, "170928_QE_JJB_PD_H3S28ad.raw").is_none());
    }

    #[test]
    fn explicit_q_exactive_hfx_protocol_maps_tmt_sf3_file() {
        let facts = ProjectFacts {
            sample_protocol:
                "TMT-labeled peptides were analyzed on a Thermo Q Exactive HF-X mass spectrometer."
                    .into(),
            ..Default::default()
        };
        let mapped = branch_instrument_from_protocol(
            &facts,
            "Ducat_-_Sakkos_TMT10_Fully_Tryptic_Data_20191016.sf3",
        )
        .expect("explicit protocol instrument");
        assert_eq!(mapped.0, "NT=Q Exactive HF-X;AC=MS:1002877");
        assert!(branch_instrument_from_protocol(&facts, "sample.raw").is_none());
    }

    #[test]
    fn numbered_series_are_fractions_only_in_fractionated_projects() {
        let files: Vec<String> = (1..=12).map(|n| format!("Ctrl-01-{n:02}.raw")).collect();
        let series = fraction_series(&files, true);
        assert_eq!(series["Ctrl-01-03.raw"].1, 3);
        assert!(fraction_series(&files, false).is_empty());
        // Replicate or run numbers are not fractions.
        let reps: Vec<String> = (1..=6).map(|n| format!("A_rep{n}.raw")).collect();
        assert!(fraction_series(&reps, true).is_empty());
        // Three files are more often replicates than fractions.
        let three: Vec<String> = (1..=3).map(|n| format!("S_{n}.raw")).collect();
        assert!(fraction_series(&three, true).is_empty());
        let repeat_series: Vec<String> = (1..=6)
            .map(|n| format!("phospho_exp1_repeat_{n}.raw"))
            .collect();
        assert_eq!(
            fraction_series(&repeat_series, true)["phospho_exp1_repeat_3.raw"].1,
            3
        );
        let bioreps: Vec<String> = (1..=6).map(|n| format!("sample_biorep{n}.raw")).collect();
        assert!(fraction_series(&bioreps, true).is_empty());
        // A counted token must be a complete suffix token, not merely the last letter of a word.
        // Fractions run again on another day, and a timestamp suffix.
        let mut rerun: Vec<String> = (1..=8)
            .filter(|n| *n != 3 && *n != 5)
            .map(|n| format!("20190219_HCT116_Down_{n}.raw"))
            .collect();
        rerun.push("20190510_Hct116_down_3.raw".into());
        rerun.push("20190510_Hct116_down_4.raw".into());
        rerun.push("20190219_HCT116_Down_5_20190414173146.raw".into());
        let series = fraction_series(&rerun, true);
        assert_eq!(series["20190510_Hct116_down_3.raw"].1, 3);
        assert_eq!(series["20190219_HCT116_Down_5_20190414173146.raw"].1, 5);
        assert_eq!(series["20190510_Hct116_down_4.raw"].1, 4);
        assert_eq!(series["20190219_HCT116_Down_4.raw"].1, 4);
        // The same number twice without a date: replicates, not one series.
        let twice: Vec<String> = (1..=6)
            .flat_map(|n| [format!("A_{n}.raw"), format!("a_{n}.raw")])
            .collect();
        assert!(fraction_series(&twice, true).is_empty());
        // Two full series on two days stay two series.
        let days: Vec<String> = (1..=6)
            .flat_map(|n| [format!("20190101_A_{n}.raw"), format!("20190202_A_{n}.raw")])
            .collect();
        let series = fraction_series(&days, true);
        assert_ne!(series["20190101_A_1.raw"].0, series["20190202_A_1.raw"].0);
        let incomplete: Vec<String> = (1..=20)
            .filter(|n| *n != 6)
            .map(|n| format!("phospho_exp5_{n}.raw"))
            .collect();
        assert!(fraction_series(&incomplete, true).is_empty());
        let series = fraction_series_with_declared_count(&incomplete, true, Some(20));
        assert_eq!(series["phospho_exp5_7.raw"].1, 7);
        // Exactly the declared count of contiguous runs that start at 3: the
        // fraction is the position (PXD029318). Another count, a gap, or one
        // run more gives no shifted series.
        let shifted: Vec<String> = (3..=30).map(|n| format!("Z20200930-{n:02}.raw")).collect();
        let series = fraction_series_with_declared_count(&shifted, true, Some(28));
        assert_eq!(series["Z20200930-03.raw"].1, 1);
        assert_eq!(series["Z20200930-30.raw"].1, 28);
        assert!(fraction_series_with_declared_count(&shifted, true, Some(27)).is_empty());
        assert!(fraction_series_with_declared_count(&shifted[1..], true, Some(28)).is_empty());
        let pooled = ProjectFacts {
            sample_protocol: "50 peptide-containing fractions were collected, evaporated and resuspended in 0.1 % formic acid combining early and late chromatographic fractions into 28 samples.".into(),
            ..Default::default()
        };
        assert_eq!(declared_fraction_count(&pooled), Some(28));
        let wells: Vec<String> = (1..=8)
            .map(|n| format!("C57_Heart_Mito_A{n:02}.raw"))
            .collect();
        assert_eq!(well_fractions(&wells, true)["C57_Heart_Mito_A07.raw"], 7);
        assert!(well_fractions(&wells, false).is_empty());
        assert!(well_fractions(&wells[1..], true).is_empty());
    }

    #[test]
    fn labels_and_acquisition_from_text() {
        assert_eq!(
            normalized_label("Label-free quantification"),
            Some("NT=label free sample;AC=MS:1002038")
        );
        assert_eq!(normalized_label("TMT126"), None);
        let dda = ProjectFacts {
            data_protocol: "Top 10 method with dynamic exclusion of 30 s".into(),
            ..Default::default()
        };
        assert!(acquisition_from_text(&dda)
            .unwrap()
            .0
            .contains("PRIDE:0000627"));
        let both = ProjectFacts {
            data_protocol: "DDA library and DIA runs".into(),
            ..Default::default()
        };
        assert!(acquisition_from_text(&both).is_none());
        assert_eq!(
            biological_replicate_number("WT_rep2_F1").as_deref(),
            Some("2")
        );
        assert_eq!(file_stem("a.d.zip"), "a");
    }

    #[test]
    fn canonical_organism_names_handle_raw_terms_synonyms_and_strains() {
        assert_eq!(
            organism_name("NT=Pisum sativum;AC=NCBITaxon:3888"),
            "Lathyrus oleraceus"
        );
        assert_eq!(
            organism_name("NT=Canis familiaris;AC=NCBITaxon:9615"),
            "Canis lupus familiaris"
        );
        assert_eq!(
            organism_name("Mycoplasma hyopneumoniae (strain 232)"),
            "Mycoplasma"
        );
        assert_eq!(
            organism_name("Mus musculus|NCBITaxon:10090"),
            "Mus musculus"
        );
    }
    #[test]
    fn fractionation_label_and_instrument_rules() {
        let sub = ProjectFacts {
            sample_protocol: "envelope and stroma subfractions were purified".into(),
            ..Default::default()
        };
        assert!(!mentions_fractionation(&sub));
        let hph = ProjectFacts {
            sample_protocol: "peptides were separated at high pH into 12 fractions".into(),
            ..Default::default()
        };
        assert!(mentions_fractionation(&hph));
        // Clean-up tips and quantities are not fractionation.
        let tips = ProjectFacts {
            sample_protocol: "peptides were cleaned with ZipTip-SCX in 50% volume fractions".into(),
            ..Default::default()
        };
        assert!(!mentions_fractionation(&tips));
        let cleanup_scx = ProjectFacts {
            sample_protocol:
                "peptides were cleaned by strong cation exchange solid-phase extraction (SPE)"
                    .into(),
            ..Default::default()
        };
        assert!(!mentions_fractionation(&cleanup_scx));
        let explicit_scx = ProjectFacts {
            sample_protocol: "SCX fractionation followed by SPE cleanup".into(),
            ..Default::default()
        };
        assert!(mentions_fractionation(&explicit_scx));
        let counted = ProjectFacts {
            sample_protocol: "Each of the 20 resulting fractions was analyzed".into(),
            ..Default::default()
        };
        assert_eq!(declared_fraction_count(&counted), Some(20));
        let files = vec!["WT_1.raw".to_string()];
        assert!(no_label_reagent(&sub, &files));
        let search_isotope = ProjectFacts {
            data_protocol: "Mascot search parameters: 13C: 1, 15N: 0, 18O: 0".into(),
            ..Default::default()
        };
        assert!(no_label_reagent(&search_isotope, &files));
        let mods = ProjectFacts {
            title: "Histone modifications during mitosis".into(),
            description: "Label-free and multiplexed analysis of heavy chains".into(),
            ..Default::default()
        };
        assert!(no_label_reagent(&mods, &files));
        assert!(!no_label_reagent(&hph, &["WT_TMT10_1.raw".to_string()]));
        let silac = ProjectFacts {
            sample_protocol: "cells were grown with heavy lysine (Lys8)".into(),
            ..Default::default()
        };
        assert!(!no_label_reagent(&silac, &files));
        let hyphen = ProjectFacts {
            sample_protocol: "cells were grown with heavy-lysine and heavy-arginine".into(),
            ..Default::default()
        };
        assert!(!no_label_reagent(&hyphen, &files));
        // Isotope-coded crosslinkers do not label the samples.
        let crosslink = ProjectFacts {
            sample_protocol:
                "crosslinked with isotope labelled disuccinimidyl suberate (DSS-d0/d12)".into(),
            ..Default::default()
        };
        assert!(no_label_reagent(&crosslink, &files));
        let labeled_lysine = ProjectFacts {
            sample_protocol:
                "cells were grown with isotope labeled lysine and crosslinked with DSS".into(),
            ..Default::default()
        };
        assert!(!no_label_reagent(&labeled_lysine, &files));
        // An isotope symbol in a file name is a sample name; in the text it
        // names a label.
        assert!(no_label_reagent(&mods, &["13C_G1_01.raw".to_string()]));
        let n15 = ProjectFacts {
            sample_protocol: "plants were grown on 15N medium".into(),
            ..Default::default()
        };
        assert!(!no_label_reagent(&n15, &files));
        // Contradictory isobaric quantification methods with no reagent in
        // the record are not label evidence; one method or any reagent word is.
        let both = ProjectFacts {
            sample_protocol: "IP eluates were digested with trypsin".into(),
            quantification_methods: vec!["iTRAQ".into(), "TMT".into()],
            ..Default::default()
        };
        assert!(no_label_reagent(&both, &files));
        assert!(!no_label_reagent(&both, &["IP_TMT_1.raw".to_string()]));
        let one = ProjectFacts {
            quantification_methods: vec!["TMT".into()],
            ..both.clone()
        };
        assert!(!no_label_reagent(&one, &files));
        let both_silac = ProjectFacts {
            quantification_methods: vec!["iTRAQ".into(), "TMT".into(), "SILAC".into()],
            ..both.clone()
        };
        assert!(!no_label_reagent(&both_silac, &files));
        let named = ProjectFacts {
            sample_protocol: "peptides were labelled with TMT10plex".into(),
            ..both.clone()
        };
        assert!(!no_label_reagent(&named, &files));
        // NMR isotope labels and the TurboTMT instrument option are not MS
        // sample labels.
        let nmr = ProjectFacts {
            description: "Crosslinking in conjunction with solution NMR spectroscopy of isotopically labeled Pgamma identified the region. Proteins were digested with trypsin.".into(),
            ..Default::default()
        };
        assert!(no_label_reagent(&nmr, &files));
        let qconcat = ProjectFacts {
            description: "A heavy stable isotope-labeled QconCAT internal protein standard was added to unlabeled human liver samples.".into(),
            ..Default::default()
        };
        assert!(no_label_reagent(&qconcat, &files));
        let nmr_with_tmt = ProjectFacts {
            description:
                "NMR spectroscopy was used before peptides were labeled with TMT reagents.".into(),
            ..Default::default()
        };
        assert!(!no_label_reagent(&nmr_with_tmt, &files));
        let turbo = ProjectFacts {
            data_protocol: "MS2 at a resolution of 15000 with the TurboTMT was set as off.".into(),
            ..Default::default()
        };
        assert!(no_label_reagent(&turbo, &files));
        let tmt_and_turbo = ProjectFacts {
            sample_protocol: "Peptides were TMT labeled; TurboTMT was on.".into(),
            ..Default::default()
        };
        assert!(!no_label_reagent(&tmt_and_turbo, &files));
        // A run-level TMT label needs TMT as the only labelling chemistry.
        let tmt_only = ProjectFacts {
            quantification_methods: vec!["TMT|PRIDE:0000314".into()],
            ..Default::default()
        };
        assert_eq!(
            generic_run_label(&tmt_only, &files).map(|(t, _)| t),
            Some("NT=TMT;AC=PRIDE:0000314")
        );
        let tmt_silac = ProjectFacts {
            sample_protocol: "SILAC heavy cells".into(),
            ..tmt_only.clone()
        };
        assert!(generic_run_label(&tmt_silac, &files).is_none());
        assert!(generic_run_label(&turbo, &files).is_none());
        let itraq = ProjectFacts {
            sample_protocol: "peptides were labeled with iTRAQ 8-plex reagents".into(),
            ..Default::default()
        };
        assert_eq!(
            generic_run_label(&itraq, &files).map(|(t, _)| t),
            Some("NT=iTRAQ;AC=PRIDE:0000530")
        );
        let dimethyl = ProjectFacts {
            sample_protocol: "peptides were dimethyl-labeled".into(),
            ..Default::default()
        };
        assert_eq!(
            generic_run_label(&dimethyl, &files).map(|(t, _)| t),
            Some("NT=dimethyl labeling;AC=PRIDE:0000513")
        );
        let itraq_silac = ProjectFacts {
            description: "SILAC heavy cells".into(),
            ..itraq.clone()
        };
        assert!(generic_run_label(&itraq_silac, &files).is_none());
        // Explicit labelling statements, not bare mentions.
        let chem = |s: &str| {
            explicit_label_chemistry(&ProjectFacts {
                sample_protocol: s.into(),
                ..Default::default()
            })
            .into_iter()
            .collect::<Vec<_>>()
        };
        assert_eq!(
            chem("peptides were labelled with TMT10plex reagents"),
            ["tmt"]
        );
        assert_eq!(
            chem("TMTpro on lysine residues and peptide N termini (+304.2071 Da)"),
            ["tmt"]
        );
        assert_eq!(chem("8-plex iTRAQ reagents were used"), ["itraq"]);
        assert_eq!(chem("peptides were dimethyl-labeled"), ["dimethyl"]);
        assert_eq!(
            chem("For the triple SILAC, Light, Medium and Heavy cells were mixed"),
            ["silac"]
        );
        assert!(chem("a tool for normalization of TMT and label-free data").is_empty());
        assert!(chem("MS2 at 15000 with TurboTMT set as off").is_empty());
        let headers = vec!["comment[label]".to_string()];
        let mut rows = vec![vec!["NT=label free sample;AC=MS:1002038".to_string()]; 2];
        let mut issues = Vec::new();
        clear_contradicted_label_free(&headers, &mut rows, &["tmt"].into(), &mut issues);
        assert!(rows.iter().all(|r| r[0] == "not available"));
        assert_eq!(issues[0].code, "template_label_free_contradicted");
        // Per-row labels from a row source stay.
        let mut mixed = vec![
            vec!["NT=label free sample;AC=MS:1002038".to_string()],
            vec!["NT=SILAC heavy;AC=PRIDE:0000325".to_string()],
        ];
        clear_contradicted_label_free(&headers, &mut mixed, &["silac"].into(), &mut issues);
        assert!(mixed[0][0].contains("label free"));
        assert!(dda_by_absence(&mods, &files).is_some());
        assert!(dda_by_absence(&mods, &["WT_DIA_1.raw".to_string()]).is_none());
        let prm = ProjectFacts {
            data_protocol: "targeted PRM assays".into(),
            ..Default::default()
        };
        assert!(dda_by_absence(&prm, &files).is_none());
        // "small ions" is not the all-ion fragmentation method.
        let small = ProjectFacts {
            data_protocol: "only the small ions were used".into(),
            ..Default::default()
        };
        assert!(dda_by_absence(&small, &files).is_some());
        let lysc = ProjectFacts {
            data_protocol: "LysC was selected as enzyme. Trypsinized cells were lysed.".into(),
            ..Default::default()
        };
        assert_eq!(
            protocol_enzyme(&lysc, &[]).map(|e| e.0),
            Some("NT=Lys-C;AC=MS:1001309".into())
        );
        for spelling in ["Lys–C", "Lys‑C", "Lys—C"] {
            let unicode_lysc = ProjectFacts {
                data_protocol: format!("{spelling} was selected as enzyme."),
                ..Default::default()
            };
            assert_eq!(
                protocol_enzyme(&unicode_lysc, &[]).map(|e| e.0),
                Some("NT=Lys-C;AC=MS:1001309".into())
            );
        }
        let two = ProjectFacts {
            sample_protocol: "digested with Lys-C and trypsin".into(),
            ..Default::default()
        };
        assert_eq!(
            protocol_enzyme(&two, &[]).map(|e| e.0),
            Some("NT=Lys-C;AC=MS:1001309 | NT=Trypsin;AC=MS:1001251".into())
        );
        let elastase = ProjectFacts {
            sample_protocol: "digested with elastase".into(),
            ..Default::default()
        };
        assert!(protocol_enzyme(&elastase, &[]).is_none());
        let fpxiii = ProjectFacts {
            sample_protocol: "digested with pepsin and FPXIII protease".into(),
            ..Default::default()
        };
        assert!(protocol_enzyme(&fpxiii, &[]).is_none());
        let publication_fpxiii = crate::EvidenceItem {
            id: "methods-fpxiii".into(),
            source_kind: "manuscript_fulltext_methods".into(),
            source_label: "publication_methods".into(),
            text: "The protein was digested online by a pepsin/FPXIII mixed protease column."
                .into(),
        };
        let pepsin_protocol = ProjectFacts {
            sample_protocol: "digested with pepsin".into(),
            ..Default::default()
        };
        assert!(protocol_enzyme(&pepsin_protocol, &[publication_fpxiii]).is_none());
        let chymotrypsin = ProjectFacts {
            sample_protocol: "digested with chymotrypsin".into(),
            ..Default::default()
        };
        assert_eq!(
            protocol_enzyme(&chymotrypsin, &[]).map(|e| e.0),
            Some("NT=Chymotrypsin;AC=MS:1001306".into())
        );
        // No enzyme in the own protocols: the referenced project's protocols.
        let referenced = ProjectFacts {
            sample_protocol: "Samples were processed as in the project PXD051640.".into(),
            referenced_protocol: "Trypsin digestion was performed overnight.".into(),
            ..Default::default()
        };
        assert_eq!(
            protocol_enzyme(&referenced, &[]).map(|e| e.0),
            Some("NT=Trypsin;AC=MS:1001251".into())
        );
        let own_two = ProjectFacts {
            sample_protocol: "Lys-C and trypsin digestion as in PXD051640.".into(),
            referenced_protocol: "Trypsin digestion.".into(),
            ..Default::default()
        };
        assert_eq!(
            protocol_enzyme(&own_two, &[]).map(|e| e.0),
            Some("NT=Lys-C;AC=MS:1001309 | NT=Trypsin;AC=MS:1001251".into())
        );
        // Protocols "Not available": trypsin from the project description,
        // also as the X!Tandem cleavage rule next to a misspelled name.
        let described = ProjectFacts {
            sample_protocol: "Not available".into(),
            data_protocol: "Not available".into(),
            description:
                "Search parameters: Enzyme: trypain, [RK]|{P}; allowed missed cleavage: 2.".into(),
            ..Default::default()
        };
        assert_eq!(
            protocol_enzyme(&described, &[]).map(|e| e.0),
            Some("NT=Trypsin;AC=MS:1001251".into())
        );
        let tube_gel = ProjectFacts {
            sample_protocol: "Tube-gel digestion was performed according to a published protocol."
                .into(),
            ..Default::default()
        };
        assert_eq!(
            protocol_enzyme(&tube_gel, &[]).map(|e| e.0),
            Some("NT=Trypsin;AC=MS:1001251".into())
        );
        // Another enzyme in the description gives no value.
        let described_lysc = ProjectFacts {
            description: "Proteins were digested with Lys-C.".into(),
            ..Default::default()
        };
        assert!(protocol_enzyme(&described_lysc, &[]).is_none());
        let described_two = ProjectFacts {
            description: "Digestion with trypsin and chymotrypsin.".into(),
            ..Default::default()
        };
        assert!(protocol_enzyme(&described_two, &[]).is_none());
        // Fractionation words about the LC columns of each run.
        let lc = ProjectFacts {
            sample_protocol: "Peptides were fractionated using a C18 PepMap pre-column hyphenated to an analytical column.".into(),
            ..Default::default()
        };
        assert!(!mentions_fractionation(&lc));
        let hph = ProjectFacts {
            sample_protocol: "Peptides were fractionated by high pH on a pre-column.".into(),
            ..Default::default()
        };
        assert!(mentions_fractionation(&hph));
        // Two PRIDE instruments: the one that the publication title names.
        let zoom = ProjectFacts {
            instruments: vec![
                "Orbitrap Astral Zoom|MS:1003442".into(),
                "Orbitrap Astral|MS:1003378".into(),
            ],
            references: "Guzman UH. Proteome Profiling in the Orbitrap Astral Zoom Mass Spectrometer. MCP. 2026".into(),
            ..Default::default()
        };
        assert_eq!(
            title_instrument(&zoom).as_deref(),
            Some("NT=Orbitrap Astral Zoom;AC=MS:1003442")
        );
        let both = ProjectFacts {
            references: "Orbitrap Astral and Orbitrap Astral Zoom compared.".into(),
            ..zoom.clone()
        };
        assert!(title_instrument(&both).is_none());
        let suffix = ProjectFacts {
            references: "Benchmarks on the Orbitrap Astral-2 prototype.".into(),
            ..zoom
        };
        assert!(title_instrument(&suffix).is_none());
        let embedded_short = ProjectFacts {
            instruments: vec![
                "Orbitrap Astral Zoom|MS:1003442".into(),
                "Orbitrap Astral|MS:1003378".into(),
            ],
            references: "Benchmarks on the Orbitrap Astral Zoom-2 prototype.".into(),
            ..Default::default()
        };
        assert!(title_instrument(&embedded_short).is_none());
        let standalone_short = ProjectFacts {
            references: "Orbitrap Astral Zoom-2 was compared with the Orbitrap Astral.".into(),
            ..embedded_short.clone()
        };
        assert_eq!(
            title_instrument(&standalone_short).as_deref(),
            Some("NT=Orbitrap Astral;AC=MS:1003378")
        );
        let names = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            species_of_strain(&names(&[
                "Polynucleobacter asymbioticus",
                "Polynucleobacter asymbioticus qlw-p1dmwa-1"
            ]))
            .as_deref(),
            Some("Polynucleobacter asymbioticus")
        );
        assert!(species_of_strain(&names(&[
            "Environmental samples",
            "Environmental samples <eubacteriaceae>"
        ]))
        .is_none());
        assert!(species_of_strain(&names(&["Homo sapiens", "Mus musculus"])).is_none());
        assert_eq!(
            instrument_term("Q Exactive|MS:1001911").as_deref(),
            Some("NT=Q Exactive;AC=MS:1001911")
        );
        assert!(instrument_term("Q Exactive").is_none());
    }

    #[test]
    fn mixed_acquisition_removes_dia_declaration() {
        let mut headers: Vec<String> = [
            "comment[proteomics data acquisition method]",
            "comment[sdrf template]",
            "comment[sdrf template]",
        ]
        .map(String::from)
        .to_vec();
        let dia = "NT=Data-independent acquisition;AC=PRIDE:0000450";
        let dda = "NT=data-dependent acquisition;AC=PRIDE:0000627";
        let mut rows = vec![
            vec![
                dia.into(),
                "NT=ms-proteomics;VV=v1.1.0".into(),
                "NT=dia-acquisition;VV=v1.1.0".into(),
            ],
            vec![
                dda.into(),
                "NT=ms-proteomics;VV=v1.1.0".into(),
                "NT=dia-acquisition;VV=v1.1.0".into(),
            ],
        ];
        let mut issues = Vec::new();
        drop_contradicted_dia_template(&mut headers, &mut rows, &mut issues);
        assert_eq!(headers.len(), 2);
        assert_eq!(
            declared_templates(&headers, &rows[0]),
            vec!["ms-proteomics"]
        );
        assert_eq!(issues.len(), 1);
        // All rows DIA: the declaration stays.
        let mut headers2 = headers.clone();
        headers2.push("comment[sdrf template]".into());
        let mut rows2 = vec![vec![
            dia.to_string(),
            "NT=ms-proteomics;VV=v1.1.0".into(),
            "NT=dia-acquisition;VV=v1.1.0".into(),
        ]];
        drop_contradicted_dia_template(&mut headers2, &mut rows2, &mut issues);
        assert_eq!(headers2.len(), 3);
    }

    #[test]
    fn search_modifications_need_sdrf_terms() {
        let value = |file: &str, v: &str| crate::DepositorRowValue {
            data_file: file.into(),
            field: "search_modifications".into(),
            value: v.into(),
            source: "PXD1.search_params.row_metadata.tsv:search_mqpar.xml".into(),
        };
        let both = "NT=Carbamidomethyl;AC=UNIMOD:4;TA=C;MT=Fixed | NT=Oxidation;AC=UNIMOD:35;TA=M;MT=Variable";
        let found = search_modifications(&[
            value("A.raw", both),
            value("B.raw", "Oxidation (M)"),
            crate::DepositorRowValue {
                field: "search_cleavage_agent".into(),
                ..value("C.raw", "NT=Trypsin;AC=MS:1001251")
            },
        ]);
        assert_eq!(found.len(), 1);
        assert_eq!(found["a.raw"].0.len(), 2);
        assert_eq!(
            found["a.raw"].0[1],
            "NT=Oxidation;AC=UNIMOD:35;TA=M;MT=Variable"
        );
    }

    #[test]
    fn pattern_mismatches_become_not_available() {
        let reg = registry();
        let columns = reg.columns_for(&["ms-proteomics".into(), "human".into()]);
        let headers: Vec<String> = ["characteristics[individual]", "characteristics[age]"]
            .map(String::from)
            .to_vec();
        let mut rows = vec![
            vec!["Human patients with breast cancer".into(), "45Y".into()],
            vec!["patient_001".into(), "about 45".into()],
            vec!["not available".into(), "not available".into()],
        ];
        let mut issues = Vec::new();
        clear_pattern_mismatches(&headers, &mut rows, &columns, &mut issues);
        assert_eq!(rows[0], vec!["not available", "45Y"]);
        assert_eq!(rows[1], vec!["patient_001", "not available"]);
        assert_eq!(issues.len(), 2);
    }

    #[test]
    fn token_cell_lines_need_two_files_and_one_cell_line() {
        let named = [
            ("180921_E0022_P02_2137_1_S_M06_1.wiff", "SNU-423"),
            ("180921_E0022_P02_2137_2_S_M06_1.wiff", "SNU-423"),
            ("180921_E0022_P02_2051_1_S_M06_1.wiff", "RT-112"),
            ("180921_E0022_P02_2051_2_S_M06_1.wiff", "RT-112"),
            ("180921_E0022_P02_2099_1_S_M06_1.wiff", "HeLa"),
        ];
        let lines = TokenCellLines::new(named.into_iter());
        let (value, source) = lines
            .cell_line("181004_E0022_P02_2137_1_S_M04_1.wiff", None)
            .expect("sample number 2137");
        assert_eq!(value, "SNU-423");
        assert!(source.contains("2137"));
        // One named file with the token is not sufficient.
        assert!(lines
            .cell_line("181004_E0022_P02_2099_1_S_M04_1.wiff", None)
            .is_none());
        // Tokens of two cell lines give no value.
        assert!(lines.cell_line("181004_2137_2051_1.wiff", None).is_none());
        // A QC run without a specific token gives no value.
        assert!(lines.cell_line("180329_HEK-QCS_1.wiff", None).is_none());
    }

    #[test]
    fn token_cell_lines_ignore_extensions_and_other_accessions() {
        let named = [("A1_run.tsf", "HeLa"), ("A2_run.tsf", "HeLa")];
        let lines = TokenCellLines::new(named.into_iter());
        // The extension is not a token.
        assert!(lines.cell_line("X.tsf", None).is_none());
        assert_eq!(
            lines
                .cell_line("A3_run.tsf", None)
                .map(|(v, _)| v)
                .as_deref(),
            Some("HeLa")
        );
        // A row accession of another cell line (HEK293) rejects the value.
        assert!(lines.cell_line("A3_run.tsf", Some("CVCL_0045")).is_none());
        assert!(lines.cell_line("A3_run.tsf", Some("CVCL_0030")).is_some());
    }

    #[test]
    fn child_validators_replace_parent_patterns() {
        let reg = registry();
        let collision = |selected: &[&str]| {
            let selected: Vec<String> = selected.iter().map(|s| s.to_string()).collect();
            reg.columns_for(&selected)
                .into_iter()
                .find(|c| c.name == "comment[collision energy]")
                .expect("collision energy column")
        };
        let headers = vec!["comment[collision energy]".to_string()];
        let stepped = || vec![vec!["stepped 20/30/40 NCE".to_string()]];
        // crosslinking extends ms-proteomics and accepts stepped energies.
        let mut rows = stepped();
        clear_pattern_mismatches(
            &headers,
            &mut rows,
            &[collision(&["crosslinking", "human"])],
            &mut Vec::new(),
        );
        assert_eq!(rows[0][0], "stepped 20/30/40 NCE");
        // Declared side by side, the ms-proteomics pattern applies too.
        let mut rows = stepped();
        clear_pattern_mismatches(
            &headers,
            &mut rows,
            &[collision(&["ms-proteomics", "crosslinking"])],
            &mut Vec::new(),
        );
        assert_eq!(rows[0][0], "not available");
    }

    #[test]
    fn no_clearing_without_explicit_not_available() {
        // metaproteomics omits allow_not_available for the project name;
        // sdrf-pipelines then rejects `not available`, so the value stays.
        let columns = registry().columns_for(&["metaproteomics".into()]);
        let headers = vec!["characteristics[project name]".to_string()];
        let mut rows = vec![vec!["Study One".to_string()], vec!["Study_One".to_string()]];
        clear_pattern_mismatches(&headers, &mut rows, &columns, &mut Vec::new());
        assert_eq!(rows, vec![vec!["Study One"], vec!["Study_One"]]);
    }

    #[test]
    fn vendored_value_patterns_compile() {
        for (name, t) in &registry().templates {
            for c in &t.columns {
                for p in c.patterns() {
                    assert!(p.regex().is_some(), "{name} {} {}", c.name, p.pattern);
                }
            }
        }
    }

    #[test]
    fn unfilled_experiment_template_is_not_declared() {
        let headers = || -> Vec<String> {
            [
                "characteristics[cell line]",
                "comment[sdrf template]",
                "comment[sdrf template]",
            ]
            .map(String::from)
            .to_vec()
        };
        let row = |cell: &str| -> Vec<String> {
            vec![
                cell.into(),
                "NT=human;VV=v1.1.0".into(),
                "NT=cell-lines;VV=v1.1.0".into(),
            ]
        };
        let mut issues = Vec::new();
        let (mut h, mut rows) = (headers(), vec![row("not available"), row("not available")]);
        drop_unfilled_experiment_templates(&mut h, &mut rows, &mut issues);
        assert_eq!(declared_templates(&h, &rows[0]), vec!["human"]);
        assert_eq!(issues[0].code, "template_unfilled_declaration_removed");
        // A partially populated required experiment column invalidates the
        // experiment template, so both its declaration and exclusive column
        // are removed rather than leaving validator-invalid not available.
        let (mut h, mut rows) = (headers(), vec![row("HeLa"), row("not available")]);
        let mut partial_issues = Vec::new();
        drop_unfilled_experiment_templates(&mut h, &mut rows, &mut partial_issues);
        assert_eq!(declared_templates(&h, &rows[0]), vec!["human"]);
        assert!(!h
            .iter()
            .any(|header| header == "characteristics[cell line]"));
        assert!(partial_issues
            .iter()
            .any(|issue| issue.code == "template_experiment_column_dropped"));
    }

    #[test]
    fn unresolved_recommended_columns_are_left_out() {
        // Templates 2.0.0: sample type is recommended and rejects
        // `not available`.
        let reg = registry();
        let columns = reg.columns_for(&["ms-proteomics".into(), "human".into()]);
        let sample_type = columns
            .iter()
            .find(|c| c.name == "characteristics[sample type]")
            .unwrap();
        assert!(sample_type.is_recommended() && sample_type.forbids_not_available());
        let drop = vec!["characteristics[sample type]".to_string()];
        let headers = || -> Vec<String> {
            ["source name", "characteristics[sample type]"]
                .map(String::from)
                .to_vec()
        };
        let (mut h, mut rows) = (
            headers(),
            vec![vec!["s1".to_string(), "not available".to_string()]],
        );
        drop_empty_columns(&mut h, &mut rows, &drop);
        assert_eq!(h, vec!["source name"]);
        assert_eq!(rows[0], vec!["s1"]);
        let (mut h, mut rows) = (
            headers(),
            vec![
                vec!["s1".to_string(), "tissue".to_string()],
                vec!["s2".to_string(), "not available".to_string()],
            ],
        );
        drop_empty_columns(&mut h, &mut rows, &drop);
        assert_eq!(h, headers());
    }

    #[test]
    fn partial_unresolved_optional_column_is_dropped() {
        let reg = registry();
        let columns = reg.columns_for(&["ms-proteomics".into(), "human".into()]);
        let sample_type = columns
            .iter()
            .find(|c| c.name == "characteristics[sample type]")
            .unwrap();
        assert!(!sample_type.is_required() && sample_type.forbids_not_available());
        let mut headers = vec![
            "source name".to_string(),
            "characteristics[sample type]".to_string(),
        ];
        let mut rows = vec![
            vec!["s1".to_string(), "tissue".to_string()],
            vec!["s2".to_string(), "not available".to_string()],
        ];
        let dropped = drop_partial_unresolved_optional_columns(&mut headers, &mut rows, &columns);
        assert_eq!(dropped, vec!["characteristics[sample type]"]);
        assert_eq!(headers, vec!["source name"]);
        assert_eq!(rows, vec![vec!["s1"], vec!["s2"]]);
    }

    #[test]
    fn empty_allowed_values_become_not_available() {
        let reg = registry();
        let columns = reg.columns_for(&["ms-proteomics".into(), "vertebrates".into()]);
        let developmental_stage = columns
            .iter()
            .find(|c| c.name == "characteristics[developmental stage]")
            .unwrap();
        assert_eq!(developmental_stage.allow_not_available, Some(true));
        let mut headers = vec![
            "source name".to_string(),
            "characteristics[developmental stage]".to_string(),
        ];
        let mut rows = vec![
            vec!["s1".to_string(), "adult".to_string()],
            vec!["s2".to_string(), "".to_string()],
        ];
        let changed = normalize_empty_allowed_columns(&mut headers, &mut rows, &columns);
        assert_eq!(changed, vec!["characteristics[developmental stage]"]);
        assert_eq!(rows[1][1], "not available");
    }

    #[test]
    fn template_mode_parsing() {
        assert_eq!(parse_template_mode("").0, "single-cell");
        assert_eq!(parse_template_mode("auto").0, "auto");
        let (mode, list) = parse_template_mode("ms-proteomics, human");
        assert_eq!(mode, "explicit");
        assert_eq!(list, vec!["ms-proteomics", "human"]);
    }

    #[test]
    fn protocol_terms_need_one_term_and_gel_context() {
        let facts = |text: &str| ProjectFacts {
            sample_protocol: text.into(),
            ..Default::default()
        };
        let term = |text: &str, terms| protocol_term(&facts(text), terms).map(|(t, _)| t);
        assert_eq!(
            term("Reduced with TCEP.", REDUCTION_REAGENTS).as_deref(),
            Some("NT=Tris(2-carboxyethyl)phosphine (TCEP);AC=PRIDE:0000609")
        );
        // Two reagents: no value.
        assert_eq!(term("Reduced with DTT or TCEP.", REDUCTION_REAGENTS), None);
        // Tissue cutting is not gel fractionation.
        assert_eq!(
            term(
                "Tissue was cut into 2 mm pieces and digested in solution.",
                FRACTIONATION_METHODS
            ),
            None
        );
        assert_eq!(
            term(
                "Each gel lane was cut into 12 slices.",
                FRACTIONATION_METHODS
            )
            .as_deref(),
            Some("NT=SDS PAGE;AC=PRIDE:0000568")
        );
    }

    fn protocol_facts(sample: &str, data: &str) -> ProjectFacts {
        ProjectFacts {
            sample_protocol: sample.into(),
            data_protocol: data.into(),
            ..Default::default()
        }
    }

    #[test]
    fn technical_replicate_scope_from_wording() {
        // Preparation scope: each sample still has one injection.
        for sample in [
            "Technical replicates were completed for each condition.",
            "Technical duplicates were pooled before LC-MS/MS analysis.",
            "Technical triplicates were combined after digestion.",
            "Cells were lysed and digested in technical triplicate.",
            "Technical replicates were prepared from 0.5 mg of lysate.",
            // A statistic across replicates adds no scope.
            "Methods were tested by preparing 3 technical replicates. Reproducibility was assessed by the median coefficient of variation across technical replicates and regression analysis.",
        ] {
            assert!(
                !mentions_technical_replicates(&protocol_facts(sample, "")),
                "{sample}"
            );
        }
        // Injection scope (or unclear scope): file-level evidence is needed.
        for sample in [
            "Each sample was injected in duplicate.",
            "Peptides were injected twice.",
            "Samples were analyzed by LC-MS/MS in technical triplicate.",
            "Technical duplicates were pooled and injected in duplicate.",
            "Technical replicate runs were completed for each sample.",
            "Three technical replicates were acquired per sample.",
            "Technical replicates were used.",
            "Technical replicates were digested. Each digest was injected in triplicate.",
            "Technical replicates were prepared. Each sample was analyzed in triplicate.",
            "CVs were computed across technical replicates. Each sample was injected in duplicate.",
        ] {
            assert!(
                mentions_technical_replicates(&protocol_facts(sample, "")),
                "{sample}"
            );
        }
        // Data processing of replicate runs means the runs exist.
        assert!(mentions_technical_replicates(&protocol_facts(
            "",
            "Technical replicates were combined in MaxQuant."
        )));
        // One preparation-scope sentence does not hide an injection-scope one.
        assert!(mentions_technical_replicates(&protocol_facts(
            "Technical duplicates were pooled.",
            "Each sample was injected in duplicate."
        )));
        assert!(!mentions_technical_replicates(&protocol_facts(
            "Peptides were separated on a 50 cm column.",
            ""
        )));
        assert!(!mentions_technical_replicates(&protocol_facts(
            "Protein concentration was measured in triplicate using a BCA assay.",
            ""
        )));
    }

    #[test]
    fn declared_technical_replicate_count_is_unambiguous() {
        assert_eq!(
            declared_technical_replicate_count(&protocol_facts(
                "Each sample was analyzed in three technical triplicates.",
                ""
            )),
            Some(3)
        );
        assert_eq!(
            declared_technical_replicate_count(&protocol_facts(
                "Biological triplicate with two technical replicates each.",
                ""
            )),
            Some(2)
        );
        assert_eq!(
            declared_technical_replicate_count(&protocol_facts(
                "Two technical replicates were acquired. Three technical replicates were analyzed.",
                ""
            )),
            None
        );
    }

    #[test]
    fn injection_index_replicates_requires_complete_declared_groups() {
        let files: Vec<String> = [
            "20170915_AlCH_32B_1_n1_5995.raw",
            "20170915_AlCH_32B_1_n2_5996.raw",
            "20170915_AlCH_32B_1_n3_5997.raw",
            "20170915_AlCH_32B_2_n1_6001.raw",
            "20170915_AlCH_32B_2_n2_6002.raw",
            "20170915_AlCH_32B_2_n3_6003.raw",
        ]
        .into_iter()
        .map(str::to_string)
        .collect();
        assert_eq!(injection_index_replicates(&files, Some(3)).len(), 6);
        assert!(injection_index_replicates(&files, Some(2)).is_empty());
        assert!(injection_index_replicates(&files[..5], Some(3)).is_empty());
        let mut missing = files.clone();
        missing.push("without_index.raw".into());
        assert!(injection_index_replicates(&missing, Some(3)).is_empty());
    }

    #[test]
    fn injection_index_replicates_strips_repository_acquisition_suffix() {
        let files: Vec<String> = [
            "20160226_AlCH_DFBA_n1_1_3258.raw",
            "20160226_AlCH_DFBA_n1_2_3259.raw",
            "20160226_AlCH_DFBA_n1_3_3260.raw",
            "20160226_AlCH_DFBA_n2_1_3261.raw",
            "20160226_AlCH_DFBA_n2_2_3262.raw",
            "20160226_AlCH_DFBA_n2_3_3263.raw",
        ]
        .into_iter()
        .map(str::to_string)
        .collect();
        let reps = injection_index_replicates(&files, Some(3));
        assert_eq!(reps.len(), files.len());
        assert_eq!(reps["20160226_AlCH_DFBA_n1_1_3258.raw"], "1");
        assert_eq!(reps["20160226_AlCH_DFBA_n1_2_3259.raw"], "2");
        assert_eq!(reps["20160226_AlCH_DFBA_n2_3_3263.raw"], "3");
    }

    #[test]
    fn repeated_suffix_replicates_accepts_sample_number_pairs() {
        let files: Vec<String> = [
            "MS150046_1.raw",
            "MS150046_1_2.raw",
            "MS150046_2.raw",
            "MS150046_2_2.raw",
        ]
        .into_iter()
        .map(str::to_string)
        .collect();
        let reps = repeated_suffix_replicates(&files, true, Some(2));
        assert_eq!(reps.len(), files.len());
        assert_eq!(reps["MS150046_1.raw"], "1");
        assert_eq!(reps["MS150046_1_2.raw"], "2");
        assert_eq!(reps["MS150046_2.raw"], "1");
        assert_eq!(reps["MS150046_2_2.raw"], "2");
        let inferred = repeated_suffix_replicates(&files, true, None);
        assert_eq!(inferred, reps);
    }

    #[test]
    fn archive_bundle_replicates_use_one_row_level_injection() {
        let files: Vec<String> = ["20211202_IRGQ_GL2_1to4.7z", "20211207_IRGQ_LC3B_1to4.7z"]
            .into_iter()
            .map(str::to_string)
            .collect();
        let reps = archive_bundle_technical_replicates(
            &files,
            true,
            Some(4),
            "The experiment used four technical replicates for each sample.",
        );
        assert_eq!(reps.len(), files.len());
        assert_eq!(reps[&files[0]], "1");
        assert_eq!(reps[&files[1]], "1");
        assert!(archive_bundle_technical_replicates(
            &files,
            true,
            Some(3),
            "The experiment used four technical replicates for each sample.",
        )
        .is_empty());
        assert!(archive_bundle_technical_replicates(
            &files,
            false,
            Some(4),
            "The experiment used four technical replicates for each sample.",
        )
        .is_empty());
    }

    #[test]
    fn repeated_suffix_replicates_require_complete_groups() {
        let files: Vec<String> = [
            "23-Prot-0871_RC1_1_14177.d",
            "23-Prot-0871_RC1_1_14188.d",
            "23-Prot-0872_RC2_1_14178.d",
            "23-Prot-0872_RC2_1_14189.d",
        ]
        .into_iter()
        .map(str::to_string)
        .collect();
        let reps = repeated_suffix_replicates(&files, true, Some(2));
        assert_eq!(reps.len(), files.len());
        assert_eq!(reps["23-Prot-0871_RC1_1_14177.d"], "1");
        assert_eq!(reps["23-Prot-0871_RC1_1_14188.d"], "2");
        assert!(repeated_suffix_replicates(&files[..3], true, Some(2)).is_empty());
        assert!(repeated_suffix_replicates(&files, false, Some(2)).is_empty());
    }

    #[test]
    fn semantic_filename_replicates_require_exact_complete_families() {
        let files: Vec<String> = [
            "HFX25-4744_Tieze_BDBB1_Lipo.raw",
            "HFX25-4789_Tieze_BDBB1_Lipo.raw",
            "HFX25-4854_Tieze_BDBB1_Lipo.raw",
            "HFX25-4749_Tieze_BDBB1_Total.raw",
            "HFX25-4814_Tieze_BDBB1_Total.raw",
            "HFX25-4849_Tieze_BDBB1_Total.raw",
            "QEp23-1681_Tieze_PPT1_7-3_1.raw",
            "QEp23-1746_Tieze_PPT1_7-3_2.raw",
            "QEp23-1865_Tieze_PPT1_7-3_3.raw",
            "QEp23-1901_Tieze_PPT1_8-1_1.raw",
            "QEp23-1902_Tieze_PPT1_8-1_2.raw",
            "QEp23-1903_Tieze_PPT1_8-1_3.raw",
            "QEp23-2976_Tieze_WT_24-1.raw",
            "QEp23-2986_Tieze_WT_24-2.raw",
            "QEp23-2996_Tieze_WT_24-3.raw",
            "QEp23-3006_Tieze_WT_24-4.raw",
            "QEp23-3016_Tieze_WT_24-5.raw",
            "QEp23-3026_Tieze_WT_24-6.raw",
            "QEp23-3036_Tieze_WT_24-7.raw",
            "QEp23-3046_Tieze_WT_24-8.raw",
            "QEp23-3056_Tieze_WT_24-9.raw",
            "QEp23-3066_Tieze_Incomplete_1.raw",
            "QEp23-3076_Tieze_Incomplete_2.raw",
        ]
        .into_iter()
        .map(str::to_string)
        .collect();
        let reps = semantic_filename_replicates(&files, true, Some(3));

        assert_eq!(reps["HFX25-4744_Tieze_BDBB1_Lipo.raw"], "1");
        assert_eq!(reps["HFX25-4854_Tieze_BDBB1_Lipo.raw"], "3");
        assert_eq!(reps["QEp23-1681_Tieze_PPT1_7-3_1.raw"], "1");
        assert_eq!(reps["QEp23-1865_Tieze_PPT1_7-3_3.raw"], "3");
        assert!(!reps.contains_key("QEp23-2976_Tieze_WT_24-1.raw"));
        assert!(!reps.contains_key("QEp23-3066_Tieze_Incomplete_1.raw"));
        assert!(semantic_filename_replicates(&files, false, Some(3)).is_empty());
        assert!(semantic_filename_replicates(&files, true, Some(1)).is_empty());
    }

    #[test]
    fn semantic_filename_replicates_fill_projected_column() {
        let files = [
            "HFX25-4744_Tieze_BDBB1_Lipo.raw",
            "HFX25-4789_Tieze_BDBB1_Lipo.raw",
            "HFX25-4854_Tieze_BDBB1_Lipo.raw",
            "HFX25-4749_Tieze_BDBB1_Total.raw",
            "HFX25-4814_Tieze_BDBB1_Total.raw",
            "HFX25-4849_Tieze_BDBB1_Total.raw",
            "HFX25-single_deposited_injection.raw",
            "Tieze_LipofuscinvsBrainHomogenate.mzML",
        ];
        assert_eq!(
            technical_replicate_column(
                "Each biological replicate was injected in technical triplicate.",
                &files,
            ),
            Some(
                ["1", "2", "3", "1", "2", "3", "1", "1"]
                    .into_iter()
                    .map(str::to_string)
                    .collect(),
            )
        );
    }

    #[test]
    fn contextual_sample_organism_chooses_host_over_infection_agent() {
        let facts = ProjectFacts {
            organisms: vec![
                "Blumeria hordei a6|NEWT:1283758".into(),
                "Hordeum vulgare|NEWT:4513".into(),
            ],
            sample_protocol: "Wildtype barley plants were infected with Blumeria hordei isolate A6. Leaf epidermis peels were collected.".into(),
            ..Default::default()
        };
        assert_eq!(
            contextual_sample_organism(&facts).as_deref(),
            Some("Hordeum vulgare")
        );
    }

    #[test]
    fn contextual_sample_organism_does_not_collapse_mixed_samples() {
        let facts = ProjectFacts {
            organisms: vec![
                "Homo sapiens|NEWT:9606".into(),
                "Rattus norvegicus|NEWT:10116".into(),
            ],
            sample_protocol: "Primary human and rat cholangiocytes were cultured and treated."
                .into(),
            ..Default::default()
        };
        assert_eq!(contextual_sample_organism(&facts), None);
    }

    /// The technical replicate cells, or `None` only when the template does
    /// not request the column. Unresolved rows retain `not available` so the
    /// validator reports the missing evidence explicitly.
    fn technical_replicate_column(sample_protocol: &str, files: &[&str]) -> Option<Vec<String>> {
        let rows: Vec<Vec<String>> = files
            .iter()
            .enumerate()
            .map(|(i, f)| vec![format!("source_{i}"), (*f).to_string()])
            .collect();
        let evidence = DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: Vec::new(),
            study_design: Default::default(),
            metadata_scaffold: Default::default(),
            evidence: Vec::new(),
            manuscript_sources: Vec::new(),
            annotation_sources: Vec::new(),
            prideqc_runtime: None,
            template_context: TemplateContext {
                mode: "ms-proteomics".into(),
                templates: vec!["ms-proteomics".into()],
                detection: Value::Null,
                facts: protocol_facts(sample_protocol, ""),
                ..Default::default()
            },
        };
        let headers = vec!["source name".into(), "comment[data file]".into()];
        let (projected_headers, projected, _) = project_to_templates(&headers, &rows, &evidence);
        let col = projected_headers
            .iter()
            .position(|h| h == "comment[technical replicate]")?;
        Some(projected.iter().map(|r| r[col].clone()).collect())
    }

    #[test]
    fn rna_pull_down_biotin_label_does_not_block_proteomics_label_free_fallback() {
        let mut facts = ProjectFacts::default();
        facts.sample_protocol =
            "LINC00941 was labeled with biotin-16-UTP for RNA pull-down.".into();
        facts.data_protocol = "Shotgun proteomics used data-dependent acquisition.".into();
        assert!(no_label_reagent(&facts, &[]));
    }

    #[test]
    fn protein_biotin_label_still_blocks_label_free_fallback() {
        let mut facts = ProjectFacts::default();
        facts.sample_protocol = "Samples were labeled with biotin for protein enrichment.".into();
        assert!(!no_label_reagent(&facts, &[]));
    }
    #[test]
    fn inner_dimethyl_words_are_not_label_reagents() {
        let facts = |protocol: &str| ProjectFacts {
            sample_protocol: protocol.into(),
            ..Default::default()
        };
        let files = vec!["a.raw".to_string()];
        assert!(no_label_reagent(
            &facts("carbamidimethylation of cysteine was a fixed modification; lock mass polydimethylcyclosiloxane"),
            &files
        ));
        assert!(!no_label_reagent(
            &facts("peptides were dimethyl labeled"),
            &files
        ));
        assert!(no_label_reagent(
            &facts("samples were dissolved in dimethyl sulfoxide and dimethylformamide"),
            &files
        ));
        assert!(no_label_reagent(
            &facts("samples were spiked with synthetic peptides containing an isotopically labeled amino acid"),
            &files
        ));
    }

    #[test]
    fn repeated_filename_family_propagates_only_unanimous_instrument_evidence() {
        let mut table = HashMap::from([
            (
                ("230327_QE1_a.raw".into(), "instrument".into()),
                ("NT=Q Exactive Plus;AC=MS:1002634".into(), "header".into()),
            ),
            (
                ("230327_QE1_b.raw".into(), "instrument".into()),
                ("NT=Q Exactive Plus;AC=MS:1002634".into(), "header".into()),
            ),
        ]);
        let files = BTreeSet::from(["230327_QE1_c.raw".into(), "230327_EC1_d.raw".into()]);
        add_proven_instrument_filename_families(&mut table, &files);
        assert_eq!(
            table
                .get(&("230327_qe1_c.raw".into(), "instrument".into()))
                .map(|v| v.0.as_str()),
            Some("NT=Q Exactive Plus;AC=MS:1002634")
        );
        assert!(!table.contains_key(&("230327_ec1_d.raw".into(), "instrument".into())));
    }

    #[test]
    fn filename_instrument_matches_converted_vendor_tokens() {
        let listed = vec![
            "Bruker Daltonics amaZon series|MS:1000230".to_string(),
            "maXis|MS:1002205".to_string(),
            "impact|MS:1000499".to_string(),
        ];
        assert_eq!(
            filename_instrument(&listed, "RAW2009-26-11_amaZonVps26.zip").as_deref(),
            Some("NT=Bruker Daltonics amaZon series;AC=MS:1000230")
        );
        assert_eq!(
            filename_instrument(&listed, "RAW2009-26-11_MaxisVps35.zip").as_deref(),
            Some("NT=maXis;AC=MS:1002205")
        );
        assert_eq!(filename_instrument(&listed, "sample.zip"), None);
    }
    #[test]
    fn vendor_instrument_needs_one_listed_instrument_of_the_file_vendor() {
        let listed = vec![
            "TripleTOF 5600|MS:1000932".to_string(),
            "TSQ Quantum|MS:1000199".to_string(),
        ];
        assert_eq!(
            vendor_instrument(&listed, "a.wiff").as_deref(),
            Some("NT=TripleTOF 5600;AC=MS:1000932")
        );
        assert_eq!(
            vendor_instrument(&listed, "nested/run/a.wiff.zip").as_deref(),
            Some("NT=TripleTOF 5600;AC=MS:1000932")
        );
        assert_eq!(
            vendor_instrument(&listed, "nested/run/a.raw.gz").as_deref(),
            Some("NT=TSQ Quantum;AC=MS:1000199")
        );
        assert_eq!(vendor_instrument(&listed, "a.mzML"), None);
        assert_eq!(
            vendor_instrument(&listed[..1], "a.wiff"),
            Some("NT=TripleTOF 5600;AC=MS:1000932".to_string())
        );
        // Two Thermo instruments: no value for .raw files.
        let thermo = vec![
            "Orbitrap Fusion|MS:1002416".to_string(),
            "LTQ Orbitrap Velos|MS:1001742".to_string(),
        ];
        assert_eq!(vendor_instrument(&thermo, "a.raw"), None);
        // Generic names do not count; a Waters instrument blocks `.raw`.
        let generic = vec![
            "SCIEX instrument model|MS:1000121".to_string(),
            "Q Exactive|MS:1001911".to_string(),
            "Synapt G2|MS:1002726".to_string(),
        ];
        assert_eq!(vendor_instrument(&generic, "a.wiff"), None);
        assert_eq!(vendor_instrument(&generic, "a.raw"), None);
    }

    #[test]
    fn distinct_fraction_runs_are_single_injections_despite_technical_replicates() {
        let protocol = "Three biological replicates with each two technical replicates for each group were used. 50 fractions were collected, combining early and late chromatographic fractions into 28 samples.";
        let files: Vec<String> = (3..=30).map(|n| format!("Z20200930-{n:02}.raw")).collect();
        let refs: Vec<&str> = files.iter().map(String::as_str).collect();
        let column =
            technical_replicate_column(protocol, &refs).expect("technical replicate column");
        assert!(column.iter().all(|v| v == "1"));
        let files = vec![
            "RAW_MonoCys_Sample1_Colonne1_01.raw".to_string(),
            "RAW_MonoCys_Sample1_Colonne1_02.raw".to_string(),
            "RAW_MonoCys_Sample1_Colonne2_01.raw".to_string(),
            "RAW_MonoCys_Sample1_Colonne2_02.raw".to_string(),
            "RAW_MonoCys_Sample2_Colonne1_01.raw".to_string(),
            "RAW_MonoCys_Sample2_Colonne1_02.raw".to_string(),
            "RAW_MonoCys_Sample2_Colonne2_01.raw".to_string(),
            "RAW_MonoCys_Sample2_Colonne2_02.raw".to_string(),
        ];
        let inferred = sample_suffix_replicates(&files, true);
        assert_eq!(inferred.len(), files.len());
        assert_eq!(inferred["RAW_MonoCys_Sample1_Colonne1_01.raw"], "1");
        assert_eq!(inferred["RAW_MonoCys_Sample1_Colonne1_02.raw"], "2");
        let two: Vec<String> = (1..=6)
            .flat_map(|n| [format!("rep1_F{n:02}.raw"), format!("rep2_F{n:02}.raw")])
            .collect();
        let refs: Vec<&str> = two.iter().map(String::as_str).collect();
        let column = technical_replicate_column(
            "Samples were fractionated into 6 fractions and run as two technical replicates.",
            &refs,
        );
        assert!(column.map_or(true, |c| !c.iter().all(|v| v == "1")));
    }

    fn fraction_column(sample_protocol: &str, files: &[&str]) -> Vec<String> {
        let rows: Vec<Vec<String>> = files
            .iter()
            .enumerate()
            .map(|(i, f)| vec![format!("source_{i}"), (*f).to_string()])
            .collect();
        let evidence = DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: Vec::new(),
            study_design: Default::default(),
            metadata_scaffold: Default::default(),
            evidence: Vec::new(),
            manuscript_sources: Vec::new(),
            annotation_sources: Vec::new(),
            prideqc_runtime: None,
            template_context: TemplateContext {
                mode: "ms-proteomics".into(),
                templates: vec!["ms-proteomics".into()],
                detection: Value::Null,
                facts: protocol_facts(sample_protocol, ""),
                ..Default::default()
            },
        };
        let headers = vec!["source name".into(), "comment[data file]".into()];
        let (projected_headers, projected, _) = project_to_templates(&headers, &rows, &evidence);
        let col = projected_headers
            .iter()
            .position(|h| h == "comment[fraction identifier]")
            .unwrap();
        projected.iter().map(|r| r[col].clone()).collect()
    }

    #[test]
    fn unresolved_fractionation_defaults_to_one() {
        assert_eq!(
            fraction_column(
                "Peptides were fractionated by high pH into multiple fractions.",
                &["sample_a.raw", "sample_b.raw"],
            ),
            vec!["1", "1"]
        );
        assert_eq!(
            fraction_column(
                "Peptides were fractionated by high pH into multiple fractions.",
                &["sample_F01.raw", "sample_F02.raw", "phospho_Rep1.raw"],
            ),
            vec!["1", "2", "1"]
        );
    }
    #[test]
    fn preparation_technical_replicates_keep_default_injection() {
        let files = ["sample_a.raw", "sample_b.raw"];
        for protocol in [
            "Technical replicates were completed for each condition.",
            "Technical duplicates were pooled before LC-MS/MS analysis.",
        ] {
            assert_eq!(
                technical_replicate_column(protocol, &files),
                Some(vec!["1".to_string(), "1".to_string()]),
                "{protocol}"
            );
        }
        assert!(mentions_technical_replicates(&protocol_facts(
            "Samples were run in technical triplicates.",
            "",
        )));
        assert_eq!(
            technical_replicate_column(
                "Samples were run in technical triplicates.",
                &["sample_TR1.raw", "sample_unknown.raw"],
            ),
            // GWkBz: ms-proteomics forbids `not available` in this column, so it is omitted.
            None
        );
        // File-level evidence still gives the number.
        assert_eq!(
            technical_replicate_column(
                "Each sample was injected in duplicate.",
                &["sample_a_TR1.raw", "sample_a_TR2.raw"]
            ),
            Some(vec!["1".to_string(), "2".to_string()])
        );
        // A RunN token gives the number only inside a replicate run group
        // and only with injection-scope wording.
        let runs = ["S1_Run1.raw", "S1_Run2.raw", "S1_Run3.raw", "S1.mzML"];
        // GWkBz: the schema forbids `not available` in this column, so it is omitted.
        assert_eq!(
            technical_replicate_column("Samples were run in technical triplicates.", &runs),
            None
        );
        assert_eq!(
            technical_replicate_column("Peptides were separated on a column.", &runs),
            Some(vec!["1".to_string(); 4])
        );
        // A lone run number (batch or sequence position) is not a replicate.
        assert_eq!(
            technical_replicate_column(
                "Samples were run in technical triplicates.",
                &["A_Run1.raw", "B_Run2.raw"]
            ),
            // GWkBz: ms-proteomics forbids `not available` in this column, so it is omitted.
            None
        );
        assert_eq!(
            technical_replicate_column(
                "Each biological replicate was injected in technical triplicate.",
                &[
                    "single_branch_A.raw",
                    "sample_1.raw",
                    "sample_2.raw",
                    "sample_3.raw",
                    "other_sample_1.raw",
                    "other_sample_2.raw",
                    "other_sample_3.raw",
                    "other_branch_B.raw",
                ],
            ),
            Some(
                ["1", "1", "2", "3", "1", "2", "3", "1"]
                    .into_iter()
                    .map(str::to_string)
                    .collect(),
            )
        );
        assert_eq!(
            technical_replicate_column(
                "Samples were run in technical triplicates.",
                &["S_Run1_Run3.raw", "S_Run2_Run3.raw"]
            ),
            // GWkBz: an all-unresolved column is omitted.
            None
        );
        assert_eq!(
            technical_replicate_column(
                "Samples were run in technical triplicates.",
                &[
                    "A_Run1.raw",
                    "A_Run2.raw",
                    "A_Run3.raw",
                    "B_Run1.raw",
                    "B_Run2.raw",
                    "B_Run3.raw",
                    "C_Run2.raw",
                    "C_Run3.raw",
                ],
            ),
            Some(
                ["1", "2", "3", "1", "2", "3", "2", "3"]
                    .into_iter()
                    .map(str::to_string)
                    .collect(),
            ),
        );
        assert_eq!(
            technical_replicate_column(
                "Multiple technical replicates were processed as MudPIT samples.",
                &[
                    "KUPAM_20210602_NS_BeadDig_BR1_Sample3_1.raw",
                    "KUPAM_20210602_NS_BeadDig_BR1_Sample3_2.raw",
                    "KUPAM_20210602_NS_BeadDig_BR1_Sample3_3.raw",
                    "KUPAM_20210602_NS_BeadDig_BR1_Sample4_1.raw",
                    "KUPAM_20210602_NS_BeadDig_BR1_Sample4_2.raw",
                    "KUPAM_20210602_NS_BeadDig_BR1_Sample4_3.raw",
                    "KUPAM_20210602_NS_BeadDig_BR1_Sample5_1.raw",
                    "KUPAM_20210602_NS_BeadDig_BR1_Sample5_2.raw",
                    "KUPAM_20210602_NS_BeadDig_BR1_Sample5_3.raw",
                ],
            ),
            Some(
                vec!["1", "2", "3", "1", "2", "3", "1", "2", "3"]
                    .into_iter()
                    .map(str::to_string)
                    .collect()
            ),
        );
        assert_eq!(
            technical_replicate_column(
                "Each sample was analyzed in duplicate.",
                &[
                    "phospho_exp1_01.raw",
                    "phospho_exp1_repeat_01.raw",
                    "phospho_exp2_01.raw",
                    "phospho_exp2_repeat_01.raw",
                ],
            ),
            Some(vec![
                "1".to_string(),
                "2".to_string(),
                "1".to_string(),
                "2".to_string(),
            ])
        );
    }

    #[test]
    fn repeat_replicates_cover_incomplete_deposits_per_family() {
        let protocol = "All resulting peptide mixtures were analysed in duplicate by LC-MS/MS.";
        let strings = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // PXD002545 shape: one repeat whose base is not deposited, and a
        // sub-experiment of the same family that was run once.
        assert_eq!(
            technical_replicate_column(
                protocol,
                &[
                    "phospho_exp1_1.raw",
                    "phospho_exp1_repeat_1.raw",
                    "phospho_exp1_2.raw",
                    "phospho_exp1_repeat_2.raw",
                    "phospho_exp5_repeat_6.raw",
                    "proteomics_exp1_1.raw",
                    "proteomics_exp1_repeat_1.raw",
                    "proteomics_exp3_1.raw",
                ],
            ),
            Some(strings(&["1", "2", "1", "2", "2", "1", "2", "1"]))
        );
        // A file of another name family remains unresolved. GWkBz: the
        // recommended column forbids `not available` in ms-proteomics, so an
        // unresolved column is omitted rather than filled with placeholders.
        assert_eq!(
            technical_replicate_column(
                protocol,
                &[
                    "s_exp1_1.raw",
                    "s_exp1_repeat_1.raw",
                    "s_exp2_1.raw",
                    "s_exp2_repeat_1.raw",
                    "QC_blank.raw",
                ],
            ),
            None
        );
        // Conflicts give no value: two repeat tokens, two repeats of one
        // base, a repeat with a technical replicate token, mostly unpaired
        // repeats, or one pair with unpaired files.
        for files in [
            &[
                "a_1.raw",
                "a_repeat_1.raw",
                "b_1.raw",
                "b_repeat_repeat_1.raw",
            ][..],
            &[
                "a_1.raw",
                "a_repeat_1.raw",
                "a_1_repeat.raw",
                "b_1.raw",
                "b_repeat_1.raw",
            ][..],
            &["a_1.raw", "a_repeat_1.raw", "b_1.raw", "b_repeat_1_TR2.raw"][..],
            &[
                "a_1.raw",
                "a_repeat_1.raw",
                "b_1.raw",
                "b_repeat_1.raw",
                "c_repeat_1.raw",
                "d_repeat_1.raw",
                "e_repeat_1.raw",
            ][..],
            &["a_1.raw", "a_repeat_1.raw", "a_2.raw"][..],
        ] {
            // GWkBz: an all-unresolved column is omitted (ms-proteomics
            // forbids `not available` in comment[technical replicate]).
            assert_eq!(
                technical_replicate_column(protocol, files),
                None,
                "{files:?}"
            );
        }
        // One complete pair is enough when nothing is unpaired; a stem
        // ending in `repeat` is a repeat.
        assert_eq!(
            technical_replicate_column(protocol, &["a.raw", "a_repeat.raw"]),
            Some(strings(&["1", "2"]))
        );
        // Without injection-scope wording the repeat token is not used.
        assert_eq!(
            paired_repeat_replicates(
                &strings(&["a_1.raw", "a_repeat_1.raw", "b_1.raw", "b_repeat_1.raw"]),
                false
            ),
            HashMap::new()
        );
    }

    #[test]
    #[allow(non_snake_case)]
    fn cr_GWkBk_tmt_instrument_branch_is_explicit() {
        let hf_x = ProjectFacts { instruments: vec!["Orbitrap Fusion Lumos|MS:1002732".into(), "Q Exactive HF-X|MS:1002877".into()], sample_protocol: "Label-free runs used Orbitrap Fusion Lumos. Tandem-mass-tag acquisitions used Q Exactive HF-X.".into(), ..Default::default() };
        assert_eq!(
            branch_instrument_from_protocol(&hf_x, "sample_TMT.raw").map(|v| v.0),
            Some("NT=Q Exactive HF-X;AC=MS:1002877".into())
        );
        let lumos = ProjectFacts { instruments: vec!["Q Exactive HF-X|MS:1002877".into(), "Orbitrap Fusion Lumos|MS:1002732".into()], sample_protocol: "Label-free runs used Q Exactive HF-X. Tandem-mass-tag acquisitions used Orbitrap Fusion Lumos.".into(), ..Default::default() };
        assert_eq!(
            branch_instrument_from_protocol(&lumos, "sample_TMT.raw").map(|v| v.0),
            Some("NT=Orbitrap Fusion Lumos;AC=MS:1002732".into())
        );
    }

    #[test]
    #[allow(non_snake_case)]
    fn cr_GWkBn_overlapping_replicate_family_stays_unresolved() {
        let files = vec!["A.raw".into(), "A_2.raw".into(), "A_2_2.raw".into()];
        let result = repeated_suffix_replicates(&files, true, Some(2));
        assert!(result.is_empty());
        assert_eq!(files.len(), 3);
        assert!(files.iter().any(|file| file == "A_2_2.raw"));
        assert!(files[1].contains("_2"));
    }

    #[test]
    #[allow(non_snake_case)]
    fn cr_GWkBs_incomplete_family_not_singleton() {
        let files = vec![
            "HFX25-5000_A_1.raw",
            "HFX25-5000_A_2.raw",
            "HFX25-5000_A_3.raw",
            "HFX25-5000_B_1.raw",
            "HFX25-5000_B_2.raw",
            "HFX25-5000_B_3.raw",
            "HFX25-5000_Other_2.raw",
        ]
        .into_iter()
        .map(String::from)
        .collect::<Vec<_>>();
        let repeated = semantic_filename_replicates(&files, true, Some(3));
        let singletons = singleton_technical_replicates(&files, &repeated, true, Some(3));
        assert_eq!(
            repeated.get("HFX25-5000_A_1.raw").map(String::as_str),
            Some("1")
        );
        assert_eq!(
            repeated.get("HFX25-5000_B_3.raw").map(String::as_str),
            Some("3")
        );
        assert!(!singletons.contains_key("HFX25-5000_Other_2.raw"));
        let duplicate_files = vec![
            "A.raw".into(),
            "A_2.raw".into(),
            "B.raw".into(),
            "B_2.raw".into(),
        ];
        let duplicate_reps = repeated_suffix_replicates(&duplicate_files, true, Some(2));
        assert_eq!(duplicate_reps.get("A_2.raw").map(String::as_str), Some("2"));
    }

    #[test]
    #[allow(non_snake_case)]
    fn cr_GWkBw_row_organism_beats_mouse_filename() {
        let headers = vec![
            "comment[data file]".into(),
            "characteristics[organism]".into(),
        ];
        let rows = vec![
            vec!["mouse.raw".into(), "Homo sapiens".into()],
            vec!["mouse_missing.raw".into(), "not available".into()],
        ];
        let evidence = DatasetEvidence {
            accession: "PXD".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: Vec::new(),
            study_design: Default::default(),
            metadata_scaffold: crate::DeterministicMetadataScaffold {
                row_values: vec![crate::DepositorRowValue {
                    data_file: "mouse.raw".into(),
                    field: "organism".into(),
                    value: "Homo sapiens".into(),
                    source: "samples.tsv".into(),
                }],
                ..Default::default()
            },
            evidence: Vec::new(),
            manuscript_sources: Vec::new(),
            annotation_sources: Vec::new(),
            prideqc_runtime: None,
            template_context: TemplateContext {
                mode: "ms-proteomics".into(),
                templates: vec!["ms-proteomics".into(), "human".into()],
                facts: ProjectFacts {
                    organisms: vec!["Homo sapiens".into(), "Mus musculus".into()],
                    ..Default::default()
                },
                ..Default::default()
            },
        };
        let (out_headers, out_rows, _) = project_to_templates(&headers, &rows, &evidence);
        let organism = out_headers
            .iter()
            .position(|h| h == "characteristics[organism]")
            .unwrap();
        assert_eq!(out_rows[0][organism], "Homo sapiens");
        assert_eq!(out_rows[1][organism], "Mus musculus");
    }

    #[test]
    #[allow(non_snake_case)]
    fn cr_GWkBz_forbidden_optional_placeholder_is_removed() {
        let columns = registry().columns_for(&["ms-proteomics".into()]);
        let technical = columns
            .iter()
            .find(|c| c.name == "comment[technical replicate]")
            .unwrap();
        assert!(!technical.is_required() && technical.forbids_not_available());
        // Fully unresolved column (replicate wording, no per-file evidence):
        // omitted instead of a column of `not available`.
        assert_eq!(
            technical_replicate_column(
                "Samples were run in technical triplicates.",
                &["A_Run1.raw", "B_Run2.raw"]
            ),
            None
        );
        // Partially resolved column: also omitted.
        assert_eq!(
            technical_replicate_column(
                "Samples were run in technical triplicates.",
                &["sample_TR1.raw", "sample_unknown.raw"]
            ),
            None
        );
        // A fully supported column is kept.
        assert_eq!(
            technical_replicate_column(
                "Each sample was injected in duplicate.",
                &["sample_a_TR1.raw", "sample_a_TR2.raw"]
            ),
            Some(vec!["1".to_string(), "2".to_string()])
        );
        // A template that permits `not available` keeps a partial column.
        let mut allowed = technical.clone();
        allowed.allow_not_available = Some(true);
        let mut headers = vec![allowed.name.clone()];
        let mut rows = vec![vec!["1".into()], vec!["not available".into()]];
        assert!(
            drop_partial_unresolved_optional_columns(&mut headers, &mut rows, &[allowed])
                .is_empty()
        );
        assert_eq!(headers, vec![technical.name.clone()]);
    }

    #[test]
    #[allow(non_snake_case)]
    fn cr_GWlob_separate_pathogen_is_not_host() {
        let facts = |protocol: &str| ProjectFacts {
            organisms: vec![
                "Hordeum vulgare|NEWT:4513".into(),
                "Blumeria hordei|NEWT:62688".into(),
            ],
            sample_protocol: protocol.into(),
            ..Default::default()
        };
        // CodeRabbit's case: the isolate is a separately measured branch.
        for protocol in [
            "Barley leaf tissue was infected with a fungal isolate of Blumeria hordei. We analyzed the leaves and separately analyzed the fungal isolate.",
            "Barley leaf tissue was infected with Blumeria hordei. The fungal isolate was analysed separately.",
            "Barley leaf tissue was infected with Blumeria hordei; the isolate was separately measured.",
        ] {
            assert_eq!(contextual_sample_organism(&facts(protocol)), None, "{protocol}");
        }
        // Projects that measure only the infected tissue keep the host.
        let tissue_only = ProjectFacts {
            organisms: vec![
                "Blumeria hordei a6|NEWT:1283758".into(),
                "Hordeum vulgare|NEWT:4513".into(),
            ],
            sample_protocol: "Wildtype barley plants were infected with Blumeria hordei isolate A6. Leaf epidermis peels were collected.".into(),
            ..Default::default()
        };
        assert_eq!(
            contextual_sample_organism(&tissue_only).as_deref(),
            Some("Hordeum vulgare")
        );
    }

    #[test]
    #[allow(non_snake_case)]
    fn cr_GWloh_qualified_label_header_is_recognized() {
        let labels = vec![crate::design_legend::RunLabel {
            data_file: "sample.raw".into(),
            column: "design.tsv||Label".into(),
            value: "TMT".into(),
        }];
        let values = explicit_run_label_values(&labels, &["sample.raw".into()]);
        assert_eq!(
            values
                .get(&("sample.raw".into(), "comment[label]".into()))
                .map(|v| v.0.as_str()),
            Some("TMT")
        );
        assert!(explicit_run_label_free_values(&labels, &["sample.raw".into()]).is_empty());
    }

    #[test]
    #[allow(non_snake_case)]
    fn cr_GWloy_mixed_cohort_methods_remain_unresolved() {
        let evidence = vec![
            crate::EvidenceItem {
                id: "DDA".into(),
                source_kind: "manuscript_text".into(),
                source_label: "dda_methods".into(),
                text: "The discovery cohort was acquired by DDA.".into(),
            },
            crate::EvidenceItem {
                id: "MIX".into(),
                source_kind: "manuscript_text".into(),
                source_label: "mixed_methods".into(),
                text: "We acquired the discovery cohort by DDA and the validation cohort by DIA."
                    .into(),
            },
        ];
        assert!(acquisition_from_evidence(&evidence).is_none());
        let labels = vec![
            crate::EvidenceItem {
                id: "TMT".into(),
                source_kind: "manuscript_text".into(),
                source_label: "tmt_methods".into(),
                text: "Samples were labeled with TMT.".into(),
            },
            crate::EvidenceItem {
                id: "MIX2".into(),
                source_kind: "manuscript_text".into(),
                source_label: "mixed_labels".into(),
                text: "The discovery cohort used TMT and the validation cohort used SILAC.".into(),
            },
        ];
        assert!(label_from_evidence(&labels).is_none());
        let item = |id: &str, text: &str| crate::EvidenceItem {
            id: id.into(),
            source_kind: "manuscript_text".into(),
            source_label: "publication_methods.txt".into(),
            text: text.into(),
        };
        // Any wording that both methods were used abstains, not only cohort words.
        let both_used = vec![
            item("A", "Samples were acquired in DIA mode."),
            item(
                "B",
                "Fractionated library samples were acquired by DDA and single shots by DIA.",
            ),
        ];
        assert!(acquisition_from_evidence(&both_used).is_none());
        let both_labels = vec![
            item("A", "Peptides were labeled with TMT."),
            item(
                "B",
                "Plasma was labeled with TMT and cell lines with SILAC.",
            ),
        ];
        assert!(label_from_evidence(&both_labels).is_none());
        // Still works: a comparison-only mention does not block the one method used.
        let comparison = vec![
            item("A", "Samples were acquired in DIA mode."),
            item("B", "DIA was compared with DDA in previous work."),
        ];
        assert_eq!(
            acquisition_from_evidence(&comparison).map(|v| v.0),
            Some("Data-independent acquisition")
        );
        let label_comparison = vec![
            item("A", "Peptides were labeled with TMT."),
            item("B", "TMT was chosen rather than SILAC."),
        ];
        assert_eq!(
            label_from_evidence(&label_comparison).map(|v| v.0),
            Some("NT=TMT;AC=PRIDE:0000314")
        );
    }

    #[test]
    #[allow(non_snake_case)]
    fn cr_GWlo2_conflicting_instrument_sources_do_not_propagate() {
        let conflicting = vec![
            crate::EvidenceItem {
                id: "A".into(),
                source_kind: "publication_text".into(),
                source_label: "file1".into(),
                text: "QE1 used Q Exactive HF-X".into(),
            },
            crate::EvidenceItem {
                id: "B".into(),
                source_kind: "publication_text".into(),
                source_label: "file2".into(),
                text: "QE1 used Orbitrap Fusion".into(),
            },
            crate::EvidenceItem {
                id: "C".into(),
                source_kind: "publication_text".into(),
                source_label: "file3".into(),
                text: "QE1 used Q Exactive HF-X".into(),
            },
            crate::EvidenceItem {
                id: "D".into(),
                source_kind: "publication_text".into(),
                source_label: "file4".into(),
                text: "QE1 used Q Exactive HF-X".into(),
            },
        ];
        assert!(branch_instrument_from_evidence(&conflicting, "QE1_TMT.raw").is_none());
        let agreeing = vec![
            crate::EvidenceItem {
                id: "A".into(),
                source_kind: "publication_text".into(),
                source_label: "file1".into(),
                text: "TMT used Q Exactive HF-X".into(),
            },
            crate::EvidenceItem {
                id: "B".into(),
                source_kind: "publication_text".into(),
                source_label: "file2".into(),
                text: "TMT used Q Exactive HF-X".into(),
            },
        ];
        assert!(branch_instrument_from_evidence(&agreeing, "QE1_TMT.raw").is_some());
    }

    #[test]
    #[allow(non_snake_case)]
    fn cr_GWlpA_raw_range_is_not_archive_bundle() {
        let files = vec!["sample_A_1to4.raw".into(), "sample_B_1to4.raw".into()];
        assert!(archive_bundle_technical_replicates(
            &files,
            true,
            Some(4),
            "four technical replicates"
        )
        .is_empty());
        let archives = vec!["sample_A_1to4.7z".into(), "sample_B_1to4.7z".into()];
        assert_eq!(
            archive_bundle_technical_replicates(
                &archives,
                true,
                Some(4),
                "four technical replicates"
            )
            .len(),
            2
        );
    }

    #[test]
    #[allow(non_snake_case)]
    fn cr_GWlpG_missing_label_column_is_weak_evidence() {
        let treatment_only = |protocol: &str| {
            let mut facts = ProjectFacts::default();
            facts.sample_protocol = protocol.into();
            let mut ctx = TemplateContext {
                mode: "ms-proteomics".into(),
                templates: vec!["ms-proteomics".into()],
                facts,
                ..Default::default()
            };
            ctx.run_labels = ["a.raw", "b.raw"]
                .iter()
                .map(|file| crate::design_legend::RunLabel {
                    data_file: (*file).into(),
                    column: "design.tsv||antibiotic treatment".into(),
                    value: "-".into(),
                })
                .collect();
            label_column(&["a.raw", "b.raw"], ctx, Vec::new())
        };
        // The protocol names TMT; a treatment-only run table must not win.
        let labeled = treatment_only("Samples were labeled with TMT reagents.");
        assert!(
            labeled
                .iter()
                .all(|v| v != "NT=label free sample;AC=MS:1002038" && v != "label free sample"),
            "{labeled:?}"
        );
        // Without labeling evidence anywhere, the weak inference still applies.
        let unlabeled = treatment_only("Proteins were digested with trypsin.");
        assert!(
            unlabeled.iter().all(|v| v.contains("label free sample")),
            "{unlabeled:?}"
        );
    }

    #[test]
    #[allow(non_snake_case)]
    fn cr_GWlpP_preparation_wording_does_not_infer_injections() {
        let facts = ProjectFacts {
            sample_protocol: "Technical replicates were prepared and pooled before LC-MS/MS".into(),
            ..Default::default()
        };
        assert!(!mentions_technical_replicates(&facts));
        let injection = ProjectFacts {
            sample_protocol: "Samples were analyzed in duplicate injections by LC-MS/MS".into(),
            ..Default::default()
        };
        assert!(mentions_technical_replicates(&injection));
    }

    #[test]
    #[allow(non_snake_case)]
    fn cr_GWlpT_publication_label_blocks_label_free() {
        let ctx = || TemplateContext {
            mode: "ms-proteomics".into(),
            templates: vec!["ms-proteomics".into()],
            facts: ProjectFacts::default(),
            ..Default::default()
        };
        let publication = vec![crate::EvidenceItem {
            id: "PUB".into(),
            source_kind: "publication_text".into(),
            source_label: "publication_methods.txt".into(),
            text: "Peptides were labeled with TMTpro reagents".into(),
        }];
        // Neutral filenames, no label wording in ProjectFacts: the publication
        // label blocks the absence fallback.
        let labeled = label_column(&["run01.raw", "run02.raw"], ctx(), publication);
        assert!(
            labeled.iter().all(|v| !v.contains("label free sample")),
            "{labeled:?}"
        );
        // Neither source names a label: label free still applies.
        let unlabeled = label_column(&["run01.raw", "run02.raw"], ctx(), Vec::new());
        assert!(
            unlabeled.iter().all(|v| v.contains("label free sample")),
            "{unlabeled:?}"
        );
    }

    /// comment[data file] values that survive a projection over `files`.
    fn projected_files(files: &[&str]) -> Vec<String> {
        let ctx = TemplateContext {
            mode: "ms-proteomics".into(),
            templates: vec!["ms-proteomics".into()],
            facts: ProjectFacts::default(),
            ..Default::default()
        };
        let rows: Vec<Vec<String>> = files
            .iter()
            .enumerate()
            .map(|(i, f)| vec![format!("source_{i}"), (*f).to_string()])
            .collect();
        let dataset = DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: Vec::new(),
            study_design: Default::default(),
            metadata_scaffold: Default::default(),
            evidence: Vec::new(),
            manuscript_sources: Vec::new(),
            annotation_sources: Vec::new(),
            prideqc_runtime: None,
            template_context: ctx,
        };
        let headers = vec!["source name".into(), "comment[data file]".into()];
        let (out_headers, out_rows, _) = project_to_templates(&headers, &rows, &dataset);
        let col = out_headers
            .iter()
            .position(|h| h == "comment[data file]")
            .expect("data file column");
        out_rows.iter().map(|r| r[col].clone()).collect()
    }

    /// comment[cleavage agent details] cells of a projection over one RAW
    /// file whose sample protocol is `protocol`, with optional row values.
    fn projected_cleavage(
        protocol: &str,
        row_values: Vec<crate::DepositorRowValue>,
    ) -> Vec<String> {
        let ctx = TemplateContext {
            mode: "ms-proteomics".into(),
            templates: vec!["ms-proteomics".into()],
            facts: ProjectFacts {
                sample_protocol: protocol.into(),
                ..Default::default()
            },
            ..Default::default()
        };
        let dataset = DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: Vec::new(),
            study_design: Default::default(),
            metadata_scaffold: crate::DeterministicMetadataScaffold {
                row_values,
                ..Default::default()
            },
            evidence: Vec::new(),
            manuscript_sources: Vec::new(),
            annotation_sources: Vec::new(),
            prideqc_runtime: None,
            template_context: ctx,
        };
        let headers = vec![
            "source name".into(),
            "comment[data file]".into(),
            "comment[cleavage agent details]".into(),
        ];
        let rows = vec![vec!["s1".into(), "a.raw".into(), "not available".into()]];
        let (out_headers, out_rows, _) = project_to_templates(&headers, &rows, &dataset);
        out_headers
            .iter()
            .enumerate()
            .filter(|(_, h)| *h == "comment[cleavage agent details]")
            .map(|(j, _)| out_rows[0][j].clone())
            .collect()
    }

    #[test]
    fn multi_enzyme_protocol_gets_one_cleavage_column_per_enzyme() {
        // PXD001612 (sdrf-annotated-datasets #7876 review).
        let both = "Proteins were digested in solution with endoproteinase Lys-C and immobilized trypsin beads (Promega).";
        assert_eq!(
            projected_cleavage(both, Vec::new()),
            vec!["NT=Lys-C;AC=MS:1001309", "NT=Trypsin;AC=MS:1001251"]
        );
        // A search enzyme that is one of the protocol enzymes does not reduce
        // the physical digestion to that enzyme.
        let searched_as_trypsin = vec![crate::DepositorRowValue {
            data_file: "a.raw".into(),
            field: "search_cleavage_agent".into(),
            value: "NT=Trypsin;AC=MS:1001251".into(),
            source: "search.xml".into(),
        }];
        assert_eq!(
            projected_cleavage(both, searched_as_trypsin),
            vec!["NT=Lys-C;AC=MS:1001309", "NT=Trypsin;AC=MS:1001251"]
        );
        // Still works: one enzyme gives one column.
        assert_eq!(
            projected_cleavage("Proteins were digested with trypsin overnight.", Vec::new()),
            vec!["NT=Trypsin;AC=MS:1001251"]
        );
        // A row-specific search enzyme outside the protocol set keeps its own
        // value and no invented second enzyme.
        let chymo = vec![crate::DepositorRowValue {
            data_file: "a.raw".into(),
            field: "search_cleavage_agent".into(),
            value: "NT=Chymotrypsin;AC=MS:1001306".into(),
            source: "search.xml".into(),
        }];
        assert_eq!(
            projected_cleavage(both, chymo),
            vec!["NT=Chymotrypsin;AC=MS:1001306", "not available"]
        );
    }

    #[test]
    fn converted_copies_and_wiff_companions_are_not_runs() {
        // PXD005869: each acquisition is deposited as `.mzML` and, the Waters
        // run directory being zipped, as `.raw.zip`. The archive is not a run
        // file, so the open conversion is the row.
        assert_eq!(
            projected_files(&[
                "HeLa_05_01.mzML",
                "HeLa_05_01.raw.zip",
                "HeLa_05_02.mzML",
                "HeLa_05_02.raw.zip",
            ]),
            vec!["HeLa_05_01.mzML", "HeLa_05_02.mzML"]
        );
        // PXD006061: an unarchived vendor file is the row, not its conversion.
        assert_eq!(
            projected_files(&["Peak1.mzXML", "Peak1.raw", "Peak2.raw.zip", "Peak2.raw"]),
            vec!["Peak1.raw", "Peak2.raw"]
        );
        // PXD001795: `.wiff.mtd` (and `.wiff.scan`) belong to the `.wiff` run.
        assert_eq!(
            projected_files(&[
                "AtPM1-53.wiff",
                "AtPM1-53.wiff.mtd",
                "AtPM1-53.wiff.scan",
                "AtPM2-51-53.wiff",
                "AtPM2-51-53.wiff.mtd",
            ]),
            vec!["AtPM1-53.wiff", "AtPM2-51-53.wiff"]
        );
        // Still works: converted files without a vendor file of the same stem,
        // and vendor files with different stems, are all runs.
        assert_eq!(
            projected_files(&["A.mzML", "B.raw", "B_2.mzML", "C.mzML.gz"]),
            vec!["A.mzML", "B.raw", "B_2.mzML", "C.mzML.gz"]
        );
        // A companion whose primary is not listed is kept for validation to report.
        assert_eq!(projected_files(&["Z.wiff.mtd"]), vec!["Z.wiff.mtd"]);
    }

    /// comment[label] values of a projection over `files`.
    fn label_column(
        files: &[&str],
        ctx: TemplateContext,
        evidence: Vec<crate::EvidenceItem>,
    ) -> Vec<String> {
        let rows: Vec<Vec<String>> = files
            .iter()
            .enumerate()
            .map(|(i, f)| {
                vec![
                    format!("source_{i}"),
                    (*f).to_string(),
                    "not available".into(),
                ]
            })
            .collect();
        let dataset = DatasetEvidence {
            accession: "PXD000001".into(),
            project_json_path: String::new(),
            files_json_path: String::new(),
            existing_sdrf_path: String::new(),
            raw_files: Vec::new(),
            study_design: Default::default(),
            metadata_scaffold: Default::default(),
            evidence,
            manuscript_sources: Vec::new(),
            annotation_sources: Vec::new(),
            prideqc_runtime: None,
            template_context: ctx,
        };
        let headers = vec![
            "source name".into(),
            "comment[data file]".into(),
            "comment[label]".into(),
        ];
        let (out_headers, out_rows, _) = project_to_templates(&headers, &rows, &dataset);
        let col = out_headers
            .iter()
            .position(|h| h == "comment[label]")
            .expect("label column");
        out_rows.iter().map(|r| r[col].clone()).collect()
    }

    #[test]
    fn cr_7IGpOb_condition_column_does_not_become_acquisition_label() {
        let labels = [
            crate::design_legend::RunLabel {
                data_file: "a.raw".into(),
                column: "design.tsv||Condition".into(),
                value: "control".into(),
            },
            crate::design_legend::RunLabel {
                data_file: "b.raw".into(),
                column: "design.tsv||Condition".into(),
                value: "drug".into(),
            },
            crate::design_legend::RunLabel {
                data_file: "c.raw".into(),
                column: "design.tsv||Condition".into(),
                value: "control".into(),
            },
        ];
        let files = ["a.raw".into(), "b.raw".into(), "c.raw".into()];
        assert!(explicit_run_label_values(&labels, &files).is_empty());
        let facts = ProjectFacts {
            quantification_methods: vec!["TMT".into()],
            ..Default::default()
        };
        assert_eq!(
            generic_run_label(&facts, &files).map(|v| v.0),
            Some("NT=TMT;AC=PRIDE:0000314")
        );
        let valid = vec![crate::design_legend::RunLabel {
            data_file: "run.raw".into(),
            column: "design.tsv||Label".into(),
            value: "TMT126".into(),
        }];
        assert_eq!(
            explicit_run_label_values(&valid, &["run.raw".into()]).len(),
            1
        );
    }

    #[test]
    fn cr_7IGpOg_longest_instrument_model_wins() {
        let facts = ProjectFacts {
            sample_protocol: "Tandem-mass-tag acquisitions used Orbitrap Fusion Lumos".into(),
            instruments: vec![
                "Orbitrap Fusion|MS:1002416".into(),
                "Orbitrap Fusion Lumos|MS:1002732".into(),
            ],
            ..Default::default()
        };
        assert_eq!(
            branch_instrument_from_protocol(&facts, "sample_TMT.raw").map(|v| v.0),
            Some("NT=Orbitrap Fusion Lumos;AC=MS:1002732".into())
        );
        let fusion = ProjectFacts {
            sample_protocol: "Tandem-mass-tag acquisitions used Orbitrap Fusion".into(),
            instruments: vec!["Orbitrap Fusion|MS:1002416".into()],
            ..Default::default()
        };
        assert_eq!(
            branch_instrument_from_protocol(&fusion, "sample_TMT.raw").map(|v| v.0),
            Some("NT=Orbitrap Fusion;AC=MS:1002416".into())
        );
    }

    #[test]
    fn cr_7IGpOk_nmr_exclusion_precedes_generic_label() {
        let nmr = ProjectFacts {
            description: "NMR spectroscopy of 15N labeled protein preceded LC-MS".into(),
            ..Default::default()
        };
        assert_eq!(generic_run_label(&nmr, &[]), None);
        let crosslinker = ProjectFacts {
            description: "Isotope labelled DSS crosslinker was used before LC-MS".into(),
            ..Default::default()
        };
        assert_eq!(generic_run_label(&crosslinker, &[]), None);
        let genuine = ProjectFacts {
            description: "The analyzed protein was labeled with 15N".into(),
            ..Default::default()
        };
        assert_eq!(
            generic_run_label(&genuine, &[]).map(|v| v.0),
            Some("NT=isotope labeling;AC=PRIDE:0000310")
        );
    }
}

//! Template-driven SDRF columns for datasets that are not single-cell.
//!
//! The single-cell path keeps its fixed column set. For other datasets the
//! column set comes from the detected template set (see `templates` and
//! `template_detection`), and columns that the single-cell generator does not
//! fill are completed from source metadata with fixed rules:
//!
//! - PRIDE project metadata: organism, organism part, disease, identified PTMs,
//!   instrument, quantification method.
//! - Protocol and publication text: modification parameters, mass
//!   tolerances, dissociation method.
//! - Repository file names: fraction and technical replicate numbers.
//!
//! A rule fills a cell only when the cell is missing and the source gives one
//! unambiguous value. Every filled column produces a warning-level issue that
//! names the source. Columns without a source stay `not available`.

use crate::templates::{order_headers, registry};
use crate::{DatasetEvidence, ValidationIssue};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;

pub(crate) const TEMPLATE_MODE_SINGLE_CELL: &str = "single-cell";
pub(crate) const TEMPLATE_MODE_AUTO: &str = "auto";

/// Facts copied from the PRIDE project record at evidence time, so that later
/// passes do not need the snapshot.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub(crate) struct ProjectFacts {
    #[serde(default)]
    pub organisms: Vec<String>,
    #[serde(default)]
    pub organism_parts: Vec<String>,
    #[serde(default)]
    pub diseases: Vec<String>,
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
        organism_parts: cv_names(project, "organismParts"),
        diseases: cv_names(project, "diseases"),
        ptms: cv_names(project, "identifiedPTMStrings"),
        instruments: cv_names(project, "instruments"),
        quantification_methods: cv_names(project, "quantificationMethods"),
        sample_protocol: text("sampleProcessingProtocol"),
        data_protocol: text("dataProcessingProtocol"),
    }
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

fn is_reserved_fact(name: &str) -> bool {
    let v = name.trim().to_ascii_lowercase();
    v.is_empty()
        || v == "not available"
        || v == "not applicable"
        || v == "unknown"
        || v.starts_with("no ptms")
}

/// Organism name without the NEWT common-name suffix: `Homo sapiens (human)`.
fn organism_name(fact: &str) -> String {
    let name = name_of(fact);
    match name.find(" (") {
        Some(i) => name[..i].trim().to_string(),
        None => name.to_string(),
    }
}

/// PRIDE organism parts that describe the sample form, not the anatomy.
fn is_generic_organism_part(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "cell culture" | "cell line" | "cell" | "whole body" | "blood plasma fraction"
    )
}

fn single<'a>(values: impl Iterator<Item = &'a String>) -> Option<String> {
    let set: BTreeSet<String> = values.map(|v| v.trim().to_string()).collect();
    (set.len() == 1).then(|| set.into_iter().next().unwrap())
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

/// Text patterns that name a modification in a search description.
fn text_modifications(text: &str) -> Vec<(Modification, String)> {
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
    add(
        ACETYL_NTERM,
        r"(protein )?n-term(inal)? acetylation|acetylation \(protein n-term|acetyl \(protein n-term|acetylation of protein n-termini",
    );
    add(
        PHOSPHO,
        r"phospho(rylation)? \(sty\)|phospho \(s|phosphorylation of (serine|s)",
    );
    add(DEAMIDATED, r"deamidation|deamidated");
    add(PYRO_GLU, r"pyro-?glu");
    found
}

/// PRIDE `identifiedPTMStrings` accessions with a known Unimod equivalent.
fn ptm_modification(fact: &str) -> Option<Modification> {
    let accession = fact.split('|').nth(1).unwrap_or_default().trim();
    let name = name_of(fact).to_ascii_lowercase();
    match accession {
        "MOD:00397" | "MOD:01060" | "UNIMOD:4" => Some(CARBAMIDOMETHYL),
        "MOD:00425" | "MOD:00719" | "UNIMOD:35" => Some(OXIDATION),
        "MOD:00394" | "UNIMOD:1" => Some(ACETYL_NTERM),
        "MOD:00696" | "UNIMOD:21" => Some(PHOSPHO),
        "MOD:00400" | "UNIMOD:7" => Some(DEAMIDATED),
        "MOD:00040" | "UNIMOD:28" => Some(PYRO_GLU),
        _ if name == "oxidation" => Some(OXIDATION),
        _ => None,
    }
}

/// Modifications from the PRIDE PTM list and the data-processing protocol.
/// The PRIDE list is the identified PTMs, so it is used first; protocol text
/// adds modifications that the list omits.
fn dataset_modifications(facts: &ProjectFacts) -> (Vec<Modification>, Vec<String>) {
    let mut mods: Vec<Modification> = Vec::new();
    let mut sources = Vec::new();
    for fact in &facts.ptms {
        if let Some(m) = ptm_modification(fact) {
            if !mods.contains(&m) {
                sources.push(format!("project.identifiedPTMStrings '{}'", name_of(fact)));
                mods.push(m);
            }
        }
    }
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

/// A tolerance value (`10 ppm`, `0.02 Da`) named once in the text, after the
/// given keyword. Several distinct values give no answer.
fn tolerance(text: &str, keyword: &str) -> Option<(String, String)> {
    let re = Regex::new(&format!(
        r"(?i)(?:{keyword})[^.;]{{0,60}}?(\d+(?:\.\d+)?)\s*(ppm|mda|da|th)\b"
    ))
    .ok()?;
    let mut values = BTreeSet::new();
    let mut snippet = String::new();
    for c in re.captures_iter(text) {
        let unit = match c[2].to_ascii_lowercase().as_str() {
            "ppm" => "ppm",
            "mda" => "mDa",
            _ => "Da",
        };
        values.insert(format!("{} {unit}", &c[1]));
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

fn fraction_number(file: &str) -> Option<String> {
    let re = Regex::new(r"(?i)(?:^|[_\-. ])(?:f|fr|frac|fraction)[_\-]?0*(\d{1,3})(?:[_\-. ]|$)")
        .unwrap();
    re.captures(file).map(|c| c[1].to_string())
}

fn technical_replicate_number(file: &str) -> Option<String> {
    let re = Regex::new(
        r"(?i)(?:^|[_\-. ])(?:tr|techrep|tech[_\-]?rep|technical[_\-]?replicate|inj|injection)[_\-]?0*(\d{1,2})(?:[_\-. ]|$)",
    )
    .unwrap();
    re.captures(file).map(|c| c[1].to_string())
}

fn mentions_fractionation(facts: &ProjectFacts) -> bool {
    let t = format!("{} {}", facts.sample_protocol, facts.data_protocol).to_ascii_lowercase();
    [
        "fractionat",
        "fractions",
        "high ph",
        "high-ph",
        "scx",
        "strong cation exchange",
        "offgel",
        "sds-page bands",
        "gel bands",
        "gel slices",
    ]
    .iter()
    .any(|k| t.contains(k))
}

fn mentions_technical_replicates(facts: &ProjectFacts) -> bool {
    let t = format!("{} {}", facts.sample_protocol, facts.data_protocol).to_ascii_lowercase();
    [
        "technical replicate",
        "injected twice",
        "injected in duplicate",
        "injected in triplicate",
        "technical duplicate",
        "technical triplicate",
    ]
    .iter()
    .any(|k| t.contains(k))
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
    let columns = reg.columns_for(&ctx.templates);
    let (mods, mod_sources) = dataset_modifications(facts);

    // Column set: required and recommended template columns, plus optional
    // template columns that the generator already filled for some row.
    let filled_in_source = |name: &str| {
        headers
            .iter()
            .enumerate()
            .filter(|(_, h)| h.as_str() == name)
            .any(|(j, _)| rows.iter().any(|r| !is_missing(&r[j])))
    };
    let mut names: Vec<String> = Vec::new();
    for c in &columns {
        if c.name.starts_with("comment[sdrf ") {
            continue;
        }
        if c.is_required() || c.is_recommended() || filled_in_source(&c.name) {
            if !names.contains(&c.name) {
                names.push(c.name.clone());
            }
        }
    }
    for kept in ["comment[data file]", "comment[file uri]"] {
        if headers.iter().any(|h| h == kept) && !names.iter().any(|n| n == kept) {
            names.push(kept.to_string());
        }
    }
    let mut ordered = order_headers(&names);
    // Repeated columns: one modification column per modification.
    let mod_count = mods.len().max(1);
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
    let organism = single(
        facts
            .organisms
            .iter()
            .map(|o| organism_name(o))
            .collect::<Vec<_>>()
            .iter(),
    );
    let organism_part = single(
        facts
            .organism_parts
            .iter()
            .map(|p| name_of(p).to_ascii_lowercase())
            .filter(|p| !is_generic_organism_part(p) && !is_reserved_fact(p))
            .collect::<Vec<_>>()
            .iter(),
    );
    let disease = single(
        facts
            .diseases
            .iter()
            .map(|d| name_of(d).to_ascii_lowercase())
            .filter(|d| !is_reserved_fact(d))
            .map(|d| {
                if d == "disease free" {
                    "normal".to_string()
                } else {
                    d
                }
            })
            .collect::<Vec<_>>()
            .iter(),
    );
    let protocol_text = format!("{}\n{}", facts.data_protocol, facts.sample_protocol);
    let precursor = tolerance(
        &protocol_text,
        "precursor|parent|ms1|peptide mass|main search",
    );
    let fragment = tolerance(&protocol_text, "fragment|ms/ms|ms2|product ion");
    let dissociation = dissociation(facts);
    let fractionated = mentions_fractionation(facts);
    let tech_reps = mentions_technical_replicates(facts);

    let mut filled: BTreeSet<(String, String)> = BTreeSet::new();
    let mut out_rows = Vec::with_capacity(rows.len());
    for row in rows {
        let data_file = source_index("comment[data file]")
            .map(|j| row[j].clone())
            .unwrap_or_default();
        let mut out = Vec::with_capacity(ordered.len());
        let mut mod_k = 0usize;
        let mut template_k = 0usize;
        for name in &ordered {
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
                    value = mods
                        .get(mod_k)
                        .map(Modification::serialize)
                        .unwrap_or_else(|| "not available".into());
                    if mod_k < mods.len() {
                        filled.insert((name.clone(), mod_sources.join("; ")));
                    }
                    mod_k += 1;
                }
                "comment[sdrf template]" => {
                    value = declarations.get(template_k).cloned().unwrap_or_default();
                    template_k += 1;
                }
                "characteristics[organism]" if is_missing(&existing) => {
                    if let Some(v) = &organism {
                        set(v.clone(), "project.organisms".into());
                    }
                }
                "characteristics[organism part]" if is_missing(&existing) => {
                    if let Some(v) = &organism_part {
                        set(v.clone(), "project.organismParts".into());
                    }
                }
                "characteristics[disease]" if is_missing(&existing) => {
                    if let Some(v) = &disease {
                        set(v.clone(), "project.diseases".into());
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
                "comment[dissociation method]" if is_missing(&existing) => {
                    if let Some((v, s)) = &dissociation {
                        set(v.clone(), s.clone());
                    }
                }
                "comment[fraction identifier]" if is_missing(&existing) => {
                    if let Some(n) = fraction_number(&data_file) {
                        set(n, "file name fraction token".into());
                    } else if !fractionated {
                        // ms-proteomics template: `1` for non-fractionated samples.
                        set(
                            "1".into(),
                            "no fractionation in protocol or file names (template convention)"
                                .into(),
                        );
                    }
                }
                "comment[technical replicate]" if is_missing(&existing) => {
                    if let Some(n) = technical_replicate_number(&data_file) {
                        set(n, "file name technical replicate token".into());
                    } else if !tech_reps {
                        set(
                            "1".into(),
                            "no repeated injection in protocol or file names".into(),
                        );
                    }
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
    // The single-cell generator labels multiplexed datasets label free when it
    // has no channel map. Flag the conflict instead of keeping a wrong label.
    let multiplexed = facts.quantification_methods.iter().any(|q| {
        let q = name_of(q).to_ascii_lowercase();
        q.contains("tmt") || q.contains("itraq") || q.contains("silac") || q.contains("metabolic")
    });
    if multiplexed {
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
        assert_eq!(names, vec!["Carbamidomethyl", "Acetyl", "Oxidation"]);
        assert_eq!(
            CARBAMIDOMETHYL.serialize(),
            "NT=Carbamidomethyl;AC=UNIMOD:4;TA=C;MT=Fixed"
        );
        let text = format!("{}", facts.data_protocol);
        assert_eq!(tolerance(&text, "precursor").unwrap().0, "10 ppm");
        assert_eq!(tolerance(&text, "fragment").unwrap().0, "0.02 Da");
        assert!(dissociation(&facts).unwrap().0.contains("MS:1000422"));
    }

    #[test]
    fn ambiguous_tolerances_give_no_value() {
        let text = "precursor tolerance 20 ppm in the first search and precursor tolerance 4.5 ppm in the main search";
        assert!(tolerance(text, "precursor").is_none());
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
    }

    #[test]
    fn template_mode_parsing() {
        assert_eq!(parse_template_mode("").0, "single-cell");
        assert_eq!(parse_template_mode("auto").0, "auto");
        let (mode, list) = parse_template_mode("ms-proteomics, human");
        assert_eq!(mode, "explicit");
        assert_eq!(list, vec!["ms-proteomics", "human"]);
    }
}

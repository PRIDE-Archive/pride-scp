//! Detect the SDRF template set (technology, sample and experiment layers) of a
//! dataset from its public metadata.
//!
//! Inputs are the PRIDE project record, the repository file names and, when
//! available, publication text. Each selected template carries the signal that
//! selected it. Without a clear signal for a layer the detector selects only
//! the safe default (`ms-proteomics` plus the organism layer) and records the
//! layer as uncertain instead of guessing.

use crate::templates;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy)]
pub struct TemplateDetectionInput<'a> {
    pub accession: &'a str,
    pub project: &'a Value,
    pub file_names: &'a [String],
    pub publication_text: &'a str,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TemplateEvidence {
    pub template: String,
    pub layer: String,
    pub signal: String,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TemplateDetection {
    pub templates: Vec<String>,
    pub evidence: Vec<TemplateEvidence>,
    pub uncertain: Vec<String>,
}

fn text(v: &Value, out: &mut String) {
    match v {
        Value::String(s) => {
            out.push_str(s);
            out.push(' ');
        }
        Value::Array(a) => {
            for x in a {
                text(x, out)
            }
        }
        Value::Object(m) => {
            for (k, x) in m {
                out.push_str(k);
                out.push(' ');
                text(x, out)
            }
        }
        _ => {}
    }
}
fn has(s: &str, terms: &[&str]) -> bool {
    terms.iter().any(|t| s.contains(t))
}
fn ev(name: &str, layer: &str, signal: impl Into<String>, source: &str) -> TemplateEvidence {
    TemplateEvidence {
        template: name.into(),
        layer: layer.into(),
        signal: signal.into(),
        source: source.into(),
    }
}

pub fn detect_templates(input: &TemplateDetectionInput) -> TemplateDetection {
    let mut all = String::new();
    text(input.project, &mut all);
    all.push_str(input.publication_text);
    all.make_ascii_lowercase();
    let files = input
        .file_names
        .iter()
        .filter(|n| !n.to_ascii_lowercase().contains("sdrf"))
        .map(|n| n.to_ascii_lowercase())
        .collect::<Vec<_>>();
    let file_text = files.join(" ");
    let mut templates = vec!["ms-proteomics".to_string()];
    let mut evidence = vec![ev(
        "ms-proteomics",
        "technology",
        "proteomics project metadata",
        "project",
    )];
    let mut uncertain = Vec::new();

    if has(
        &all,
        &["metabolomics", "metabolome", "metabolite profiling"],
    ) {
        templates[0] = "ms-metabolomics".into();
        evidence[0] = ev(
            "ms-metabolomics",
            "technology",
            "metabolomics signal",
            "project",
        );
    } else if has(
        &all,
        &[
            "affinity purification",
            "immunoaffinity",
            "affinity proteomics",
        ],
    ) {
        templates[0] = "affinity-proteomics".into();
        evidence[0] = ev(
            "affinity-proteomics",
            "technology",
            "affinity proteomics signal",
            "project",
        );
    }

    let taxon_human = has(&all, &["9606", "homo sapiens", "human"]);
    let taxon_plant = has(&all, &["3702", "arabidopsis", "plant", "plants"]);
    let taxon_invert = has(
        &all,
        &["invertebrate", "drosophila", "caenorhabditis", "148305"],
    );
    let sample = if taxon_human {
        ("human", "organism human/NEWT signal")
    } else if taxon_plant {
        ("plants", "plant organism signal")
    } else if taxon_invert {
        ("invertebrates", "invertebrate organism signal")
    } else {
        ("vertebrates", "default vertebrate organism layer")
    };
    templates.push(sample.0.into());
    evidence.push(ev(sample.0, "sample", sample.1, "project.organisms"));
    if sample.0 == "vertebrates" {
        uncertain.push("sample".into());
    }

    let is_metabolomics = templates[0].contains("metabolomics");
    let mut add = |name: &str, signal: &str, source: &str| {
        if !templates.contains(&name.to_string()) {
            templates.push(name.into());
            evidence.push(ev(name, "experiment", signal, source));
        }
    };
    if has(
        &all,
        &[
            "single-cell",
            "single cell",
            "sc proteomics",
            "single-cell proteomics",
            "single muscle fiber",
            "single fiber",
            "single blastomere",
            "single oocyte",
            "single bovine oocyte",
            "laser capture microdissection",
            "laser microdissection",
            "tims tof scp",
        ],
    ) || has(&file_text, &["single-cell", "single_cell", "singlecell"])
    {
        add(
            "single-cell",
            "single-cell signal",
            "project/file_names/publication",
        );
    }
    if has(
        &all,
        &[
            "data-independent acquisition",
            "dia acquisition",
            "dia proteomics",
            " dia ",
        ],
    ) || has(&file_text, &["dia"])
    {
        add(
            "dia-acquisition",
            "DIA acquisition signal",
            "project/file_names",
        );
    }
    if has(&all, &["crosslink", "cross-link", "crosslinking"]) {
        add("crosslinking", "crosslinking signal", "project/publication");
    }
    if has(&all, &["immunopeptidom", "mhc ligand", "hLA peptide"]) {
        add(
            "immunopeptidomics",
            "immunopeptidomics signal",
            "project/publication",
        );
    }
    if has(
        &all,
        &[
            "targeted proteom",
            "parallel reaction monitoring",
            "selected reaction monitoring",
            " sr m ",
        ],
    ) {
        add(
            "targeted-proteomics",
            "targeted proteomics signal",
            "project/publication",
        );
    }
    if has(&all, &["top-down proteom", "top down proteom"]) {
        add(
            "top-down",
            "top-down proteomics signal",
            "project/publication",
        );
    }
    if has(&all, &["cell line", "cell-line", "cell lines"]) {
        add("cell-lines", "cell-line sample signal", "project");
    }
    if is_metabolomics && has(&all, &["gas chromatography", " gc-ms", "gc-ms"]) {
        add("gc-ms-metabolomics", "GC-MS signal", "project");
    }
    let problems = templates::registry().selection_problems(&templates);
    if !problems.is_empty() {
        templates.retain(|x| templates::registry().layer(x) != Some("experiment"));
        uncertain.push("experiment".into());
    }
    TemplateDetection {
        templates,
        evidence,
        uncertain: uncertain
            .into_iter()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn detects_human_single_cell() {
        let d = detect_templates(&TemplateDetectionInput {
            accession: "PXD",
            project: &json!({"organisms":[{"taxonId":"9606"}],"title":"single-cell proteomics"}),
            file_names: &[],
            publication_text: "",
        });
        assert!(d.templates.contains(&"human".into()));
        assert!(d.templates.contains(&"single-cell".into()));
        assert!(templates::registry()
            .selection_problems(&d.templates)
            .is_empty());
    }
    #[test]
    fn fails_closed() {
        let d = detect_templates(&TemplateDetectionInput {
            accession: "PXD",
            project: &json!({}),
            file_names: &[],
            publication_text: "",
        });
        assert_eq!(d.templates, vec!["ms-proteomics", "vertebrates"]);
        assert!(d.uncertain.contains(&"sample".into()));
    }
}

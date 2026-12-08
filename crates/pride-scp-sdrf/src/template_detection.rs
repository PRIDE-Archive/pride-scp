//! Detect the SDRF template set (technology, sample and experiment layers) of a
//! dataset from its public metadata.
//!
//! Inputs are the PRIDE project record, the repository file names and, when
//! available, publication text. Each selected template carries the signal that
//! selected it. Without a clear signal for a layer the detector selects only
//! the safe default (`ms-proteomics` plus the organism layer) and records the
//! layer as uncertain instead of guessing.

use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Clone, Copy)]
pub struct TemplateDetectionInput<'a> {
    pub accession: &'a str,
    /// PRIDE project JSON (`snapshot/projects/<PXD>.json`).
    pub project: &'a Value,
    /// Repository file names. SDRF files must not be passed in: they can be
    /// copies of the curated reference.
    pub file_names: &'a [String],
    /// Publication full text, or empty.
    pub publication_text: &'a str,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct TemplateEvidence {
    pub template: String,
    pub layer: String,
    /// Short description of the signal, for example `organism NEWT:9606`.
    pub signal: String,
    /// Where the signal was found: `project.organisms`, `project.keywords`,
    /// `file_names`, `publication`, ...
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct TemplateDetection {
    /// Selected template names, technology first, then sample, then experiment.
    pub templates: Vec<String>,
    pub evidence: Vec<TemplateEvidence>,
    /// Layers or templates with conflicting or weak signals.
    pub uncertain: Vec<String>,
}

/// Detect the template set. See the module documentation.
pub fn detect_templates(input: &TemplateDetectionInput) -> TemplateDetection {
    let _ = input;
    TemplateDetection {
        templates: vec!["ms-proteomics".into()],
        evidence: vec![TemplateEvidence {
            template: "ms-proteomics".into(),
            layer: "technology".into(),
            signal: "default technology template".into(),
            source: "default".into(),
        }],
        uncertain: vec!["sample".into(), "experiment".into()],
    }
}

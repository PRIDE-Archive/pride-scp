//! SDRF template registry vendored from bigbio/sdrf-templates.
//!
//! `templates/sdrf_templates.json` is produced by `scripts/vendor_sdrf_templates.py`
//! from a pinned sdrf-templates commit. Each template names its parent
//! (`extends`) and its layer (technology, sample, experiment). A dataset declares
//! a set of templates, normally one technology template, one sample (organism)
//! template and zero or more experiment templates. The column set of a dataset
//! is the union of the columns of every declared template and its parents.

use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

const VENDORED: &str = include_str!("../templates/sdrf_templates.json");

#[derive(Debug, Clone, Deserialize)]
pub struct TemplateColumn {
    pub name: String,
    #[serde(default)]
    pub requirement: Option<String>,
    #[serde(default)]
    pub cardinality: Option<String>,
    #[serde(default)]
    pub allow_not_available: Option<bool>,
    #[serde(default)]
    pub allow_not_applicable: Option<bool>,
    #[serde(default)]
    pub default: Option<serde_json::Value>,
    /// Error-level value patterns of the validator (`pattern` and
    /// `identifier` validators). A value must match each of them. `None`:
    /// the column defines no validators (it keeps those of the parent).
    #[serde(default)]
    pub value_patterns: Option<Vec<ValuePattern>>,
}

/// A value pattern in the form of the sdrf-pipelines `pattern` validator: a
/// Python regular expression that `re.match` applies (anchored at the start).
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct ValuePattern {
    pub pattern: String,
    #[serde(default)]
    pub case_sensitive: bool,
}

impl ValuePattern {
    /// The pattern as a Rust regex with the `re.match` anchor, or None when
    /// the Rust regex syntax does not accept it.
    pub fn regex(&self) -> Option<regex::Regex> {
        let flags = if self.case_sensitive { "" } else { "(?i)" };
        regex::Regex::new(&format!("{flags}^(?:{})", self.pattern)).ok()
    }
}

impl TemplateColumn {
    pub fn is_required(&self) -> bool {
        self.requirement.as_deref() == Some("required")
    }
    pub fn is_recommended(&self) -> bool {
        self.requirement.as_deref() == Some("recommended")
    }
    pub fn is_multiple(&self) -> bool {
        self.cardinality.as_deref() == Some("multiple")
    }
    /// The validator rejects `not available` in this column.
    pub fn forbids_not_available(&self) -> bool {
        self.allow_not_available == Some(false)
    }
    /// The value patterns (none when the column has no pattern validators).
    pub fn patterns(&self) -> &[ValuePattern] {
        self.value_patterns.as_deref().unwrap_or(&[])
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct SdrfTemplate {
    pub version: String,
    #[serde(default)]
    pub layer: Option<String>,
    #[serde(default)]
    pub extends: Option<String>,
    #[serde(default)]
    pub usable_alone: bool,
    #[serde(default)]
    pub mutually_exclusive_with: Vec<String>,
    #[serde(default)]
    pub excludes: Vec<String>,
    #[serde(default)]
    pub requires_layers: Vec<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub columns: Vec<TemplateColumn>,
}

#[derive(Debug, Deserialize)]
pub struct TemplateRegistry {
    pub source: String,
    pub commit: String,
    pub templates: BTreeMap<String, SdrfTemplate>,
}

/// The vendored registry. Parsing is checked by the unit tests.
pub fn registry() -> &'static TemplateRegistry {
    static REGISTRY: OnceLock<TemplateRegistry> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        serde_json::from_str(VENDORED).expect("vendored sdrf_templates.json is valid")
    })
}

impl TemplateRegistry {
    pub fn get(&self, name: &str) -> Option<&SdrfTemplate> {
        self.templates.get(name)
    }

    pub fn layer(&self, name: &str) -> Option<&str> {
        self.get(name).and_then(|t| t.layer.as_deref())
    }

    /// Template names from the root parent to `name`. Parents that `name` or a
    /// template on its chain excludes are skipped (metaproteomics excludes
    /// sample-metadata).
    pub fn chain(&self, name: &str) -> Vec<String> {
        let mut chain = Vec::new();
        let mut excluded = BTreeSet::new();
        let mut current = Some(name.to_string());
        while let Some(n) = current {
            if chain.contains(&n) {
                break;
            }
            let Some(t) = self.get(&n) else { break };
            excluded.extend(t.excludes.iter().cloned());
            chain.push(n);
            current = t.extends.clone();
        }
        chain.retain(|n| !excluded.contains(n));
        chain.reverse();
        chain
    }

    /// Union of the columns of every selected template and its parents, in
    /// chain order. A column that appears more than once keeps the strongest
    /// requirement.
    ///
    /// Value patterns follow the sdrf-pipelines registry: in the chain of one
    /// template, a child column with validators replaces the patterns of the
    /// parent column. Templates that are declared side by side keep the
    /// patterns of each.
    pub fn columns_for(&self, selected: &[String]) -> Vec<TemplateColumn> {
        let rank = |c: &TemplateColumn| match c.requirement.as_deref() {
            Some("required") => 2,
            Some("recommended") => 1,
            _ => 0,
        };
        let merge_flags = |existing: &mut TemplateColumn, column: &TemplateColumn| {
            if rank(column) > rank(existing) {
                existing.requirement = column.requirement.clone();
            }
            if column.allow_not_available == Some(false) {
                existing.allow_not_available = Some(false);
            }
        };
        let mut out: Vec<TemplateColumn> = Vec::new();
        for name in selected {
            let mut own: Vec<TemplateColumn> = Vec::new();
            for t in self.chain(name) {
                for column in &self.templates[&t].columns {
                    match own.iter_mut().find(|c| c.name == column.name) {
                        Some(existing) => {
                            merge_flags(existing, column);
                            if column.value_patterns.is_some() {
                                existing.value_patterns = column.value_patterns.clone();
                            }
                        }
                        None => own.push(column.clone()),
                    }
                }
            }
            for column in own {
                match out.iter_mut().find(|c| c.name == column.name) {
                    Some(existing) => {
                        merge_flags(existing, &column);
                        for p in column.patterns() {
                            if !existing.patterns().contains(p) {
                                existing
                                    .value_patterns
                                    .get_or_insert_with(Vec::new)
                                    .push(p.clone());
                            }
                        }
                    }
                    None => out.push(column),
                }
            }
        }
        out
    }

    /// Problems with a template selection: unknown names, more than one
    /// technology template, mutually exclusive pairs and missing required layers.
    pub fn selection_problems(&self, selected: &[String]) -> Vec<String> {
        let mut problems = Vec::new();
        let layers: BTreeSet<&str> = selected.iter().filter_map(|n| self.layer(n)).collect();
        for name in selected {
            let Some(t) = self.get(name) else {
                problems.push(format!("unknown template {name}"));
                continue;
            };
            for other in &t.mutually_exclusive_with {
                if selected.contains(other) {
                    problems.push(format!("{name} and {other} are mutually exclusive"));
                }
            }
            for layer in &t.requires_layers {
                if !layers.contains(layer.as_str()) {
                    problems.push(format!("{name} requires a {layer} template"));
                }
            }
        }
        let technology = selected
            .iter()
            .filter(|n| self.layer(n) == Some("technology"))
            .count();
        if technology != 1 {
            problems.push(format!(
                "expected one technology template, found {technology}"
            ));
        }
        problems
    }

    /// `comment[sdrf template]` value, for example `NT=ms-proteomics;VV=v2.0.0`.
    pub fn declaration(&self, name: &str) -> Option<String> {
        self.get(name)
            .map(|t| format!("NT={name};VV=v{}", t.version))
    }
}

/// Order SDRF headers as the validator expects: source name, characteristics,
/// material type, assay name, technology type, comments, data file and file
/// URI, factor values last.
pub fn order_headers(columns: &[String]) -> Vec<String> {
    let class = |h: &str| -> u8 {
        if h == "source name" {
            0
        } else if h.starts_with("characteristics[") {
            1
        } else if h == "material type" {
            2
        } else if h == "assay name" {
            3
        } else if h == "technology type" {
            4
        } else if h == "comment[data file]" {
            6
        } else if h == "comment[file uri]" {
            7
        } else if h.starts_with("comment[sdrf ") {
            8
        } else if h.starts_with("factor value[") {
            9
        } else {
            5
        }
    };
    let mut indexed: Vec<(u8, usize, &String)> = columns
        .iter()
        .enumerate()
        .map(|(i, c)| (class(c), i, c))
        .collect();
    indexed.sort_by_key(|(k, i, _)| (*k, *i));
    indexed.into_iter().map(|(_, _, c)| c.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vendored_registry_parses_and_has_core_templates() {
        let r = registry();
        for name in [
            "ms-proteomics",
            "human",
            "single-cell",
            "metaproteomics",
            "crosslinking",
        ] {
            assert!(r.get(name).is_some(), "{name} missing");
        }
        assert_eq!(r.layer("ms-proteomics"), Some("technology"));
        assert_eq!(r.layer("human"), Some("sample"));
        assert_eq!(r.layer("single-cell"), Some("experiment"));
    }

    #[test]
    fn chain_resolves_parents_and_exclusions() {
        let r = registry();
        assert_eq!(
            r.chain("single-cell"),
            vec!["base", "sample-metadata", "ms-proteomics", "single-cell"]
        );
        // metaproteomics extends base and excludes sample-metadata.
        assert_eq!(r.chain("metaproteomics"), vec!["base", "metaproteomics"]);
    }

    #[test]
    fn columns_union_keeps_strongest_requirement() {
        let r = registry();
        let cols = r.columns_for(&["ms-proteomics".into(), "human".into()]);
        let get = |n: &str| cols.iter().find(|c| c.name == n).unwrap();
        assert!(get("source name").is_required());
        assert!(get("comment[fraction identifier]").is_required());
        // sample-metadata recommends disease; the human template requires it.
        assert!(get("characteristics[disease]").is_required());
        assert!(get("comment[modification parameters]").is_multiple());
    }

    #[test]
    fn selection_problems_flag_bad_combinations() {
        let r = registry();
        assert!(r
            .selection_problems(&["ms-proteomics".into(), "human".into()])
            .is_empty());
        assert!(!r
            .selection_problems(&["ms-proteomics".into(), "human".into(), "plants".into()])
            .is_empty());
        assert!(!r.selection_problems(&["human".into()]).is_empty());
        assert_eq!(
            r.declaration("ms-proteomics").as_deref(),
            Some("NT=ms-proteomics;VV=v2.0.0")
        );
    }

    #[test]
    fn spec_version_matches_vendored_base_template() {
        let base = registry().get("base").unwrap().version.clone();
        assert_eq!(crate::SDRF_SPEC_VERSION, format!("v{base}"));
    }

    #[test]
    fn headers_are_ordered_for_the_validator() {
        let cols: Vec<String> = [
            "comment[label]",
            "factor value[disease]",
            "assay name",
            "characteristics[organism]",
            "comment[data file]",
            "source name",
            "technology type",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(
            order_headers(&cols),
            vec![
                "source name",
                "characteristics[organism]",
                "assay name",
                "technology type",
                "comment[label]",
                "comment[data file]",
                "factor value[disease]"
            ]
        );
    }
}

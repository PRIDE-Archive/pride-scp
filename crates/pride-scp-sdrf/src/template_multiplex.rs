//! Expand source-backed bulk multiplexes into one SDRF row per reporter channel.

use crate::template_projection::ProjectFacts;
use crate::ValidationIssue;
use regex::Regex;

fn source_text(facts: &ProjectFacts) -> String {
    let mut text = facts.quantification_methods.join(" ");
    text.push(' ');
    text.push_str(&facts.sample_protocol);
    text.push(' ');
    text.push_str(&facts.data_protocol);
    text.to_ascii_lowercase()
}

fn channels(text: &str) -> Option<(&'static str, Vec<String>)> {
    let tmt =
        Regex::new(r"(?i)\btmt(?:pro)?\s*(2|6|10|11|16|18)\s*-?\s*plex\b|\btmtpro\s*(16|18)\b")
            .ok()?;
    let itraq = Regex::new(r"(?i)\bitraq\s*(4|8)\s*-?\s*plex\b|\bitraq\s*(4|8)\b").ok()?;
    // "medium" alone is too generic ("culture medium", "medium confidence");
    // it counts only next to a SILAC/isotope-state word.
    let silac_medium = Regex::new(
        r"(?i)\bsilac[\s-]+medium\b|\bmedium\s*\([a-z]\)|\bmedium[\s-]+(?:silac|label\w*|isotop\w*|state|channel|heavy|and\s+heavy|\(?(?:lys|arg|k\d|r\d))|\b(?:light|heavy)\s*(?:,|/|and)\s*medium\b|\blys-?4\b|\barg-?6\b",
    )
    .ok()?;
    let medium = silac_medium.is_match(text);
    let silac = text.contains("silac")
        && (text.contains("light")
            || medium
            || text.contains("heavy")
            || text.contains("lys8")
            || text.contains("arg10")
            || text.contains("lys4")
            || text.contains("arg6"));
    let mut found: Vec<(&str, usize)> = Vec::new();
    if let Some(c) = tmt.captures(text) {
        let n = c.get(1).or_else(|| c.get(2))?.as_str().parse().ok()?;
        found.push(("TMT", n));
    }
    if let Some(c) = itraq.captures(text) {
        let n = c.get(1).or_else(|| c.get(2))?.as_str().parse().ok()?;
        found.push(("iTRAQ", n));
    }
    if silac {
        found.push(("SILAC", if medium { 3 } else { 2 }));
    }
    if found.len() != 1 {
        return None;
    }
    let (kind, n) = found[0];
    match (kind, n) {
        ("TMT", 2) => Some(("TMTduplex", vec!["TMT126".into(), "TMT127".into()])),
        ("TMT", 6) => Some((
            "TMT6plex",
            ["126", "127", "128", "129", "130", "131"]
                .into_iter()
                .map(|s| format!("TMT{s}"))
                .collect(),
        )),
        ("TMT", 10) => Some((
            "TMT10plex",
            [
                "126", "127N", "127C", "128N", "128C", "129N", "129C", "130N", "130C", "131",
            ]
            .into_iter()
            .map(|s| format!("TMT{s}"))
            .collect(),
        )),
        ("TMT", 11) => Some((
            "TMT11plex",
            [
                "126", "127N", "127C", "128N", "128C", "129N", "129C", "130N", "130C", "131",
                "131C",
            ]
            .into_iter()
            .map(|s| format!("TMT{s}"))
            .collect(),
        )),
        ("TMT", 16) => Some((
            "TMTpro16plex",
            [
                "126", "127N", "127C", "128N", "128C", "129N", "129C", "130N", "130C", "131N",
                "131C", "132N", "132C", "133N", "133C", "134N",
            ]
            .into_iter()
            .map(|s| format!("TMT{s}"))
            .collect(),
        )),
        ("TMT", 18) => Some((
            "TMTpro18plex",
            [
                "126", "127N", "127C", "128N", "128C", "129N", "129C", "130N", "130C", "131N",
                "131C", "132N", "132C", "133N", "133C", "134N", "134C", "135N",
            ]
            .into_iter()
            .map(|s| format!("TMT{s}"))
            .collect(),
        )),
        // sdrf-pipelines channel_map labels; iTRAQ 8-plex has no 120 reagent.
        ("iTRAQ", 4) => Some((
            "iTRAQ4plex",
            (114..=117).map(|n| format!("ITRAQ{n}")).collect(),
        )),
        ("iTRAQ", 8) => Some((
            "iTRAQ8plex",
            [113, 114, 115, 116, 117, 118, 119, 121]
                .into_iter()
                .map(|n| format!("ITRAQ{n}"))
                .collect(),
        )),
        ("SILAC", 2) => Some(("SILAC", vec!["SILAC light".into(), "SILAC heavy".into()])),
        ("SILAC", 3) => Some((
            "SILAC",
            vec![
                "SILAC light".into(),
                "SILAC medium".into(),
                "SILAC heavy".into(),
            ],
        )),
        _ => None,
    }
}

fn channel_sample_map(text: &str, labels: &[String]) -> Option<Vec<(String, String)>> {
    let mut found = Vec::new();
    for part in text.split([',', ';', '\n', '|']) {
        let (left, right) = match part.split_once(':').or_else(|| part.split_once('=')) {
            Some(pair) => pair,
            None => continue,
        };
        let token = left.trim().split_whitespace().last().unwrap_or("");
        let channel = token
            .strip_prefix("TMT")
            .or_else(|| token.strip_prefix("tmt"))
            .unwrap_or(token)
            .to_ascii_uppercase();
        if !channel.starts_with('1') {
            continue;
        }
        let label = labels
            .iter()
            .find(|candidate| candidate.strip_prefix("TMT").is_some_and(|c| c == channel))
            .or_else(|| {
                labels.iter().find(|candidate| {
                    candidate
                        .strip_prefix("ITRAQ")
                        .is_some_and(|c| c == channel)
                })
            })?
            .clone();
        let sample = right.trim().to_string();
        if sample.is_empty() || found.iter().any(|(existing, _)| existing == &label) {
            return None;
        }
        found.push((label, sample));
    }
    (found.len() >= 2).then_some(found)
}

pub(crate) fn expand_multiplex_rows(
    headers: &[String],
    rows: &[Vec<String>],
    facts: &ProjectFacts,
) -> Option<(Vec<Vec<String>>, Vec<ValidationIssue>)> {
    let text = source_text(facts);
    let data_i = headers.iter().position(|h| h == "comment[data file]")?;
    let (source, labels) = channels(&text).or_else(|| file_name_channels(rows, data_i))?;
    let label_i = headers.iter().position(|h| h == "comment[label]")?;
    let source_i = headers.iter().position(|h| h == "source name")?;
    let assay_i = headers.iter().position(|h| h == "assay name")?;
    let mapped = channel_sample_map(&facts.sample_protocol, &labels)
        .or_else(|| channel_sample_map(&facts.data_protocol, &labels));
    let assignments = mapped.as_deref().unwrap_or(&[]);
    let expansion_labels: Vec<(String, Option<String>)> = if assignments.is_empty() {
        labels.into_iter().map(|label| (label, None)).collect()
    } else {
        assignments
            .iter()
            .map(|(label, sample)| (label.clone(), Some(sample.clone())))
            .collect()
    };
    let mut out = Vec::with_capacity(rows.len() * expansion_labels.len());
    for row in rows {
        for (label, sample) in &expansion_labels {
            let mut expanded = row.clone();
            expanded[label_i] = label.clone();
            if let Some(sample) = sample {
                expanded[source_i] = sample.clone();
                expanded[assay_i] = sample.clone();
            } else {
                expanded[source_i] = format!("{} {}", row[source_i], label);
                expanded[assay_i] = format!("{} {}", row[assay_i], label);
            }
            let _ = &row[data_i];
            out.push(expanded);
        }
    }
    let issues = if assignments.is_empty() {
        vec![
        ValidationIssue { level: "warning".into(), code: "template_multiplex_rows_expanded".into(), row: 0, column: "comment[label]".into(), message: format!("expanded rows using {source} channels from source metadata"), },
        ValidationIssue { level: "error".into(), code: "template_multiplex_sample_map_unresolved".into(), row: 0, column: "source name".into(), message: format!("{source} channels are identified, but channel-to-sample assignments are not identified"), },
    ]
    } else {
        vec![ValidationIssue {
            level: "warning".into(),
            code: "template_multiplex_sample_map_applied".into(),
            row: 0,
            column: "source name".into(),
            message: format!(
                "applied explicit {source} channel-to-sample map from source metadata"
            ),
        }]
    };
    Some((out, issues))
}

/// Reporter channels named by the data file names when the project text names
/// the chemistry but not the plex (`..._TMTpro16_Expression_Fx01.raw`). Every
/// data file must name the same plex; a mix of labelled and unlabelled runs,
/// or of two plexes, gives no channels.
fn file_name_channels(rows: &[Vec<String>], data_i: usize) -> Option<(&'static str, Vec<String>)> {
    let mut found = None;
    for row in rows {
        let name = row.get(data_i)?.replace(['_', '-', '.'], " ");
        let here = channels(&name.to_ascii_lowercase())?;
        match &found {
            None => found = Some(here),
            Some(prev) if *prev == here => {}
            Some(_) => return None,
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn file_names_give_the_plex_only_when_all_runs_agree() {
        let row = |f: &str| vec![f.to_string()];
        let rows = vec![
            row("20210203_CTAP_TMTpro16_Expression_Fx01.raw"),
            row("20210203_CTAP_TMTpro16_Expression_Fx02.raw"),
        ];
        let (source, labels) = file_name_channels(&rows, 0).unwrap();
        assert_eq!(source, "TMTpro16plex");
        assert_eq!(labels.len(), 16);
        let mixed = vec![row("a_TMTpro16_1.raw"), row("b_label_free_1.raw")];
        assert!(file_name_channels(&mixed, 0).is_none());
        // A bare `TMT10` token can be a sample number; it names no plex.
        assert!(file_name_channels(&[row("WT_TMT10_1.raw")], 0).is_none());
    }
    #[test]
    fn detects_tmt_and_expands_rows() {
        let facts = ProjectFacts {
            quantification_methods: vec!["TMT 10-plex".into()],
            ..Default::default()
        };
        let headers = vec![
            "source name".into(),
            "assay name".into(),
            "comment[data file]".into(),
            "comment[label]".into(),
        ];
        let rows = vec![vec![
            "sample".into(),
            "assay".into(),
            "run.raw".into(),
            "not available".into(),
        ]];
        let (out, issues) = expand_multiplex_rows(&headers, &rows, &facts).unwrap();
        assert_eq!(out.len(), 10);
        assert_eq!(out[0][3], "TMT126");
        assert_eq!(issues[1].code, "template_multiplex_sample_map_unresolved");
    }

    #[test]
    fn explicit_channel_sample_map_replaces_source_names() {
        let facts = ProjectFacts {
            quantification_methods: vec!["TMT 6-plex".into()],
            sample_protocol: "126: HC_Replicate 1, 127: MCI_Replicate 1".into(),
            ..Default::default()
        };
        assert_eq!(
            channel_sample_map(
                &facts.sample_protocol,
                &channels(&source_text(&facts)).unwrap().1
            )
            .map(|m| m.len()),
            Some(2)
        );
        let headers = vec![
            "source name".into(),
            "assay name".into(),
            "comment[data file]".into(),
            "comment[label]".into(),
        ];
        let rows = vec![vec![
            "old".into(),
            "assay".into(),
            "run.raw".into(),
            "na".into(),
        ]];
        let (out, issues) = expand_multiplex_rows(&headers, &rows, &facts).unwrap();
        assert_eq!(out.len(), 2);
        assert_eq!(out[0][0], "HC_Replicate 1");
        assert_eq!(out[0][3], "TMT126");
        assert_eq!(out[1][0], "MCI_Replicate 1");
        assert_eq!(issues[0].code, "template_multiplex_sample_map_applied");
    }
    #[test]
    fn fails_closed_on_conflict() {
        let facts = ProjectFacts {
            quantification_methods: vec!["TMT10plex iTRAQ4plex".into()],
            ..Default::default()
        };
        assert!(channels(&source_text(&facts)).is_none());
    }
    #[test]
    fn itraq8plex_uses_canonical_labels_without_120() {
        let (_, labels) = channels("sample type: itraq 8-plex").unwrap();
        assert_eq!(labels.len(), 8);
        assert_eq!(labels[0], "ITRAQ113");
        assert_eq!(labels[7], "ITRAQ121");
        assert!(!labels.iter().any(|l| l.contains("120")));
        let (_, labels) = channels("itraq 4plex").unwrap();
        assert_eq!(labels, ["ITRAQ114", "ITRAQ115", "ITRAQ116", "ITRAQ117"]);
    }
    #[test]
    fn silac_medium_needs_isotope_context() {
        // Generic "medium" (confidence, culture medium) must not create a triplex.
        assert!(channels("silac peptides filtered by medium or high confidence").is_none());
        let (_, labels) = channels("silac heavy lys8 arg10; cells grown in dmem medium").unwrap();
        assert_eq!(labels, ["SILAC light", "SILAC heavy"]);
        let (_, labels) = channels("silac light, medium and heavy states").unwrap();
        assert_eq!(labels.len(), 3);
        let (_, labels) =
            channels("silac labeling used light (L), medium (M), and heavy (H)").unwrap();
        assert_eq!(labels.len(), 3);
        let (_, labels) = channels("silac with lys4/arg6 and lys8/arg10").unwrap();
        assert_eq!(labels.len(), 3);
    }
}

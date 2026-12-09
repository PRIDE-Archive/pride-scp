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
    let silac = text.contains("silac")
        && (text.contains("light")
            || text.contains("medium")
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
        found.push((
            "SILAC",
            if text.contains("medium") || text.contains("lys4") || text.contains("arg6") {
                3
            } else {
                2
            },
        ));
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
        ("iTRAQ", 4) => Some((
            "iTRAQ4plex",
            (114..=117).map(|n| format!("iTRAQ4plex-{n}")).collect(),
        )),
        ("iTRAQ", 8) => Some((
            "iTRAQ8plex",
            (113..=121).map(|n| format!("iTRAQ8plex-{n}")).collect(),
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

pub(crate) fn expand_multiplex_rows(
    headers: &[String],
    rows: &[Vec<String>],
    facts: &ProjectFacts,
) -> Option<(Vec<Vec<String>>, Vec<ValidationIssue>)> {
    let text = source_text(facts);
    let (source, labels) = channels(&text)?;
    let label_i = headers.iter().position(|h| h == "comment[label]")?;
    let source_i = headers.iter().position(|h| h == "source name")?;
    let assay_i = headers.iter().position(|h| h == "assay name")?;
    let data_i = headers.iter().position(|h| h == "comment[data file]")?;
    let mut out = Vec::with_capacity(rows.len() * labels.len());
    for row in rows {
        for label in &labels {
            let mut expanded = row.clone();
            expanded[label_i] = label.clone();
            expanded[source_i] = format!("{} {}", row[source_i], label);
            expanded[assay_i] = format!("{} {}", row[assay_i], label);
            let _ = &row[data_i];
            out.push(expanded);
        }
    }
    let issues = vec![
        ValidationIssue { level: "warning".into(), code: "template_multiplex_rows_expanded".into(), row: 0, column: "comment[label]".into(), message: format!("expanded rows using {source} channels from source metadata"), },
        ValidationIssue { level: "error".into(), code: "template_multiplex_sample_map_unresolved".into(), row: 0, column: "source name".into(), message: format!("{source} channels are identified, but channel-to-sample assignments are not identified"), },
    ];
    Some((out, issues))
}

#[cfg(test)]
mod tests {
    use super::*;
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
    fn fails_closed_on_conflict() {
        let facts = ProjectFacts {
            quantification_methods: vec!["TMT10plex iTRAQ4plex".into()],
            ..Default::default()
        };
        assert!(channels(&source_text(&facts)).is_none());
    }
}

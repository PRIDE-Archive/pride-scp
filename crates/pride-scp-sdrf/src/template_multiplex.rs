//! Expand source-backed bulk multiplexes into one SDRF row per reporter channel.

use crate::template_projection::ProjectFacts;
use crate::ValidationIssue;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;

fn source_text(facts: &ProjectFacts) -> String {
    let mut text = facts.quantification_methods.join(" ");
    text.push(' ');
    text.push_str(&facts.sample_protocol);
    text.push(' ');
    text.push_str(&facts.data_protocol);
    text.to_ascii_lowercase()
}

fn channels(text: &str) -> Option<(&'static str, Vec<String>)> {
    let text = text.to_ascii_lowercase();
    let dimethyl_context = Regex::new(
        r"(?i)\b(?:reductive\s+)?dimethyl(?:ation|ated|\s+label(?:ing|led)?|\s+labeling)\b|\bdimeth(?:lys|nter)(?:0|4|8)\b|\b(?:ch2o|cd2o|13cd2o)\b",
    )
    .expect("static dimethyl labeling context regex");
    if dimethyl_context.is_match(&text) {
        let mut values = BTreeSet::new();
        let tag_re =
            Regex::new(r"(?i)dimeth(?:lys|nter)(0|4|8)").expect("static dimethyl tag regex");
        for cap in tag_re.captures_iter(&text) {
            if let Some(value) = cap.get(1) {
                values.insert(value.as_str().to_string());
            }
        }
        if values.len() >= 2 {
            return Some((
                "dimethyl",
                values.into_iter().map(|n| format!("dimethyl{n}")).collect(),
            ));
        }
        if Regex::new(r"(?i)\b(?:triple\s+dimethyl|three-plex|triple[- ]label(?:ing|ed)?)\b")
            .expect("static dimethyl plex regex")
            .is_match(&text)
        {
            return Some((
                "dimethyl",
                vec!["dimethyl0".into(), "dimethyl4".into(), "dimethyl8".into()],
            ));
        }
    }
    // is a dimethyl duplex even when the depositor does not spell out a
    // numeric plex in the quantification method. Do not trigger on a bare
    // filename or on generic dimethylated search modifications.
    if text.contains("light")
        && text.contains("heavy")
        && text.contains("dimethyl")
        && text.contains("+28")
        && text.contains("+36")
        && text.contains("pooled")
    {
        return Some(("dimethyl", vec!["dimethyl0".into(), "dimethyl8".into()]));
    }
    // 18O is a two-state pooled internal-standard design only when the
    // protocol explicitly says individual unlabeled peptides were mixed with
    // an 18O-labeled internal standard. This excludes 18O ATP/reagent prose.
    if text.contains("18o-labeled internal standard")
        && text.contains("mixed with")
        && text.contains("unlabeled")
    {
        return Some(("18O", vec!["18o light".into(), "18o heavy".into()]));
    }
    let tmt =
        Regex::new(r"(?i)\btmt(?:pro)?\s*(2|6|10|11|16|18)\s*-?\s*plex\b|\btmtpro\s*(16|18)\b")
            .ok()?;
    let itraq = Regex::new(r"(?i)\bitraq\s*(4|8)\s*-?\s*plex\b|\bitraq\s*(4|8)\b").ok()?;
    let icpl =
        Regex::new(r"(?i)\bicpl\s*(4|4plex)\b|\bicpl[_ -]?(0|4|6|10)(?:[_ -](0|4|6|10)){1,3}\b")
            .ok()?;
    if let Some(c) = icpl.captures(&text) {
        let whole = c.get(0)?.as_str();
        let mut values = whole
            .split(|ch: char| !ch.is_ascii_digit())
            .filter(|s| !s.is_empty())
            .filter_map(|s| s.parse::<u8>().ok())
            .collect::<Vec<_>>();
        values.sort_unstable();
        values.dedup();
        let labels = if values.len() >= 2 {
            values.into_iter().map(|n| format!("ICPL{n}")).collect()
        } else if whole.to_ascii_lowercase().contains("4plex") || whole.ends_with('4') {
            vec![
                "ICPL0".into(),
                "ICPL4".into(),
                "ICPL6".into(),
                "ICPL10".into(),
            ]
        } else {
            return None;
        };
        return Some(("ICPL", labels));
    }
    let oxygen18 =
        Regex::new(r"(?i)\b18o\b.*\b(?:light|heavy)\b|\b(?:light|heavy)\b.*\b18o\b").ok()?;
    if oxygen18.is_match(&text) {
        let mut labels = Vec::new();
        if text.contains("light") {
            labels.push("18o light".into());
        }
        if text.contains("heavy") {
            labels.push("18o heavy".into());
        }
        if labels.len() == 2 {
            return Some(("18O", labels));
        }
    }
    let dimethyl =
        Regex::new(r"(?i)\bdimethyl[_ -]?(0|2|4|6|8)(?:[_ -](0|2|4|6|8)){1,4}\b").ok()?;
    // "medium" alone is too generic ("culture medium", "medium confidence");
    // it counts only next to a SILAC/isotope-state word.
    if let Some(c) = dimethyl.captures(&text) {
        let whole = c.get(0)?.as_str();
        let mut values = whole
            .split(|ch: char| !ch.is_ascii_digit())
            .filter(|s| !s.is_empty())
            .filter_map(|s| s.parse::<u8>().ok())
            .collect::<Vec<_>>();
        values.sort_unstable();
        values.dedup();
        if values.len() >= 2 {
            return Some((
                "dimethyl",
                values.into_iter().map(|n| format!("dimethyl{n}")).collect(),
            ));
        }
    }
    let silac_medium = Regex::new(
        r"(?i)\bsilac[\s-]+medium\b|\bmedium\s*\([a-z]\)|\bmedium[\s-]+(?:silac|label\w*|isotop\w*|state|channel|heavy|and\s+heavy|\(?(?:lys|arg|k\d|r\d))|\b(?:light|heavy)\s*(?:,|/|and)\s*medium\b|\blys-?4\b|\barg-?6\b",
    )
    .ok()?;
    let medium = silac_medium.is_match(&text);
    let silac = text.contains("silac")
        && (text.contains("light")
            || medium
            || text.contains("heavy")
            || text.contains("lys8")
            || text.contains("arg10")
            || text.contains("lys4")
            || text.contains("arg6"));
    let mut found: Vec<(&str, usize)> = Vec::new();
    if let Some(c) = tmt.captures(&text) {
        let n = c.get(1).or_else(|| c.get(2))?.as_str().parse().ok()?;
        found.push(("TMT", n));
    }
    if let Some(c) = itraq.captures(&text) {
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

fn channel_sample_map(text: &str) -> Option<Vec<(String, String)>> {
    // A sample name ends at a list separator or a sentence end ("131: DSig.
    // Following labeling, ..." maps 131 to `DSig`).
    let re = Regex::new(r"(?i)\b(1[1-3]\d(?:[nc])?)\s*[:=]\s*([^,;()]+?)\s*(?:[,;)]|\.(?:\s|$)|$)")
        .ok()?;
    let mut found = Vec::new();
    for capture in re.captures_iter(text) {
        let channel = capture.get(1)?.as_str().to_ascii_uppercase();
        let sample = capture.get(2)?.as_str().trim().to_string();
        if sample.is_empty()
            || found.iter().any(|(existing, _)| existing == &channel)
            || found.iter().any(|(_, existing)| existing == &sample)
        {
            return None;
        }
        found.push((channel, sample));
    }
    (found.len() >= 2).then_some(found)
}

fn inferred_kit(map: &[(String, String)]) -> Option<(&'static str, Vec<String>)> {
    if !map
        .iter()
        .any(|(_, sample)| sample.chars().any(|character| character.is_alphabetic()))
    {
        return None;
    }
    let channels = map.iter().map(|(c, _)| c.as_str()).collect::<BTreeSet<_>>();
    let kits: &[(&str, &[&str])] = &[
        ("TMT6plex", &["126", "127", "128", "129", "130", "131"]),
        (
            "TMT10plex",
            &[
                "126", "127N", "127C", "128N", "128C", "129N", "129C", "130N", "130C", "131",
            ],
        ),
        (
            "TMT11plex",
            &[
                "126", "127N", "127C", "128N", "128C", "129N", "129C", "130N", "130C", "131",
                "131C",
            ],
        ),
        ("iTRAQ4plex", &["114", "115", "116", "117"]),
        (
            "iTRAQ8plex",
            &["113", "114", "115", "116", "117", "118", "119", "121"],
        ),
    ];
    kits.iter().find_map(|(name, kit)| {
        (channels.len() == kit.len() && kit.iter().all(|c| channels.contains(c)))
            .then(|| (*name, kit.iter().map(|c| (*c).to_string()).collect()))
    })
}

/// Read a complete pool-specific reporter-channel table from publication text.
///
/// The table format is intentionally strict. It must advertise a TMT sample
/// table, contain one row per channel, and provide a complete six-channel map
/// for every pool. This prevents ordinary prose containing numbers from being
/// treated as a sample assignment.
fn publication_pool_maps(paths: &[String]) -> Option<BTreeMap<String, Vec<(String, String)>>> {
    let row_re =
        Regex::new(r"(?i)^\s*\d+\s+(.+?)\s+(126|127|128|129|130|131)\s+(POOL\d+)\s+(.+?)\s*$")
            .ok()?;
    let marker_re =
        Regex::new(r"(?i)table\s+\d+\s+sample\s+table\s+of\s+[^\n]*tmt.*sixplex").ok()?;
    let mut maps = BTreeMap::<String, Vec<(String, String)>>::new();
    for path in paths {
        let Ok(text) = fs::read_to_string(path) else {
            continue;
        };
        if !marker_re.is_match(&text) {
            continue;
        }
        for line in text.lines() {
            let Some(caps) = row_re.captures(line) else {
                continue;
            };
            let sample_prefix = caps.get(1)?.as_str().trim();
            let channel = caps.get(2)?.as_str().to_string();
            let pool = caps.get(3)?.as_str().to_ascii_uppercase();
            let category = caps.get(4)?.as_str().trim();
            let sample = format!("{sample_prefix} {category}");
            if sample.is_empty() {
                continue;
            }
            let entries = maps.entry(pool).or_default();
            if entries
                .iter()
                .any(|(c, s)| (c == &channel && s != &sample) || (s == &sample && c != &channel))
            {
                return None;
            }
            if !entries.iter().any(|(c, s)| c == &channel && s == &sample) {
                entries.push((channel, sample));
            }
        }
    }
    let complete = maps.len() >= 1
        && maps.values().all(|entries| {
            entries.len() == 6
                && entries
                    .iter()
                    .map(|(channel, _)| channel.as_str())
                    .collect::<BTreeSet<_>>()
                    == ["126", "127", "128", "129", "130", "131"]
                        .into_iter()
                        .collect::<BTreeSet<_>>()
        });
    complete.then_some(maps)
}

pub(crate) fn expand_multiplex_rows(
    headers: &[String],
    rows: &[Vec<String>],
    facts: &ProjectFacts,
    manuscript_sources: &[String],
) -> Option<(Vec<Vec<String>>, Vec<ValidationIssue>)> {
    let text = source_text(facts);
    let data_i = headers.iter().position(|h| h == "comment[data file]")?;
    let parsed_maps = [
        channel_sample_map(&facts.sample_protocol),
        channel_sample_map(&facts.data_protocol),
    ];
    let parsed_map = match (parsed_maps[0].as_ref(), parsed_maps[1].as_ref()) {
        (Some(sample), Some(data))
            if {
                let mut left = sample.clone();
                let mut right = data.clone();
                left.sort();
                right.sort();
                left == right
            } =>
        {
            Some(sample.clone())
        }
        (Some(_), Some(_)) => return None,
        (Some(map), None) | (None, Some(map)) => Some(map.clone()),
        (None, None) => None,
    };
    let pool_maps = publication_pool_maps(manuscript_sources);
    let declared = channels(&text).or_else(|| file_name_channels(rows, data_i));
    let (source, labels, mapped) = if let Some(map) = parsed_map {
        if let Some((source, labels)) = declared {
            let expected = labels
                .iter()
                .map(|l| l.trim_start_matches("TMT").trim_start_matches("ITRAQ"))
                .collect::<BTreeSet<_>>();
            if map.len() == labels.len() && map.iter().all(|(c, _)| expected.contains(c.as_str())) {
                (source, labels, Some(map))
            } else {
                (source, labels, None)
            }
        } else if let Some((source, labels)) = inferred_kit(&map) {
            (source, labels, Some(map))
        } else {
            return None;
        }
    } else {
        let (source, labels) = declared?;
        (source, labels, None)
    };
    let label_i = headers.iter().position(|h| h == "comment[label]")?;
    let source_i = headers.iter().position(|h| h == "source name")?;
    let assay_i = headers.iter().position(|h| h == "assay name")?;
    let data_i = headers.iter().position(|h| h == "comment[data file]")?;
    // Rows that already carry more than one label are per-channel rows (an
    // earlier projection pass expanded them); expanding them again would
    // multiply every row by every channel (PXD040313: 432 rows became 6,912).
    // They stay as they are. When their source names are still the expansion
    // placeholders (`<source> <label>`), the sample map stays unresolved.
    let present_labels: BTreeSet<String> = rows
        .iter()
        .filter_map(|row| row.get(label_i))
        .map(|v| v.trim().to_ascii_lowercase())
        .filter(|v| !v.is_empty() && v != "not available" && v != "not applicable")
        .collect();
    if present_labels.len() > 1 {
        let placeholder = rows
            .iter()
            .any(|row| match (row.get(source_i), row.get(label_i)) {
                (Some(s), Some(l)) => {
                    !l.trim().is_empty() && s.ends_with(&format!(" {}", l.trim()))
                }
                _ => false,
            });
        if !placeholder {
            return None;
        }
        let issues = vec![ValidationIssue {
            level: "error".into(),
            code: "template_multiplex_sample_map_unresolved".into(),
            row: 0,
            column: "source name".into(),
            message: format!("{source} channels are identified, but channel-to-sample assignments are not identified"),
        }];
        return Some((rows.to_vec(), issues));
    }
    let mut pool_row_assignments = Vec::with_capacity(rows.len());
    for row in rows {
        let pool_assignments = pool_maps.as_ref().and_then(|maps| {
            let data_file = row.get(data_i)?;
            let pool = data_file.char_indices().find_map(|(start, _)| {
                let candidate = &data_file[start..];
                let end = candidate
                    .char_indices()
                    .find(|(_, c)| !c.is_ascii_alphanumeric())
                    .map(|(i, _)| i)
                    .unwrap_or(candidate.len());
                let token = &candidate[..end];
                (token.len() >= 5
                    && token[..4].eq_ignore_ascii_case("POOL")
                    && token[4..].chars().all(|c| c.is_ascii_digit())
                    && (start == 0
                        || !data_file[..start]
                            .chars()
                            .next_back()
                            .is_some_and(|c| c.is_ascii_alphanumeric()))
                    && (start + end == data_file.len()
                        || !data_file[start + end..]
                            .chars()
                            .next()
                            .is_some_and(|c| c.is_ascii_alphanumeric())))
                .then(|| token.to_ascii_uppercase())
            })?;
            maps.get(&pool)
        });
        pool_row_assignments.push(pool_assignments.cloned());
    }
    let protocol_agrees = mapped.as_ref().map_or(true, |map| {
        let mut expected = map.clone();
        expected.sort();
        pool_row_assignments.iter().all(|assignments| {
            assignments.as_ref().is_some_and(|pool| {
                let mut actual = pool.clone();
                actual.sort();
                actual == expected
            })
        })
    });
    let pool_mapped = pool_maps.is_some()
        && protocol_agrees
        && source.starts_with("TMT")
        && labels.len() == 6
        && labels
            .iter()
            .map(|label| label.trim_start_matches("TMT"))
            .collect::<BTreeSet<_>>()
            == ["126", "127", "128", "129", "130", "131"]
                .into_iter()
                .collect::<BTreeSet<_>>()
        && pool_row_assignments.iter().all(Option::is_some);
    let row_assignments = if pool_mapped {
        pool_row_assignments
    } else {
        vec![mapped.clone(); rows.len()]
    };
    let mut out = Vec::with_capacity(rows.len() * labels.len());
    for (row, assignments) in rows.iter().zip(row_assignments) {
        let expansion_labels: Vec<(String, Option<String>)> = if let Some(assignments) = assignments
        {
            assignments
                .iter()
                .map(|(channel, sample)| {
                    let label = if source.starts_with("iTRAQ") {
                        format!("ITRAQ{channel}")
                    } else if source == "dimethyl" {
                        match channel.as_str() {
                            "dimethyl0" => "NT=DIMETHYL0;AC=PRIDE:0000848".into(),
                            "dimethyl4" => "NT=DIMETHYL4;AC=PRIDE:0000850".into(),
                            _ => "NT=DIMETHYL8;AC=PRIDE:0000852".into(),
                        }
                    } else if source == "ICPL" {
                        channel.clone()
                    } else {
                        format!("TMT{channel}")
                    };
                    (label, Some(sample.clone()))
                })
                .collect()
        } else {
            labels.iter().cloned().map(|label| (label, None)).collect()
        };
        for (label, sample) in &expansion_labels {
            let mut expanded = row.clone();
            expanded[label_i] = label.clone();
            if let Some(sample) = sample {
                expanded[source_i] = sample.clone();
                expanded[assay_i] = format!("{} {}", row[assay_i], label);
            } else {
                expanded[source_i] = format!("{} {}", row[source_i], label);
                expanded[assay_i] = format!("{} {}", row[assay_i], label);
            }
            let _ = &row[data_i];
            out.push(expanded);
        }
    }
    let issues = if pool_mapped || (mapped.is_some() && (pool_maps.is_none() || protocol_agrees)) {
        vec![ValidationIssue {
            level: "warning".into(),
            code: "template_multiplex_sample_map_applied".into(),
            row: 0,
            column: "source name".into(),
            message: format!(
                "applied explicit {source} channel-to-sample map from source metadata"
            ),
        }]
    } else {
        vec![
            ValidationIssue { level: "warning".into(), code: "template_multiplex_rows_expanded".into(), row: 0, column: "comment[label]".into(), message: format!("expanded rows using {source} channels from source metadata"), },
            ValidationIssue { level: "error".into(), code: "template_multiplex_sample_map_unresolved".into(), row: 0, column: "source name".into(), message: format!("{source} channels are identified, but channel-to-sample assignments are not identified"), },
        ]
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
    fn dimethyl_detection_rejects_drugs_and_tripletof() {
        assert!(channels("2-chloro-4-((2,5-dimethyl-1-phenyl)-1H-imidazol)").is_none());
        assert!(channels("TripleTOF 6600 was used for acquisition").is_none());
        assert!(channels("Triple TOF 5600 label-free SWATH").is_none());
    }

    #[test]
    fn explicit_plex_channel_sets_are_complete() {
        let (_, tmt) = channels("methods used TMT10plex").unwrap();
        assert_eq!(tmt.len(), 10);
        assert_eq!(tmt[0], "TMT126");
        let (_, silac) = channels("heavy and light SILAC").unwrap();
        assert_eq!(silac, vec!["SILAC light", "SILAC heavy"]);
        let (_, dimethyl) = channels(
            "light and heavy dimethyl labeling DimethLys0 DimethNter0 DimethLys4 DimethNter4",
        )
        .unwrap();
        assert_eq!(dimethyl, vec!["dimethyl0", "dimethyl4"]);
    }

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
    fn explicit_pooled_dimethyl_pair_is_two_channel() {
        assert_eq!(
            channels("DMSO-treated peptides were light dimethylated (+28 Da) and trametinib-treated peptides were heavy dimethylated (+36 Da); samples were pooled"),
            Some(("dimethyl", vec!["dimethyl0".into(), "dimethyl8".into()]))
        );
    }

    #[test]
    fn pooled_18o_internal_standard_is_two_channel_but_atp_is_not() {
        assert_eq!(
            channels(
                "10 ug of unlabeled peptides was mixed with 10 ug 18O-labeled internal standard"
            ),
            Some(("18O", vec!["18o light".into(), "18o heavy".into()]))
        );
        assert!(channels("18O-labeled ATP was added to the reaction").is_none());
    }
    #[test]
    fn numeric_sample_ids_do_not_infer_a_kit() {
        assert!(inferred_kit(
            &channel_sample_map("126: 1, 127: 2, 128: 3, 129: 4, 130: 5, 131: 6").unwrap()
        )
        .is_none());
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
        let (out, issues) = expand_multiplex_rows(&headers, &rows, &facts, &[]).unwrap();
        assert_eq!(out.len(), 10);
        assert_eq!(out[0][3], "TMT126");
        assert_eq!(issues[1].code, "template_multiplex_sample_map_unresolved");
        // A second pass over the expanded rows keeps them and the open sample map.
        let (again, again_issues) = expand_multiplex_rows(&headers, &out, &facts, &[]).unwrap();
        assert_eq!(again, out);
        assert_eq!(
            again_issues[0].code,
            "template_multiplex_sample_map_unresolved"
        );
        // Per-channel rows with real sample names are left alone.
        let mut named = out.clone();
        for (k, row) in named.iter_mut().enumerate() {
            row[0] = format!("donor {k}");
        }
        assert!(expand_multiplex_rows(&headers, &named, &facts, &[]).is_none());
    }

    #[test]
    fn explicit_channel_sample_map_replaces_source_names() {
        let facts = ProjectFacts {
            quantification_methods: vec!["TMT 6-plex".into()],
            sample_protocol: "126: HC_Replicate 1, 127: MCI_Replicate 1, 128: AD_Replicate 1, 129: HC_Replicate 2, 130: MCI_Replicate 2, 131: AD_Replicate 2".into(),
            ..Default::default()
        };
        assert_eq!(
            channel_sample_map(&facts.sample_protocol).map(|m| m.len()),
            Some(6)
        );
        let sentence = "(126: PalT, 127N: Pal, 131: DSig. Following labeling, samples were pooled)";
        assert_eq!(
            channel_sample_map(sentence).unwrap().last().unwrap().1,
            "DSig"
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
        let (out, issues) = expand_multiplex_rows(&headers, &rows, &facts, &[]).unwrap();
        assert_eq!(out.len(), 6);
        assert_eq!(out[0][0], "HC_Replicate 1");
        assert_eq!(out[0][3], "TMT126");
        assert_eq!(out[1][0], "MCI_Replicate 1");
        assert_eq!(issues[0].code, "template_multiplex_sample_map_applied");
    }

    #[test]
    fn publication_pool_table_requires_complete_pool_maps() {
        let path =
            std::env::temp_dir().join(format!("pride_scp_tmt_pool_map_{}.txt", std::process::id()));
        let text = "Table 2\nSample table of two TMT-sixplex pools.\n\n1 A 126 POOL1 tissue\n2 B 127 POOL1 tissue\n3 C 128 POOL1 tissue\n4 D 129 POOL1 tissue\n5 E 130 POOL1 tissue\n6 F 131 POOL1 tissue\n7 G 126 POOL2 tissue\n8 H 127 POOL2 tissue\n9 I 128 POOL2 tissue\n10 J 129 POOL2 tissue\n11 K 130 POOL2 tissue\n12 L 131 POOL2 tissue\n";
        std::fs::write(&path, text).unwrap();
        let maps = publication_pool_maps(&[path.display().to_string()]).unwrap();
        assert_eq!(maps["POOL1"].len(), 6);
        assert_eq!(maps["POOL1"][0], ("126".into(), "A tissue".into()));
        assert_eq!(maps["POOL2"][5], ("131".into(), "L tissue".into()));
        std::fs::remove_file(path).unwrap();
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
    fn icpl_channel_sets_use_canonical_pride_labels() {
        let (source, labels) = channels("ICPL4plex labeling").unwrap();
        assert_eq!(source, "ICPL");
        assert_eq!(labels, ["ICPL0", "ICPL4", "ICPL6", "ICPL10"]);
    }
    #[test]
    fn dimethyl_channel_sets_use_canonical_pride_labels() {
        let (source, labels) = channels("reductive dimethyl labeling dimethyl_0_4_8").unwrap();
        assert_eq!(source, "dimethyl");
        assert_eq!(labels, ["dimethyl0", "dimethyl4", "dimethyl8"]);
    }
    #[test]
    fn oxygen18_channels_use_canonical_pride_labels() {
        let (source, labels) = channels("18O labeling with light and heavy channels").unwrap();
        assert_eq!(source, "18O");
        assert_eq!(labels, ["18o light", "18o heavy"]);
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
    #[test]
    fn cr_7GWloL_pool_token_boundaries_through_expansion() {
        let facts = ProjectFacts {
            quantification_methods: vec!["TMT 6-plex".into()],
            ..Default::default()
        };
        let headers = vec![
            "source name".into(),
            "assay name".into(),
            "comment[data file]".into(),
            "comment[label]".into(),
        ];
        let path = std::env::temp_dir().join(format!("pool-boundary-{}", std::process::id()));
        let text = "Table 2\nSample table of two TMT-sixplex pools.\n1 A 126 POOL1 tissue\n2 B 127 POOL1 tissue\n3 C 128 POOL1 tissue\n4 D 129 POOL1 tissue\n5 E 130 POOL1 tissue\n6 F 131 POOL1 tissue\n";
        std::fs::write(&path, text).unwrap();
        let mapped_rows = vec![
            vec![
                "old".into(),
                "assay".into(),
                "run_POOL1_F1.raw".into(),
                "na".into(),
            ],
            vec![
                "old".into(),
                "assay".into(),
                "run-POOL1-F1.raw".into(),
                "na".into(),
            ],
            vec![
                "old".into(),
                "assay".into(),
                "run.POOL1.F1.raw".into(),
                "na".into(),
            ],
        ];
        let (out, issues) = expand_multiplex_rows(
            &headers,
            &mapped_rows,
            &facts,
            &[path.display().to_string()],
        )
        .unwrap();
        assert_eq!(out.len(), 18);
        assert!(out
            .iter()
            .any(|row| row[0] == "A tissue" && row[3] == "TMT126"));
        assert!(out
            .iter()
            .any(|row| row[0] == "F tissue" && row[3] == "TMT131"));
        assert!(issues
            .iter()
            .any(|issue| issue.code == "template_multiplex_sample_map_applied"));
        assert!(!issues
            .iter()
            .any(|issue| issue.code == "template_multiplex_sample_map_unresolved"));

        let embedded = vec![vec![
            "old".into(),
            "assay".into(),
            "run_POOL1A_F1.raw".into(),
            "na".into(),
        ]];
        let (out, issues) =
            expand_multiplex_rows(&headers, &embedded, &facts, &[path.display().to_string()])
                .unwrap();
        assert_eq!(out[0][0], "old TMT126");
        assert!(issues
            .iter()
            .any(|issue| issue.code == "template_multiplex_rows_expanded"));
        assert!(issues
            .iter()
            .any(|issue| issue.code == "template_multiplex_sample_map_unresolved"));
        std::fs::remove_file(path).unwrap();
    }

    #[allow(non_snake_case)]
    #[test]
    fn cr_7GWloU_publication_map_rejected_for_tmt10() {
        let path = std::env::temp_dir().join(format!("pool-kit-{}", std::process::id()));
        let text = "Table 2\nSample table of two TMT-sixplex pools.\n1 A 126 POOL1 tissue\n2 B 127 POOL1 tissue\n3 C 128 POOL1 tissue\n4 D 129 POOL1 tissue\n5 E 130 POOL1 tissue\n6 F 131 POOL1 tissue\n";
        std::fs::write(&path, text).unwrap();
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
            "original".into(),
            "assay".into(),
            "run_POOL1.raw".into(),
            "na".into(),
        ]];
        let (out, issues) =
            expand_multiplex_rows(&headers, &rows, &facts, &[path.display().to_string()]).unwrap();
        assert_eq!(out.len(), 10);
        assert!(out.iter().all(|row| row[0].starts_with("original TMT")));
        assert!(out.iter().all(|row| ![
            "A tissue", "B tissue", "C tissue", "D tissue", "E tissue", "F tissue"
        ]
        .contains(&row[0].as_str())));
        assert_eq!(issues[1].code, "template_multiplex_sample_map_unresolved");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn identical_pool_rows_are_deduplicated_but_conflicts_rejected() {
        let path = std::env::temp_dir().join(format!("pool-regression-{}", std::process::id()));
        let text = "Table 2\nSample table of two TMT-sixplex pools.\n1 A 126 POOL1 tissue\n2 B 127 POOL1 tissue\n3 C 128 POOL1 tissue\n4 D 129 POOL1 tissue\n5 E 130 POOL1 tissue\n6 F 131 POOL1 tissue\n";
        std::fs::write(&path, text).unwrap();
        assert_eq!(
            publication_pool_maps(&[path.display().to_string(), path.display().to_string()])
                .unwrap()["POOL1"]
                .len(),
            6
        );
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn cr_7IGpOU_publication_pool_conflict_abstains() {
        let path = std::env::temp_dir().join(format!("pool-conflict-{}", std::process::id()));
        std::fs::write(&path, "Table 2\nSample table of two TMT-sixplex pools.\n1 A 126 POOL1 tissue\n2 B 127 POOL1 tissue\n3 C 128 POOL1 tissue\n4 D 129 POOL1 tissue\n5 E 130 POOL1 tissue\n6 F 131 POOL1 tissue\n").unwrap();
        let facts = ProjectFacts {
            sample_protocol: "TMT 6-plex, 126: X, 127: Y, 128: Z, 129: Q, 130: R, 131: S".into(),
            ..Default::default()
        };
        let headers = [
            "source name",
            "assay name",
            "comment[data file]",
            "comment[label]",
        ]
        .into_iter()
        .map(String::from)
        .collect::<Vec<_>>();
        let rows = vec![vec![
            "pool".into(),
            "assay".into(),
            "POOL1.raw".into(),
            "".into(),
        ]];
        let (_, issues) =
            expand_multiplex_rows(&headers, &rows, &facts, &[path.display().to_string()]).unwrap();
        assert!(issues
            .iter()
            .any(|i| i.code == "template_multiplex_sample_map_unresolved"));
        std::fs::remove_file(path).unwrap();
    }
}

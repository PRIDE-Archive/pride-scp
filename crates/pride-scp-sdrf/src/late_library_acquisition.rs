//! Library-DDA / sample-DIA split: a methods text that acquires the study
//! samples in DIA and a pooled spectral library in DDA assigns DDA to the
//! library-named runs and DIA to the other runs.

use crate::{archive_name_tokens, header_first_index, is_missing_cell_value};
use crate::{serialized_acquisition_value, EvidenceItem, ValidationIssue};
use regex::Regex;
use std::collections::BTreeSet;

/// Evidence refs when every acquisition statement fits the split: DDA only in
/// sentences about a library, at least one non-library DIA acquisition
/// sentence, and no sentence that names DIA for a library or both modes.
fn library_dda_sample_dia_refs(evidence: &[EvidenceItem]) -> Option<Vec<String>> {
    let dda = Regex::new(r"\bdda\b|data[- ]dependent").ok()?;
    let dia = Regex::new(r"\bdia\b|dia-?pasef|data[- ]independent|\bswath\b").ok()?;
    let library = Regex::new(r"\blibrar(?:y|ies)\b").ok()?;
    let acquired = Regex::new(r"\b(?:acquir\w*|measured|recorded|analy[sz]ed)\b").ok()?;
    let library_dda_evidence = Regex::new(
        r"(?i)(?:\b(?:acquir\w*|measur\w*|record\w*|analy[sz]\w*)\b[^.;]{0,40}\blibrar(?:y|ies)\b[^.;]{0,40}(?:\bdda\b|data[- ]dependent)|\blibrar(?:y|ies)\b[^.;]{0,40}\b(?:acquir\w*|measur\w*|record\w*|analy[sz]\w*)\b[^.;]{0,40}(?:\bdda\b|data[- ]dependent))",
    )
    .ok()?;
    let sentence_end = Regex::new(r"[.;]\s+|\n").ok()?;
    let (mut library_dda, mut sample_dia) = (false, false);
    let mut refs = Vec::new();
    for item in evidence {
        let text = item.text.to_ascii_lowercase();
        let mut used = false;
        for sentence in sentence_end.split(&text) {
            let (has_dda, has_dia) = (dda.is_match(sentence), dia.is_match(sentence));
            let has_library = library.is_match(sentence);
            match (has_dda, has_dia) {
                (true, true) => return None,
                (true, false) if !has_library => return None,
                (true, false) if has_library && library_dda_evidence.is_match(sentence) => {
                    library_dda = used_true(&mut used)
                }
                (true, false) => return None,
                (false, true) if has_library => return None,
                (false, true) if acquired.is_match(sentence) => sample_dia = used_true(&mut used),
                _ => {}
            }
        }
        if used {
            refs.push(item.id.clone());
        }
    }
    (library_dda && sample_dia).then_some(refs)
}

fn used_true(used: &mut bool) -> bool {
    *used = true;
    true
}

fn is_library_run(data_file: &str) -> bool {
    let base = data_file.rsplit(['/', '\\']).next().unwrap_or(data_file);
    archive_name_tokens(base)
        .iter()
        .any(|t| matches!(t.as_str(), "lib" | "library" | "speclib"))
}

fn has_explicit_mode_token(data_file: &str) -> bool {
    let base = data_file.rsplit(['/', '\\']).next().unwrap_or(data_file);
    archive_name_tokens(base).iter().any(|t| {
        matches!(
            t.as_str(),
            "dda" | "dia" | "ddapasef" | "diapasef" | "swath" | "prm" | "srm"
        )
    })
}

pub(crate) fn apply_file_named_acquisition_rows(
    headers: &[String],
    rows: &mut [Vec<String>],
    evidence: &[EvidenceItem],
) -> Vec<ValidationIssue> {
    let (Some(acq), Some(file)) = (
        header_first_index(headers, "comment[proteomics data acquisition method]"),
        header_first_index(headers, "comment[data file]"),
    ) else {
        return Vec::new();
    };
    let protocol = evidence
        .iter()
        .filter(|item| item.source_kind == "pride_project")
        .filter(|item| {
            let label = item.source_label.to_ascii_lowercase();
            label.contains("sampleprocessingprotocol") || label.contains("dataprocessingprotocol")
        })
        .collect::<Vec<_>>();
    let text = protocol
        .iter()
        .map(|item| item.text.to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join("\n");
    let refs = |terms: &[&str]| {
        protocol
            .iter()
            .filter(|item| {
                let hay = item.text.to_ascii_lowercase().replace('_', " ");
                terms.iter().any(|term| hay.contains(term))
            })
            .map(|item| item.id.clone())
            .collect::<Vec<_>>()
    };
    let normalized_text = text.replace('_', " ");
    let prm_refs = || {
        protocol
            .iter()
            .filter(|item| {
                let normalized = item.text.replace('_', " ");
                Regex::new(r"(?i)\bprm\b|parallel[- ]reaction monitoring")
                    .is_ok_and(|re| re.is_match(&normalized))
            })
            .map(|item| item.id.clone())
            .collect::<Vec<_>>()
    };

    let dia_pasef = normalized_text.contains("dia-pasef")
        && (normalized_text.contains("py diaid") || normalized_text.contains("pydiaid"));
    let dda_pasef = normalized_text.contains("dda-pasef");
    let mixed_dia_dda =
        normalized_text.contains("data-independent") && normalized_text.contains("data-dependent");
    let swath_file =
        Regex::new(r"(?i)(?:^|[_\-.])sw(?:[_\-.]|$)").expect("static SW filename token regex");
    let swath = normalized_text.contains("swath") && normalized_text.contains("srm");
    let prm = Regex::new(r"(?i)\bprm\b|parallel[- ]reaction monitoring")
        .expect("static PRM protocol regex")
        .is_match(&normalized_text);
    let mut applied = 0usize;
    let mut sources = BTreeSet::new();
    for row in rows.iter_mut() {
        if !is_missing_cell_value(&row[acq]) {
            continue;
        }
        let name = row[file].to_ascii_lowercase();
        let (value, evidence_refs) = if dda_pasef && name.contains("ddapasef") {
            (
                "NT=data-dependent acquisition;AC=PRIDE:0000627",
                refs(&["dda-pasef"]),
            )
        } else if dia_pasef && name.contains("pydiaid") {
            ("Data-independent acquisition", refs(&["dia-pasef"]))
        } else if mixed_dia_dda && name.contains("tims") && name.ends_with(".d.zip") {
            (
                "Data-independent acquisition",
                refs(&["data-independent", "data-dependent"]),
            )
        } else if swath && swath_file.is_match(&name) {
            ("Data-independent acquisition", refs(&["swath", "srm"]))
        } else if prm
            && Regex::new(r"(?i)(^|[^a-z0-9])prm(?:r+)?([^a-z0-9]|$)")
                .is_ok_and(|re| re.is_match(&name))
        {
            (
                "NT=Parallel reaction monitoring;AC=PRIDE:0000629",
                prm_refs(),
            )
        } else {
            continue;
        };
        if evidence_refs.is_empty() {
            continue;
        }
        row[acq] = value.into();
        applied += 1;
        sources.extend(evidence_refs);
    }
    if applied == 0 {
        return Vec::new();
    }
    vec![ValidationIssue {
        level: "warning".into(),
        code: "file_named_acquisition_applied".into(),
        row: 0,
        column: headers[acq].clone(),
        message: format!(
            "set acquisition on {applied} file-named row(s) from refs {}",
            sources.into_iter().collect::<Vec<_>>().join(", ")
        ),
    }]
}

/// Applies only when the table has both library-named and other runs and no
/// filename carries its own mode token.
pub(crate) fn apply_library_dda_sample_dia_rows(
    headers: &[String],
    rows: &mut [Vec<String>],
    evidence: &[EvidenceItem],
) -> Vec<ValidationIssue> {
    let (Some(acq), Some(file)) = (
        header_first_index(headers, "comment[proteomics data acquisition method]"),
        header_first_index(headers, "comment[data file]"),
    ) else {
        return Vec::new();
    };
    if !rows.iter().any(|row| is_missing_cell_value(&row[acq]))
        || rows.iter().any(|row| has_explicit_mode_token(&row[file]))
    {
        return Vec::new();
    }
    let library_runs = rows.iter().filter(|row| is_library_run(&row[file])).count();
    if library_runs == 0 || library_runs == rows.len() {
        return Vec::new();
    }
    let Some(refs) = library_dda_sample_dia_refs(evidence) else {
        return Vec::new();
    };
    let mut applied = 0usize;
    for row in rows.iter_mut() {
        if !is_missing_cell_value(&row[acq]) {
            continue;
        }
        let mode = if is_library_run(&row[file]) {
            "data-dependent acquisition"
        } else {
            "data-independent acquisition"
        };
        row[acq] = serialized_acquisition_value(mode);
        applied += 1;
    }
    vec![ValidationIssue {
        level: "warning".into(),
        code: "library_dda_sample_dia_acquisition_applied".into(),
        row: 0,
        column: headers[acq].clone(),
        message: format!(
            "set DDA on library-named runs and DIA on other runs for {applied} row(s) from refs {}",
            refs.join(", ")
        ),
    }]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diabetes_filename_is_not_dia_token() {
        let tokens = archive_name_tokens("Diabetes_patient_01.raw");
        assert!(!tokens.iter().any(|t| {
            matches!(t.as_str(), "dia" | "diapasef")
                || (t.starts_with("dia") && t[3..].chars().all(|c| c.is_ascii_digit()))
        }));
    }

    #[test]
    fn mean_squared_error_mse_is_not_dia_evidence() {
        assert!(!crate::acquisition_mentions("mean squared error (MSE)").1);
    }

    fn item(id: &str, text: &str) -> EvidenceItem {
        EvidenceItem {
            id: id.into(),
            source_kind: "pride_project".into(),
            source_label: "project:sampleProcessingProtocol".into(),
            text: text.into(),
        }
    }

    fn table(files: &[&str]) -> (Vec<String>, Vec<Vec<String>>) {
        let headers = vec![
            "comment[proteomics data acquisition method]".to_string(),
            "comment[data file]".to_string(),
        ];
        let rows = files
            .iter()
            .map(|f| vec!["not available".to_string(), f.to_string()])
            .collect();
        (headers, rows)
    }

    const SPLIT: &str = "The data was acquired in data independent acquisition mode. \
        Pooled condition samples were used to acquire library data in data dependent acquisition mode.";

    #[test]
    fn file_names_need_matching_protocol_evidence() {
        let headers = vec![
            "comment[proteomics data acquisition method]".into(),
            "comment[data file]".into(),
        ];
        let mut rows = vec![
            vec!["not available".into(), "x_DDAPASEF.d.zip".into()],
            vec!["not available".into(), "x_pydiaid.d.zip".into()],
        ];
        let evidence = vec![item(
            "P",
            "DIA-PASEF windows were designed by py_diAID. Biotinylated data were acquired in DDA-PASEF mode.",
        )];
        let issues = apply_file_named_acquisition_rows(&headers, &mut rows, &evidence);
        assert_eq!(issues.len(), 1);
        assert!(rows[0][0].contains("data-dependent"));
        assert_eq!(rows[1][0], "Data-independent acquisition");
    }

    #[test]
    fn file_names_with_prm_tokens_use_matching_protocol_evidence() {
        let headers = vec![
            "comment[proteomics data acquisition method]".into(),
            "comment[data file]".into(),
        ];
        let mut rows = vec![
            vec!["not available".into(), "000_Full_PRM_C18.raw".into()],
            vec!["not available".into(), "000_Full_PRMr_C18.raw".into()],
            vec!["not available".into(), "000_Full_PRMrr_C18.raw".into()],
        ];
        let evidence = vec![item(
            "P",
            "Peptides were specifically monitored using LC-MS and parallel-reaction monitoring.",
        )];
        let issues = apply_file_named_acquisition_rows(&headers, &mut rows, &evidence);
        assert_eq!(issues.len(), 1);
        assert!(rows
            .iter()
            .all(|row| { row[0] == "NT=Parallel reaction monitoring;AC=PRIDE:0000629" }));
    }
    #[test]
    fn file_names_without_protocol_are_left_unresolved() {
        let headers = vec![
            "comment[proteomics data acquisition method]".into(),
            "comment[data file]".into(),
        ];
        let mut rows = vec![vec!["not available".into(), "x_DDAPASEF.d.zip".into()]];
        assert!(apply_file_named_acquisition_rows(&headers, &mut rows, &[]).is_empty());
        assert_eq!(rows[0][0], "not available");
    }

    #[test]
    fn library_runs_get_dda_and_sample_runs_get_dia() {
        let (headers, mut rows) = table(&[
            "x_TC1_Mpos_DMSO.raw",
            "x_TC1_Mpos_IBE.raw",
            "x_Lib_Mpos_DMSO.raw",
        ]);
        let issues = apply_library_dda_sample_dia_rows(&headers, &mut rows, &[item("E1", SPLIT)]);
        assert_eq!(issues.len(), 1);
        assert_eq!(
            rows[0][0],
            "NT=data-independent acquisition;AC=PRIDE:0000450"
        );
        assert_eq!(
            rows[1][0],
            "NT=data-independent acquisition;AC=PRIDE:0000450"
        );
        assert_eq!(rows[2][0], "NT=data-dependent acquisition;AC=PRIDE:0000627");
    }

    #[test]
    fn split_fails_closed_without_exact_source_shape() {
        let files = ["a_sample.raw", "a_lib.raw"];
        // No library-named run.
        let (h, mut rows) = table(&["a_s1.raw", "a_s2.raw"]);
        assert!(apply_library_dda_sample_dia_rows(&h, &mut rows, &[item("E1", SPLIT)]).is_empty());
        // DDA also used outside the library.
        let (h, mut rows) = table(&files);
        let other = format!("{SPLIT} Phospho samples were acquired in DDA mode.");
        assert!(apply_library_dda_sample_dia_rows(&h, &mut rows, &[item("E1", &other)]).is_empty());
        // DIA library (e.g. gas-phase fractionation) is not this design.
        let (h, mut rows) = table(&files);
        let dia_lib =
            "Samples were acquired in DIA mode. A chromatogram library was acquired in DIA.";
        assert!(
            apply_library_dda_sample_dia_rows(&h, &mut rows, &[item("E1", dia_lib)]).is_empty()
        );
        // Filenames with their own mode tokens are left to row-scoped logic.
        let (h, mut rows) = table(&["a_DIA_1.raw", "a_lib.raw"]);
        assert!(apply_library_dda_sample_dia_rows(&h, &mut rows, &[item("E1", SPLIT)]).is_empty());
        // Searching against a library does not prove that library data was acquired in DDA.
        let (h, mut rows) = table(&files);
        let search_only =
            "Samples were acquired in DDA mode and searched against a spectral library. Other samples were acquired in DIA mode.";
        assert!(
            apply_library_dda_sample_dia_rows(&h, &mut rows, &[item("E1", search_only)]).is_empty()
        );
        // Internal dots in a filename do not hide the library token.
        let (h, mut rows) = table(&["batch.1_sample.raw", "batch.1_library.raw"]);
        assert_eq!(
            apply_library_dda_sample_dia_rows(&h, &mut rows, &[item("E1", SPLIT)]).len(),
            1
        );
        assert_eq!(
            rows[0][0],
            "NT=data-independent acquisition;AC=PRIDE:0000450"
        );
        assert_eq!(rows[1][0], "NT=data-dependent acquisition;AC=PRIDE:0000627");
        let (h, mut rows) = table(&["sample.1_DDA.raw", "sample.1_library.raw"]);
        assert!(apply_library_dda_sample_dia_rows(&h, &mut rows, &[item("E1", SPLIT)]).is_empty());
        // Concrete values are never overwritten.
        let (h, mut rows) = table(&files);
        rows[0][0] = "Data-independent acquisition".into();
        rows[1][0] = "Data-independent acquisition".into();
        assert!(apply_library_dda_sample_dia_rows(&h, &mut rows, &[item("E1", SPLIT)]).is_empty());
    }
    #[allow(non_snake_case)]
    #[test]
    fn cr_7GWlnz_prm_filename_boundary() {
        let headers = vec![
            "comment[proteomics data acquisition method]".into(),
            "comment[data file]".into(),
        ];
        let mut rows = vec![
            vec!["not available".into(), "000_Full_PRM_C18.raw".into()],
            vec!["not available".into(), "000_Full_PRMT5_C18.raw".into()],
            vec!["not available".into(), "000_Full_PRMrr_C18.raw".into()],
        ];
        let evidence = vec![
            EvidenceItem {
                id: "PRM-EVIDENCE".into(),
                source_kind: "pride_project".into(),
                source_label: "sampleProcessingProtocol".into(),
                text: "Peptides were specifically monitored using parallel-reaction monitoring."
                    .into(),
            },
            EvidenceItem {
                id: "PRMT5-EVIDENCE".into(),
                source_kind: "pride_project".into(),
                source_label: "dataProcessingProtocol".into(),
                text: "PRMT5 kinase abundance was measured in the processed data.".into(),
            },
        ];
        let issues = apply_file_named_acquisition_rows(&headers, &mut rows, &evidence);
        assert_eq!(issues.len(), 1);
        assert!(rows[0][0].contains("Parallel reaction monitoring"));
        assert_eq!(rows[1][0], "not available");
        assert!(rows[2][0].contains("Parallel reaction monitoring"));
        assert!(issues[0].message.contains("PRM-EVIDENCE"));
        assert!(!issues[0].message.contains("PRMT5-EVIDENCE"));
    }

    #[allow(non_snake_case)]
    #[test]
    fn cr_7IGpOA_normalizes_underscores_for_each_prm_item() {
        let headers = vec![
            "comment[proteomics data acquisition method]".into(),
            "comment[data file]".into(),
        ];
        let mut rows = vec![
            vec!["not available".into(), "run_PRM_1.raw".into()],
            vec!["not available".into(), "run_PRMT5_1.raw".into()],
        ];
        let evidence = vec![item("P", "Acquisition used LC_PRM_MS.")];
        let issues = apply_file_named_acquisition_rows(&headers, &mut rows, &evidence);
        assert_eq!(issues.len(), 1);
        assert_eq!(
            rows[0][0],
            "NT=Parallel reaction monitoring;AC=PRIDE:0000629"
        );
        assert_eq!(rows[1][0], "not available");
    }
}

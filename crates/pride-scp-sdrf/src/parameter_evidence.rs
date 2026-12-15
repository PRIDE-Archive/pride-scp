//! Typed evidence extracted from materialized search parameter files.
//!
//! This module deliberately does not project values into SDRF rows. It only
//! turns source lines into small, provenance-carrying claims for a later,
//! row-aware consumer.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SearchParameterEvidenceKind {
    FastaDatabase,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchParameterEvidenceClaim {
    pub row_key: String,
    pub kind: SearchParameterEvidenceKind,
    pub value: String,
    pub source_path: String,
    pub source_line: usize,
    pub source_text: String,
}

/// Parse FASTA/database entries from one materialized `parameters.txt` file.
///
/// `row_key` is supplied by the caller because a parameter file name is not a
/// stable accession or row identity. Each semicolon-separated database entry
/// becomes a separate claim while retaining the exact source line.
pub fn parse_parameters_text(
    text: &str,
    row_key: impl Into<String>,
    source_path: impl Into<String>,
) -> Vec<SearchParameterEvidenceClaim> {
    let row_key = row_key.into();
    let source_path = source_path.into();
    text.lines()
        .enumerate()
        .filter_map(|(index, line)| {
            let (key, value) = line.split_once('\t')?;
            let key = key.trim();
            if !is_fasta_database_key(key) {
                return None;
            }
            let source_text = line.trim().to_string();
            let values = value
                .split(';')
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
                .collect::<Vec<_>>();
            Some((index + 1, source_text, values))
        })
        .flat_map(|(source_line, source_text, values)| {
            values.into_iter().map({
                let row_key = row_key.clone();
                let source_path = source_path.clone();
                let source_text = source_text.clone();
                move |value| SearchParameterEvidenceClaim {
                    row_key: row_key.clone(),
                    kind: SearchParameterEvidenceKind::FastaDatabase,
                    value,
                    source_path: source_path.clone(),
                    source_line,
                    source_text: source_text.clone(),
                }
            })
        })
        .collect()
}

/// Read and parse a materialized parameter file, using `path` only as
/// provenance. Row identity remains an explicit caller input.
pub fn parse_parameters_file(
    path: impl AsRef<Path>,
    row_key: impl Into<String>,
) -> std::io::Result<Vec<SearchParameterEvidenceClaim>> {
    let path = path.as_ref();
    let text = fs::read_to_string(path)?;
    Ok(parse_parameters_text(
        &text,
        row_key,
        path.display().to_string(),
    ))
}

fn is_fasta_database_key(key: &str) -> bool {
    let normalized = key.trim().to_ascii_lowercase().replace(['_', '-'], " ");
    matches!(
        normalized.trim(),
        "fasta file" | "fasta files" | "database" | "database file" | "database files"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_multiple_databases_without_accession_specific_logic() {
        let claims = parse_parameters_text(
            "Protein FDR\t0.01\nFasta file\tC:\\db\\human.fasta; C:\\db\\contaminants.fasta\n",
            "sample-17",
            "sources/search_parameters.txt",
        );
        assert_eq!(claims.len(), 2);
        assert_eq!(claims[0].row_key, "sample-17");
        assert_eq!(claims[0].value, r"C:\db\human.fasta");
        assert_eq!(claims[1].value, r"C:\db\contaminants.fasta");
        assert_eq!(claims[0].source_line, 2);
        assert_eq!(claims[0].source_path, "sources/search_parameters.txt");
        assert_eq!(claims[0].kind, SearchParameterEvidenceKind::FastaDatabase);
    }

    #[test]
    fn accepts_database_labels_and_ignores_unrelated_lines() {
        let claims = parse_parameters_text(
            "Database files\tprimary.fasta;\nEnzyme\tTrypsin\nFASTA_FILE\tdecoy.fasta\n",
            "row-a",
            "parameters.txt",
        );
        assert_eq!(
            claims
                .iter()
                .map(|claim| claim.value.as_str())
                .collect::<Vec<_>>(),
            ["primary.fasta", "decoy.fasta",]
        );
        assert_eq!(claims[0].source_text, "Database files\tprimary.fasta;");
    }

    #[test]
    fn does_not_create_claims_for_empty_or_non_tabular_lines() {
        let claims = parse_parameters_text(
            "Fasta file\t\nFasta file\t ;  \nFasta file: C:\\db\\human.fasta\n",
            "row-a",
            "parameters.txt",
        );
        assert!(claims.is_empty());
    }
}

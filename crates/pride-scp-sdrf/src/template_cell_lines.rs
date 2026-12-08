//! Cell line names in file names and project text, matched against a
//! vendored Cellosaurus subset (`templates/cell_lines.json`, written by
//! `scripts/vendor_cell_lines.py`).
//!
//! Rule (corpus precision 0.87 on even and 0.92 on odd accessions of
//! sdrf-annotated-datasets): a data file name names exactly one dictionary
//! cell line, and the project title, description or sample protocol names the
//! same cell line within six words of "cell". A cell line in the text only is
//! not used (precision 0.67).

use regex::Regex;
use serde::Deserialize;
use std::collections::{BTreeSet, HashMap};
use std::sync::OnceLock;

#[derive(Debug, Deserialize)]
pub(crate) struct CellLine {
    pub name: String,
    pub accession: String,
    #[serde(rename = "match")]
    forms: Vec<String>,
}

#[derive(Deserialize)]
struct Dictionary {
    cell_lines: Vec<CellLine>,
}

struct Index {
    lines: Vec<CellLine>,
    /// Forms without a digit, matched exactly (case and separators kept).
    exact: HashMap<String, usize>,
    /// Forms with a digit, matched lowercase without separators.
    normalized: HashMap<String, usize>,
}

fn normalize(value: &str) -> String {
    value
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn index() -> &'static Index {
    static INDEX: OnceLock<Index> = OnceLock::new();
    INDEX.get_or_init(|| {
        let dictionary: Dictionary =
            serde_json::from_str(include_str!("../templates/cell_lines.json"))
                .expect("vendored cell line dictionary");
        let mut exact = HashMap::new();
        let mut normalized = HashMap::new();
        for (i, line) in dictionary.cell_lines.iter().enumerate() {
            for form in &line.forms {
                if form.chars().any(|c| c.is_ascii_digit()) {
                    normalized.insert(normalize(form), i);
                } else {
                    exact.insert(form.clone(), i);
                }
            }
        }
        Index {
            lines: dictionary.cell_lines,
            exact,
            normalized,
        }
    })
}

/// Cell lines named by a word list: exact words, or one to three joined
/// words for forms with a digit (`HEK 293 T`).
fn find(words: &[&str]) -> BTreeSet<usize> {
    let index = index();
    let mut hits = BTreeSet::new();
    for i in 0..words.len() {
        if let Some(&k) = index.exact.get(words[i]) {
            hits.insert(k);
        }
        let mut joined = String::new();
        for word in words.iter().skip(i).take(3) {
            joined.push_str(&normalize(word));
            if let Some(&k) = index.normalized.get(&joined) {
                hits.insert(k);
            }
        }
    }
    hits
}

/// Dictionary cell lines named within six words of "cell" in the text.
pub(crate) fn text_cell_lines(text: &str) -> Vec<usize> {
    let re = Regex::new(r"[A-Za-z0-9]+(?:[-.][A-Za-z0-9]+)*").unwrap();
    let words: Vec<&str> = re.find_iter(text).map(|m| m.as_str()).collect();
    let mut near = vec![false; words.len()];
    for (i, w) in words.iter().enumerate() {
        if w.to_ascii_lowercase().starts_with("cell") {
            let end = (i + 7).min(words.len());
            for flag in &mut near[i.saturating_sub(6)..end] {
                *flag = true;
            }
        }
    }
    let selected: Vec<&str> = words
        .iter()
        .zip(&near)
        .filter(|(_, n)| **n)
        .map(|(w, _)| *w)
        .collect();
    find(&selected).into_iter().collect()
}

/// The one cell line that the data file name names and the text also names.
pub(crate) fn file_cell_line(file: &str, text_lines: &[usize]) -> Option<&'static CellLine> {
    let stem = Regex::new(r"(?i)\.(raw|wiff2?|mzml|mzxml|d|d\.zip)$")
        .unwrap()
        .replace(file, "");
    let re = Regex::new(r"[A-Za-z0-9]+").unwrap();
    let words: Vec<&str> = re.find_iter(&stem).map(|m| m.as_str()).collect();
    let hits: Vec<usize> = find(&words)
        .into_iter()
        .filter(|k| text_lines.contains(k))
        .collect();
    match hits.as_slice() {
        [k] => index().lines.get(*k),
        _ => None,
    }
}

/// Dictionary entry for a cell line value that is already in the table
/// (`HeLa`, `MCF7 cell`).
pub(crate) fn lookup(value: &str) -> Option<&'static CellLine> {
    let trimmed = Regex::new(r"(?i)\s+cells?$")
        .unwrap()
        .replace(value.trim(), "");
    let index = index();
    index
        .exact
        .get(trimmed.as_ref())
        .or_else(|| index.normalized.get(&normalize(&trimmed)))
        .and_then(|&k| index.lines.get(k))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_and_text_must_agree() {
        let text = "HeLa cells and A549 cells were lysed.";
        let lines = text_cell_lines(text);
        let hit = file_cell_line("20200101_A549_rep1.raw", &lines).unwrap();
        assert_eq!(hit.name, "A-549");
        assert_eq!(hit.accession, "CVCL_0023");
        // The file names a cell line that the text does not name.
        assert!(file_cell_line("K562_rep1.raw", &lines).is_none());
        // Two cell lines in one file name give no answer.
        assert!(file_cell_line("HeLa_A549_mix.raw", &lines).is_none());
    }

    #[test]
    fn existing_values_are_found() {
        assert_eq!(lookup("MCF7 cell").unwrap().name, "MCF-7");
        assert_eq!(lookup("HEK293T").unwrap().name, "HEK293T");
        assert!(lookup("liver").is_none());
    }
}

//! Cell line names in file names and project text, matched against a
//! vendored Cellosaurus subset (`templates/cell_lines.json`, written by
//! `scripts/vendor_cell_lines.py`).
//!
//! Rule (corpus precision 0.88 on even and 0.93 on odd accessions of
//! sdrf-annotated-datasets, rows of curated SDRFs with a cell line column): a
//! data file name names exactly one dictionary cell line, and the project
//! title, description or sample protocol names the same cell line within six
//! words of "cell". In file names, words are also split at letter/digit
//! boundaries (`Hela60`) and names without a digit match in any case (`HELA`);
//! the text match keeps the case. Not used: a cell line in the text only
//! (precision 0.67), or in the file name only (precision 0.68 even, 0.77 odd).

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
    /// Cellosaurus species (`Homo sapiens (Human)`).
    #[serde(default)]
    pub species: Vec<String>,
    /// Donor facts from the Cellosaurus entry, in SDRF form (see
    /// `donor_facts` in `scripts/vendor_cell_lines.py`). Agreement with
    /// curated SDRF rows of the same cell line (vendored lines only): sex 1.00
    /// (even and odd accessions), age 0.95 even / 0.96 odd, cell type 0.85
    /// even / 0.75 odd. Stem cell lines have no cell type.
    #[serde(default)]
    pub sex: Option<String>,
    #[serde(default)]
    pub age: Option<String>,
    #[serde(default)]
    pub cell_type: Option<String>,
    /// Disease of the donor: the one MONDO term that is `MONDO:equivalentTo`
    /// the NCIt/ORDO codes of the Cellosaurus DI lines (no term when the
    /// lines map to different terms or to none). Agreement with curated SDRF
    /// rows of the same cell line (available values only): same term or label
    /// variant 0.66, or a MONDO ancestor/descendant too 0.84 (305,050 / 361,366
    /// rows), all rows of a dataset 0.81 (2,939 / 3,631). Most of the rest are
    /// broader curator wording (`breast cancer`) or the disease studied in
    /// the cells (`COVID-19` for Calu-3).
    #[serde(default)]
    pub disease: Option<String>,
    #[serde(default)]
    pub disease_accession: Option<String>,
}

#[derive(Deserialize)]
struct Dictionary {
    cell_lines: Vec<CellLine>,
}

struct Index {
    lines: Vec<CellLine>,
    /// Forms without a digit, matched exactly (case and separators kept).
    exact: HashMap<String, usize>,
    /// The same forms in lowercase, for file names.
    exact_lower: HashMap<String, usize>,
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
        let mut exact_lower = HashMap::new();
        let mut normalized = HashMap::new();
        for (i, line) in dictionary.cell_lines.iter().enumerate() {
            for form in &line.forms {
                if form.chars().any(|c| c.is_ascii_digit()) {
                    normalized.insert(normalize(form), i);
                } else {
                    exact.insert(form.clone(), i);
                    exact_lower.entry(form.to_lowercase()).or_insert(i);
                }
            }
        }
        Index {
            lines: dictionary.cell_lines,
            exact,
            exact_lower,
            normalized,
        }
    })
}

/// Cell lines named by a word list: exact words, or one to three joined
/// words for forms with a digit (`HEK 293 T`).
fn find(words: &[&str], ignore_case: bool) -> BTreeSet<usize> {
    let index = index();
    let mut hits = BTreeSet::new();
    for i in 0..words.len() {
        let hit = if ignore_case {
            index.exact_lower.get(&words[i].to_lowercase())
        } else {
            index.exact.get(words[i])
        };
        if let Some(&k) = hit {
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
    find(&selected, false).into_iter().collect()
}

/// The one cell line that the data file name names and the text also names.
pub(crate) fn file_cell_line(file: &str, text_lines: &[usize]) -> Option<&'static CellLine> {
    let stem = Regex::new(r"(?i)\.(raw|wiff2?|mzml|mzxml|d|d\.zip)$")
        .unwrap()
        .replace(file, "");
    let words: Vec<&str> = Regex::new(r"[A-Za-z0-9]+")
        .unwrap()
        .find_iter(&stem)
        .map(|m| m.as_str())
        .collect();
    let parts: Vec<&str> = Regex::new(r"[A-Za-z]+|[0-9]+")
        .unwrap()
        .find_iter(&stem)
        .map(|m| m.as_str())
        .collect();
    let mut found = find(&words, true);
    found.extend(find(&parts, true));
    let hits: Vec<usize> = found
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
        // Case and letter/digit boundaries in file names.
        assert_eq!(
            file_cell_line("CL_Orbi2_Hela60_Ecoli10_Frac16.RAW", &lines)
                .unwrap()
                .name,
            "HeLa"
        );
        // The text match keeps the case.
        assert!(text_cell_lines("HELA cells").is_empty());
    }

    #[test]
    fn existing_values_are_found() {
        assert_eq!(lookup("MCF7 cell").unwrap().name, "MCF-7");
        assert_eq!(lookup("HEK293T").unwrap().name, "HEK293T");
        assert!(lookup("liver").is_none());
    }

    #[test]
    fn donor_facts_come_from_cellosaurus() {
        let hela = lookup("HeLa").unwrap();
        assert_eq!(hela.sex.as_deref(), Some("female"));
        assert_eq!(hela.age.as_deref(), Some("30Y6M"));
        // HEK293T: Cellosaurus gives the sex, but the age is "Fetus" (no SDRF form).
        let hek = lookup("HEK293T").unwrap();
        assert_eq!(hek.sex.as_deref(), Some("female"));
        assert!(hek.age.is_none());
    }

    #[test]
    fn disease_facts_are_strictly_vendored() {
        let mcf7 = lookup("MCF7").unwrap();
        assert_eq!(
            mcf7.disease.as_deref(),
            Some("invasive ductal breast carcinoma")
        );
        assert_eq!(mcf7.disease_accession.as_deref(), Some("MONDO:0004953"));
        assert!(lookup("HEK293").unwrap().disease.is_none());
    }
}

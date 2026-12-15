use anyhow::{bail, Context, Result};
use csv::ReaderBuilder;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A label/sample relationship extracted from a structured annotation file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SampleLabelClaim {
    pub sample: String,
    pub label: String,
    pub file: String,
    pub group: String,
    pub provenance: ClaimProvenance,
}

/// A row from a depositor sample table that identifies a raw file, sample,
/// experiment, or biological replicate without asserting an SDRF label.
///
/// This is intentionally source-shaped. The agent can combine these claims
/// with protocol evidence, while the compiler avoids guessing labels from a
/// column name such as `Experiment`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SampleGroupClaim {
    pub raw_file: String,
    pub sample: String,
    pub experiment: String,
    pub biological_replicate: String,
    #[serde(default)]
    pub technical_replicate: String,
    #[serde(default)]
    pub fraction_identifier: String,
    pub provenance: ClaimProvenance,
}

#[derive(Debug, Clone, Default)]
pub struct SampleGroupInformationParser;

impl SampleGroupInformationParser {
    pub fn parse(&self, source: impl Into<String>, text: &str) -> Result<Vec<SampleGroupClaim>> {
        let source = source.into();
        let mut lines = text.lines();
        let header_line = lines
            .next()
            .context("sample group information is missing a header")?;
        let headers: Vec<_> = parse_tsv_line(header_line)
            .into_iter()
            .map(|field| normalize_header(&field))
            .collect();
        let raw_file = find_header(&headers, &["raw file", "rawfile", "file", "data file"])
            .context("raw file column is missing")?;
        let sample = find_header(&headers, &["sample", "sample name", "sample id"]);
        let experiment = find_header(&headers, &["experiment", "experiment name", "condition"]);
        let biological_replicate = find_header(
            &headers,
            &[
                "biological replicates",
                "biological replicate",
                "bioreplicate",
                "biological replicate number",
            ],
        );
        let technical_replicate = find_header(
            &headers,
            &[
                "technical replicate",
                "technical replicates",
                "technical replicate number",
            ],
        );
        let fraction_identifier = find_header(
            &headers,
            &[
                "fraction identifier",
                "fraction",
                "fraction number",
                "fraction id",
            ],
        );
        let mut claims = Vec::new();
        for (offset, line) in lines.enumerate() {
            let line_number = offset + 2;
            if line.trim().is_empty() {
                continue;
            }
            let fields = parse_tsv_line(line);
            let get = |column: Option<usize>| {
                column
                    .and_then(|index| fields.get(index).map(String::as_str))
                    .unwrap_or("")
                    .trim()
            };
            let raw_file_value = get(Some(raw_file));
            if raw_file_value.is_empty() {
                bail!("line {line_number} has an incomplete raw file mapping");
            }
            let sample_value = get(sample);
            let experiment_value = get(experiment);
            let biological_replicate_value = get(biological_replicate);
            let technical_replicate_value = get(technical_replicate);
            let fraction_identifier_value = get(fraction_identifier);
            if sample_value.is_empty()
                && experiment_value.is_empty()
                && biological_replicate_value.is_empty()
                && technical_replicate_value.is_empty()
                && fraction_identifier_value.is_empty()
            {
                bail!("line {line_number} has no sample/group information");
            }
            claims.push(SampleGroupClaim {
                raw_file: raw_file_value.to_owned(),
                sample: sample_value.to_owned(),
                experiment: experiment_value.to_owned(),
                biological_replicate: biological_replicate_value.to_owned(),
                technical_replicate: technical_replicate_value.to_owned(),
                fraction_identifier: fraction_identifier_value.to_owned(),
                provenance: ClaimProvenance {
                    source: source.clone(),
                    line: line_number,
                    text: line.to_owned(),
                },
            });
        }
        Ok(claims)
    }
}

fn parse_tsv_line(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '"' if quoted && chars.peek() == Some(&'"') => {
                field.push('"');
                chars.next();
            }
            '"' => quoted = !quoted,
            '\t' if !quoted => {
                fields.push(field.trim().to_owned());
                field.clear();
            }
            _ => field.push(ch),
        }
    }
    fields.push(field.trim().to_owned());
    fields
}

fn normalize_header(value: &str) -> String {
    value
        .trim()
        .to_ascii_lowercase()
        .replace(['_', '-'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn find_header(headers: &[String], aliases: &[&str]) -> Option<usize> {
    headers.iter().position(|header| {
        aliases
            .iter()
            .any(|alias| *header == normalize_header(alias))
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimProvenance {
    pub source: String,
    pub line: usize,
    pub text: String,
}

#[derive(Debug, Clone, Default)]
pub struct SampleInformationParser {
    sample_column: String,
    label_column: String,
    file_column: String,
    group_column: String,
}

impl SampleInformationParser {
    pub fn new(sample_column: impl Into<String>, label_column: impl Into<String>) -> Self {
        Self {
            sample_column: sample_column.into(),
            label_column: label_column.into(),
            file_column: "file".into(),
            group_column: "group".into(),
        }
    }

    pub fn with_file_column(mut self, column: impl Into<String>) -> Self {
        self.file_column = column.into();
        self
    }

    pub fn with_group_column(mut self, column: impl Into<String>) -> Self {
        self.group_column = column.into();
        self
    }

    pub fn parse(&self, source: impl Into<String>, text: &str) -> Result<Vec<SampleLabelClaim>> {
        let source = source.into();
        let mut lines = text.lines();
        let header_line = lines
            .next()
            .context("sample information is missing a header")?;
        let headers: Vec<_> = parse_tsv_line(header_line)
            .into_iter()
            .map(|field| field.trim().to_ascii_lowercase())
            .collect();
        let index = |name: &str| {
            let name = name.to_ascii_lowercase();
            headers.iter().position(|header| *header == name)
        };
        let sample = index(&self.sample_column).context("sample column is missing")?;
        let label = index(&self.label_column).context("label column is missing")?;
        let file = index(&self.file_column).context("file column is missing")?;
        let group = index(&self.group_column).context("group column is missing")?;
        let mut claims = Vec::new();
        for (offset, line) in lines.enumerate() {
            let line_number = offset + 2;
            if line.trim().is_empty() {
                continue;
            }
            let fields = parse_tsv_line(line);
            let get = |column: usize| fields.get(column).map(String::as_str).unwrap_or("").trim();
            let sample_value = get(sample);
            let label_value = get(label);
            let file_value = get(file);
            let group_value = get(group);
            if sample_value.is_empty()
                || label_value.is_empty()
                || file_value.is_empty()
                || group_value.is_empty()
            {
                bail!("line {line_number} has an incomplete sample/file/group mapping");
            }
            claims.push(SampleLabelClaim {
                sample: sample_value.to_owned(),
                label: label_value.to_owned(),
                file: file_value.to_owned(),
                group: group_value.to_owned(),
                provenance: ClaimProvenance {
                    source: source.clone(),
                    line: line_number,
                    text: line.to_owned(),
                },
            });
        }
        Ok(claims)
    }

    /// Resolve a claim only when the requested sample, file, and group all match exactly.
    pub fn resolve<'a>(
        &self,
        claims: &'a [SampleLabelClaim],
        sample: &str,
        file: &str,
        group: &str,
    ) -> Option<&'a SampleLabelClaim> {
        claims
            .iter()
            .find(|claim| claim.sample == sample && claim.file == file && claim.group == group)
    }
}

fn normalize_delimited_text(source: &str, text: &str) -> Result<String> {
    let delimiter = if source.to_ascii_lowercase().ends_with(".csv") {
        b','
    } else {
        b'\t'
    };
    if delimiter == b'\t' {
        return Ok(text.to_string());
    }
    let mut reader = ReaderBuilder::new()
        .has_headers(false)
        .delimiter(delimiter)
        .from_reader(text.as_bytes());
    let mut normalized = String::new();
    for record in reader.records() {
        let record = record.context("invalid sample information CSV row")?;
        normalized.push_str(
            &record
                .iter()
                .map(|field| field.replace('\t', " "))
                .collect::<Vec<_>>()
                .join("\t"),
        );
        normalized.push('\n');
    }
    Ok(normalized)
}

pub fn parse_sample_information(
    source: impl Into<String>,
    text: &str,
) -> Result<Vec<SampleLabelClaim>> {
    let source = source.into();
    let normalized = normalize_delimited_text(&source, text)?;
    SampleInformationParser::new("sample", "label").parse(source, &normalized)
}

/// Parse a deposited sample/group table with common PRIDE column aliases.
pub fn parse_sample_group_information(
    source: impl Into<String>,
    text: &str,
) -> Result<Vec<SampleGroupClaim>> {
    let source = source.into();
    let normalized = normalize_delimited_text(&source, text)?;
    SampleGroupInformationParser.parse(source, &normalized)
}

/// Build an exact lookup, rejecting duplicate mappings instead of choosing one implicitly.
pub fn index_sample_label_claims(
    claims: &[SampleLabelClaim],
) -> Result<BTreeMap<(String, String, String), SampleLabelClaim>> {
    let mut index = BTreeMap::new();
    for claim in claims {
        let key = (
            claim.sample.clone(),
            claim.file.clone(),
            claim.group.clone(),
        );
        if index.insert(key, claim.clone()).is_some() {
            bail!("duplicate sample/file/group mapping");
        }
    }
    Ok(index)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_sample_information_reaches_typed_parser() {
        let claims = parse_sample_information(
            "Sample_Information.csv",
            "Sample,Label,File,Group\nS1,light,sample_1.raw,E1\n",
        )
        .unwrap();
        assert_eq!(claims[0].sample, "S1");
        assert_eq!(claims[0].label, "light");
        assert_eq!(claims[0].file, "sample_1.raw");
    }
    #[test]
    fn parses_typed_claims_with_line_provenance() {
        let claims = parse_sample_information(
            "samples.txt",
            "Sample\tLabel\tfile\tgroup\nSample 1\tTMT126\ta.raw\tcontrol\n",
        )
        .unwrap();
        assert_eq!(claims[0].sample, "Sample 1");
        assert_eq!(claims[0].provenance.line, 2);
        assert_eq!(claims[0].provenance.source, "samples.txt");
    }

    #[test]
    fn exact_sample_file_group_matching_fails_closed() {
        let claims = parse_sample_information(
            "x",
            "Sample\tLabel\tfile\tgroup\nSample 1\tL1\ta.raw\tG1\nSample 10\tL10\tb.raw\tG10\n",
        )
        .unwrap();
        let parser = SampleInformationParser::new("Sample", "Label");
        assert_eq!(
            parser
                .resolve(&claims, "Sample 1", "a.raw", "G1")
                .unwrap()
                .label,
            "L1"
        );
        assert!(parser
            .resolve(&claims, "Sample 1", "b.raw", "G10")
            .is_none());
    }

    #[test]
    fn missing_mapping_and_duplicate_mapping_are_rejected() {
        assert!(
            parse_sample_information("x", "Sample\tLabel\tfile\tgroup\nSample 1\tL1\t\tG1\n")
                .is_err()
        );
        let claims = parse_sample_information(
            "x",
            "Sample\tLabel\tfile\tgroup\nSample 1\tL1\ta\tg\nSample 1\tL2\ta\tg\n",
        )
        .unwrap();
        assert!(index_sample_label_claims(&claims).is_err());
    }

    #[test]
    fn parses_raw_file_experiment_and_biological_replicate_tables() {
        let claims = parse_sample_group_information(
            "Sample_Information.txt",
            "Raw File\tExperiment\tBiological Replicates\nrun_01.raw\tMono-culture Sample 1\t3\n",
        )
        .unwrap();
        assert_eq!(claims.len(), 1);
        assert_eq!(claims[0].raw_file, "run_01.raw");
        assert_eq!(claims[0].experiment, "Mono-culture Sample 1");
        assert_eq!(claims[0].biological_replicate, "3");
        assert!(claims[0].technical_replicate.is_empty());
        assert!(claims[0].fraction_identifier.is_empty());
        assert_eq!(claims[0].provenance.line, 2);
    }

    #[test]
    fn parses_optional_structural_replicate_columns() {
        let claims = parse_sample_group_information(
            "x",
            "Raw File\tSample\tTechnical Replicate\tFraction Number\nrun.raw\tS1\t2\t7\n",
        )
        .unwrap();
        assert_eq!(claims[0].technical_replicate, "2");
        assert_eq!(claims[0].fraction_identifier, "7");
    }

    #[test]
    fn rejects_group_tables_without_any_group_column() {
        assert!(
            parse_sample_group_information("x", "Raw File\tInstrument\nrun.raw\tQ Exactive\n",)
                .is_err()
        );
    }
}

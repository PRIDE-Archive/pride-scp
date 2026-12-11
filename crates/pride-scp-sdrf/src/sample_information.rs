use anyhow::{bail, Context, Result};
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
        let headers: Vec<_> = header_line.split('\t').map(str::trim).collect();
        let index = |name: &str| headers.iter().position(|header| *header == name);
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
            let fields: Vec<_> = line.split('\t').map(str::trim).collect();
            let get = |column: usize| fields.get(column).copied().unwrap_or("").trim();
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

/// Parse a tab-separated sample-information document using conventional column names.
pub fn parse_sample_information(
    source: impl Into<String>,
    text: &str,
) -> Result<Vec<SampleLabelClaim>> {
    SampleInformationParser::new("Sample", "Label").parse(source, text)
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
}

use anyhow::{bail, Context, Result};
use ring::digest::{digest, SHA256};
use serde::Serialize;
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone)]
pub struct SdrfReleaseGateOptions {
    pub sdrf_dir: PathBuf,
    pub accessions: Vec<String>,
    pub accessions_file: Option<PathBuf>,
    pub validator_main: PathBuf,
    pub validator_016: PathBuf,
    pub template: String,
    pub output_dir: PathBuf,
    pub semantic_audit: Option<PathBuf>,
    pub archive: Option<PathBuf>,
    pub force: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SdrfReleaseGateSummary {
    pub gate_version: String,
    pub sdrf_dir: String,
    pub accessions_requested: usize,
    pub accessions_found: usize,
    pub files_missing: usize,
    pub duplicate_files: usize,
    pub validator_main_pass: usize,
    pub validator_main_fail: usize,
    pub validator_016_pass: usize,
    pub validator_016_fail: usize,
    pub validator_main: String,
    pub validator_016: String,
    pub template: String,
    pub semantic_audit_copied: bool,
    pub manifest_path: String,
    pub validation_summary_path: String,
    pub package_dir: String,
    pub archive_path: Option<String>,
    pub ready: bool,
}

#[derive(Debug, Clone, Serialize)]
struct ManifestRow {
    accession: String,
    file: String,
    rows: usize,
    bytes: usize,
    sha256: String,
}

#[derive(Debug, Clone, Serialize)]
struct ValidationRow {
    validator: String,
    accession: String,
    status: String,
    exit_code: Option<i32>,
    errors: usize,
    report: String,
}

pub fn run_sdrf_release_gate(options: &SdrfReleaseGateOptions) -> Result<SdrfReleaseGateSummary> {
    let accessions = requested_accessions(options)?;
    let files = index_sdrfs(&options.sdrf_dir)?;
    if options.output_dir.exists() {
        let nonempty = fs::read_dir(&options.output_dir)?
            .next()
            .transpose()?
            .is_some();
        if nonempty && !options.force {
            bail!(
                "release package directory is not empty: {} (use --force to replace it)",
                options.output_dir.display()
            );
        }
        if options.force {
            fs::remove_dir_all(&options.output_dir)?;
        }
    }
    let package_sdrf_dir = options.output_dir.join("sdrf");
    let validation_dir = options.output_dir.join("validation");
    let audit_dir = options.output_dir.join("audit");
    fs::create_dir_all(&package_sdrf_dir)?;
    fs::create_dir_all(validation_dir.join("main"))?;
    fs::create_dir_all(validation_dir.join("0.1.6"))?;
    fs::create_dir_all(&audit_dir)?;

    let mut manifest = Vec::new();
    let mut validation = Vec::new();
    let mut missing = 0usize;
    let mut duplicates = 0usize;
    let mut main_pass = 0usize;
    let mut main_fail = 0usize;
    let mut old_pass = 0usize;
    let mut old_fail = 0usize;

    for accession in &accessions {
        let candidates = files.get(accession).cloned().unwrap_or_default();
        if candidates.is_empty() {
            missing += 1;
            continue;
        }
        if candidates.len() > 1 {
            duplicates += 1;
            continue;
        }
        let source = &candidates[0];
        let bytes = fs::read(source)
            .with_context(|| format!("read SDRF for {accession}: {}", source.display()))?;
        if bytes.is_empty() {
            missing += 1;
            continue;
        }
        let destination = package_sdrf_dir.join(format!("{accession}.sdrf.tsv"));
        fs::write(&destination, &bytes)?;
        manifest.push(ManifestRow {
            accession: accession.clone(),
            file: destination
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default()
                .to_string(),
            rows: count_rows(&bytes),
            bytes: bytes.len(),
            sha256: sha256_hex(&bytes),
        });

        let main = run_validator(
            &options.validator_main,
            &options.template,
            &destination,
            &validation_dir.join("main"),
            accession,
            "main",
        )?;
        if main.status == "PASS" {
            main_pass += 1;
        } else {
            main_fail += 1;
        }
        validation.push(main);

        let old = run_validator(
            &options.validator_016,
            &options.template,
            &destination,
            &validation_dir.join("0.1.6"),
            accession,
            "0.1.6",
        )?;
        if old.status == "PASS" {
            old_pass += 1;
        } else {
            old_fail += 1;
        }
        validation.push(old);
    }

    let manifest_path = options.output_dir.join("MANIFEST.tsv");
    write_manifest(&manifest_path, &manifest)?;
    let validation_summary_path = validation_dir.join("validation_summary.tsv");
    write_validation_summary(&validation_summary_path, &validation)?;

    let semantic_audit_copied = if let Some(source) = &options.semantic_audit {
        let destination = audit_dir.join(
            source
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("scientific_agent_results.tsv"),
        );
        fs::copy(source, destination)?;
        true
    } else {
        false
    };

    let ready = missing == 0
        && duplicates == 0
        && manifest.len() == accessions.len()
        && main_fail == 0
        && old_fail == 0;
    let readme = options.output_dir.join("README.validation.txt");
    fs::write(
        &readme,
        format!(
            "SDRF release gate\n\naccessions_requested={}\naccessions_found={}\nmissing={}\nduplicates={}\nmain_pass={}\nmain_fail={}\n0.1.6_pass={}\n0.1.6_fail={}\ntemplate={}\nready={}\nsemantic_audit_copied={}\n",
            accessions.len(),
            manifest.len(),
            missing,
            duplicates,
            main_pass,
            main_fail,
            old_pass,
            old_fail,
            options.template,
            ready,
            semantic_audit_copied,
        ),
    )?;

    let archive_path = options
        .archive
        .as_ref()
        .map(|archive| archive.display().to_string());
    let summary = SdrfReleaseGateSummary {
        gate_version: "pride-scp-sdrf-release-gate-v0.1".to_string(),
        sdrf_dir: options.sdrf_dir.display().to_string(),
        accessions_requested: accessions.len(),
        accessions_found: manifest.len(),
        files_missing: missing,
        duplicate_files: duplicates,
        validator_main_pass: main_pass,
        validator_main_fail: main_fail,
        validator_016_pass: old_pass,
        validator_016_fail: old_fail,
        validator_main: options.validator_main.display().to_string(),
        validator_016: options.validator_016.display().to_string(),
        template: options.template.clone(),
        semantic_audit_copied,
        manifest_path: manifest_path.display().to_string(),
        validation_summary_path: validation_summary_path.display().to_string(),
        package_dir: options.output_dir.display().to_string(),
        archive_path,
        ready,
    };
    fs::write(
        options.output_dir.join("release_gate_summary.json"),
        serde_json::to_vec_pretty(&summary)?,
    )?;
    if let Some(archive) = &options.archive {
        if archive.starts_with(&options.output_dir) {
            bail!("archive must be outside the package directory to avoid self-inclusion");
        }
        if let Some(parent) = archive.parent() {
            fs::create_dir_all(parent)?;
        }
        let status = Command::new("tar")
            .args([
                "-czf",
                &archive.display().to_string(),
                "-C",
                &options.output_dir.display().to_string(),
                ".",
            ])
            .status()
            .context("execute tar for SDRF release package")?;
        if !status.success() {
            bail!("tar failed while creating {}", archive.display());
        }
    }
    if !ready {
        bail!(
            "SDRF release gate failed; see {}",
            validation_summary_path.display()
        );
    }
    Ok(summary)
}

fn requested_accessions(options: &SdrfReleaseGateOptions) -> Result<Vec<String>> {
    let mut accessions = options.accessions.clone();
    if let Some(path) = &options.accessions_file {
        accessions.extend(
            fs::read_to_string(path)
                .with_context(|| format!("read accession list {}", path.display()))?
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty() && !line.starts_with('#'))
                .map(str::to_string),
        );
    }
    accessions.sort();
    accessions.dedup();
    if accessions.is_empty() {
        accessions = index_sdrfs(&options.sdrf_dir)?.into_keys().collect();
    }
    if accessions.is_empty() {
        bail!(
            "no accessions or SDRF files found under {}",
            options.sdrf_dir.display()
        );
    }
    Ok(accessions)
}

fn index_sdrfs(root: &Path) -> Result<BTreeMap<String, Vec<PathBuf>>> {
    let mut index = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(path) = stack.pop() {
        let metadata = fs::metadata(&path)
            .with_context(|| format!("inspect SDRF input path {}", path.display()))?;
        if metadata.is_dir() {
            for entry in fs::read_dir(&path)? {
                stack.push(entry?.path());
            }
        } else if path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.ends_with(".sdrf.tsv"))
        {
            let accession = path
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.strip_suffix(".sdrf.tsv"))
                .unwrap_or_default()
                .to_string();
            index.entry(accession).or_insert_with(Vec::new).push(path);
        }
    }
    Ok(index)
}

fn run_validator(
    validator: &Path,
    template: &str,
    sdrf: &Path,
    report_dir: &Path,
    accession: &str,
    validator_name: &str,
) -> Result<ValidationRow> {
    let output = Command::new(validator)
        .args([
            "validate-sdrf",
            "--sdrf_file",
            &sdrf.display().to_string(),
            "--template",
            template,
            "--skip-ontology",
        ])
        .output()
        .with_context(|| format!("execute validator {}", validator.display()))?;
    let report_path = report_dir.join(format!("{accession}.txt"));
    let mut report = fs::File::create(&report_path)?;
    report.write_all(&output.stdout)?;
    report.write_all(&output.stderr)?;
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let errors = combined
        .lines()
        .filter(|line| line.trim_start().starts_with("ERROR") || line.contains("ERROR:"))
        .count();
    let status = if output.status.success() && errors == 0 {
        "PASS"
    } else {
        "FAIL"
    };
    Ok(ValidationRow {
        validator: validator_name.to_string(),
        accession: accession.to_string(),
        status: status.to_string(),
        exit_code: output.status.code(),
        errors,
        report: report_path.display().to_string(),
    })
}

fn write_manifest(path: &Path, rows: &[ManifestRow]) -> Result<()> {
    let mut out = String::from("accession\tfile\trows\tbytes\tsha256\n");
    for row in rows {
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\n",
            row.accession, row.file, row.rows, row.bytes, row.sha256
        ));
    }
    fs::write(path, out)?;
    Ok(())
}

fn write_validation_summary(path: &Path, rows: &[ValidationRow]) -> Result<()> {
    let mut out = String::from("validator\taccession\tstatus\texit_code\terrors\treport\n");
    for row in rows {
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{}\n",
            row.validator,
            row.accession,
            row.status,
            row.exit_code
                .map(|code| code.to_string())
                .unwrap_or_default(),
            row.errors,
            row.report
        ));
    }
    fs::write(path, out)?;
    Ok(())
}

fn count_rows(bytes: &[u8]) -> usize {
    bytes
        .split(|byte| *byte == b'\n')
        .skip(1)
        .filter(|line| !line.is_empty() && *line != b"\r")
        .count()
}

fn sha256_hex(bytes: &[u8]) -> String {
    digest(&SHA256, bytes)
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{count_rows, run_sdrf_release_gate, sha256_hex, SdrfReleaseGateOptions};
    use std::fs;
    use std::path::PathBuf;

    #[cfg(unix)]
    fn executable(path: &PathBuf, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        fs::write(path, body).unwrap();
        let mut permissions = fs::metadata(path).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(path, permissions).unwrap();
    }

    #[test]
    fn manifest_helpers_are_deterministic() {
        assert_eq!(count_rows(b"a\tb\n1\t2\n3\t4\n"), 2);
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[cfg(unix)]
    #[test]
    fn release_gate_requires_both_validators_and_writes_manifest() {
        let root =
            std::env::temp_dir().join(format!("pride-scp-release-gate-{}", std::process::id()));
        let input = root.join("input");
        let output = root.join("package");
        fs::create_dir_all(&input).unwrap();
        fs::write(
            input.join("PXDTEST.sdrf.tsv"),
            "source name\tcharacteristics[organism]\nrun.raw\tHomo sapiens\n",
        )
        .unwrap();
        let validator_main = root.join("validator-main.sh");
        let validator_016 = root.join("validator-016.sh");
        executable(&validator_main, "#!/bin/sh\nexit 0\n");
        executable(&validator_016, "#!/bin/sh\nexit 0\n");

        let summary = run_sdrf_release_gate(&SdrfReleaseGateOptions {
            sdrf_dir: input,
            accessions: vec!["PXDTEST".to_string()],
            accessions_file: None,
            validator_main,
            validator_016,
            template: "ms-proteomics".to_string(),
            output_dir: output.clone(),
            semantic_audit: None,
            archive: None,
            force: false,
        })
        .unwrap();
        assert!(summary.ready);
        assert_eq!(summary.validator_main_pass, 1);
        assert_eq!(summary.validator_016_pass, 1);
        assert!(output.join("MANIFEST.tsv").is_file());
        assert!(output.join("validation/validation_summary.tsv").is_file());
        assert!(output.join("sdrf/PXDTEST.sdrf.tsv").is_file());
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn validator_error_diagnostic_blocks_release_even_with_zero_exit() {
        let root = std::env::temp_dir().join(format!(
            "pride-scp-release-gate-error-{}",
            std::process::id()
        ));
        let input = root.join("input");
        let output = root.join("package");
        fs::create_dir_all(&input).unwrap();
        fs::write(
            input.join("PXDTEST.sdrf.tsv"),
            "source name\tcharacteristics[organism]\nrun.raw\tHomo sapiens\n",
        )
        .unwrap();
        let validator_ok = root.join("validator-ok.sh");
        let validator_error = root.join("validator-error.sh");
        executable(&validator_ok, "#!/bin/sh\nexit 0\n");
        executable(
            &validator_error,
            "#!/bin/sh\necho 'ERROR: invalid test'\nexit 0\n",
        );

        let result = run_sdrf_release_gate(&SdrfReleaseGateOptions {
            sdrf_dir: input,
            accessions: vec!["PXDTEST".to_string()],
            accessions_file: None,
            validator_main: validator_ok,
            validator_016: validator_error,
            template: "ms-proteomics".to_string(),
            output_dir: output,
            semantic_audit: None,
            archive: None,
            force: false,
        });
        assert!(result.is_err());
        let _ = fs::remove_dir_all(root);
    }
}

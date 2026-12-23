//! Detect the SDRF template set (technology, sample and experiment layers) of a
//! dataset from its PRIDE project record and repository file names.
//!
//! Each selected template carries the signal that selected it. A layer without
//! a clear signal is left out and recorded as uncertain, so the column set
//! falls back to the `ms-proteomics` columns instead of a guess.
//!
//! The rules were tuned on the even-numbered accessions of
//! bigbio/sdrf-annotated-datasets and checked on the odd-numbered accessions
//! with `tools/evaluate_template_detection.py`.

use crate::templates;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy)]
pub struct TemplateDetectionInput<'a> {
    pub project: &'a Value,
    pub file_names: &'a [String],
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TemplateEvidence {
    pub template: String,
    pub layer: String,
    pub signal: String,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TemplateDetection {
    pub templates: Vec<String>,
    pub evidence: Vec<TemplateEvidence>,
    pub uncertain: Vec<String>,
}

/// File names from a PRIDE files record, without SDRF files, which can be
/// copies of a curated reference.
pub fn detection_file_strings(files: &Value) -> Vec<String> {
    files
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| f.get("fileName").and_then(Value::as_str))
        .filter(|n| !n.to_ascii_lowercase().contains("sdrf"))
        .map(str::to_string)
        .collect()
}

/// Genus -> sample layer, for the organisms most often seen in PRIDE.
/// Microbes, fungi, protists and viruses have no sample-layer template.
const VERTEBRATE_GENERA: &str =
    "mus rattus bos sus gallus danio equus xenopus canis ovis oryctolagus \
macaca cricetulus capra naja cercopithecus bothrops mesocricetus oncorhynchus salmo felis ursus \
chlorocebus cavia cervus pan camelus labeo pongo gadus bubalus anas crotalus anser sarcophilus \
taeniopygia sparus panthera meleagris tenualosa mouse rat papio callithrix heterocephalus \
monodelphis ornithorhynchus coturnix columba oryzias cyprinus ictalurus lates dicentrarchus \
scophthalmus salvelinus takifugu carassius ambystoma struthio vicugna lama mustela rousettus \
myotis tupaia microcebus octodon peromyscus phodopus spermophilus marmota dasypus loxodonta \
tursiops physeter orcinus gorilla saimiri aotus nomascus ctenopharyngodon oreochromis \
epinephelus larimichthys silurus pelodiscus alligator anolis python micrurus dendroaspis \
bungarus vipera agkistrodon echis daboia trimeresurus protobothrops lachesis notechis \
oxyuranus pseudechis acanthophis hydrophis ophiophagus dromaius";
const INVERTEBRATE_GENERA: &str =
    "drosophila caenorhabditis apis bombyx aedes acyrthosiphon anopheles \
crassostrea conus fasciola schistosoma mytilus ixodes haemonchus nematostella gammarus spodoptera \
diaphorina orbicella galleria daphnia amphibalanus rhipicephalus rhodnius echinococcus tribolium \
manduca helicoverpa bombus culex glossina brugia ascaris trichinella strongyloides octopus sepia \
aplysia lymnaea biomphalaria haliotis pinctada ruditapes penaeus litopenaeus artemia hydra \
schmidtea ciona strongylocentrotus acropora pocillopora stylophora tetranychus varroa folsomia \
eisenia lumbricus procambarus eriocheir scylla portunus mizuhopecten chlamys dermatophagoides \
toxocara onchocerca necator ancylostoma teladorsagia ostertagia trichuris globodera meloidogyne \
heterodera pristionchus macrobrachium cherax homarus limulus apostichopus stichopus branchiostoma \
tityus centruroides androctonus leiurus loxosceles latrodectus phoneutria";
const PLANT_GENERA: &str =
    "arabidopsis oryza triticum nicotiana solanum zea glycine hordeum brassica \
vitis physcomitrella physcomitrium pisum medicago cicer arachis citrus populus gossypium pinus \
saccharum capsicum quercus marchantia eucalyptus coffea malus camellia beta ricinus olea petunia \
cucumis sorghum lupinus picea prunus avena phaseolus vigna lotus cucurbita helianthus lactuca \
daucus spinacia manihot musa ananas cocos elaeis theobroma hevea jatropha fragaria pyrus actinidia \
carica mangifera secale setaria panicum brachypodium lolium festuca sesamum linum cannabis humulus \
papaver catharanthus artemisia ginkgo selaginella ceratopteris salix betula fagus castanea juglans \
persea vaccinium rubus rosa chrysanthemum dendrobium phalaenopsis mesembryanthemum thellungiella \
eutrema camelina raphanus chenopodium amaranthus fagopyrum ipomoea nelumbo sphagnum abies larix \
cryptomeria";

fn genus_layers() -> &'static HashMap<&'static str, &'static str> {
    static MAP: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    MAP.get_or_init(|| {
        let mut map = HashMap::new();
        for (layer, genera) in [
            ("vertebrates", VERTEBRATE_GENERA),
            ("invertebrates", INVERTEBRATE_GENERA),
            ("plants", PLANT_GENERA),
        ] {
            for genus in genera.split_whitespace() {
                map.insert(genus, layer);
            }
        }
        map
    })
}

/// (name, accession) of each item of a CV-term list in the project record.
fn cv_terms(project: &Value, key: &str) -> Vec<(String, String)> {
    project
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|item| {
            let field = |k: &str| {
                item.get(k)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .to_ascii_lowercase()
            };
            (field("name"), field("accession"))
        })
        .collect()
}

fn field_text(project: &Value, key: &str) -> String {
    match project.get(key) {
        Some(Value::String(s)) => s.to_ascii_lowercase(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" ")
            .to_ascii_lowercase(),
        _ => String::new(),
    }
}

/// Sample layers from the project organisms.
///
/// A project can legitimately contain rows from more than one organism
/// family. Keep every known sample layer in that case so the projected column
/// set is the union required by all row-level templates. Unknown organisms do
/// not contribute a guessed sample layer.
fn sample_layers(project: &Value) -> Vec<(&'static str, String)> {
    let organisms = cv_terms(project, "organisms");
    let mut layers = BTreeSet::new();
    let mut signals = HashMap::<&'static str, Vec<String>>::new();
    for (name, accession) in &organisms {
        let layer = if accession.ends_with(":9606")
            || name.starts_with("homo sapiens")
            || name == "human"
        {
            Some("human")
        } else {
            name.split_whitespace()
                .next()
                .and_then(|genus| genus_layers().get(genus).copied())
        };
        if let Some(layer) = layer {
            layers.insert(layer);
            signals.entry(layer).or_default().push(name.clone());
        }
    }
    layers
        .into_iter()
        .map(|layer| {
            let names = signals.remove(layer).unwrap_or_default();
            (layer, format!("organism layer of {:?}", names))
        })
        .collect()
}

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("static detection pattern")
}

pub fn detect_templates(input: &TemplateDetectionInput) -> TemplateDetection {
    let project = input.project;
    let title = field_text(project, "title");
    let keywords = format!(
        "{} {}",
        field_text(project, "keywords"),
        field_text(project, "projectTags")
    );
    let description = field_text(project, "projectDescription");
    let sample_protocol = field_text(project, "sampleProcessingProtocol");
    let data_protocol = field_text(project, "dataProcessingProtocol");
    let all = [
        title.as_str(),
        keywords.as_str(),
        description.as_str(),
        sample_protocol.as_str(),
        data_protocol.as_str(),
    ]
    .join(" ");
    let organisms = cv_terms(project, "organisms")
        .into_iter()
        .map(|(name, _)| name)
        .collect::<Vec<_>>()
        .join(" ");
    let files = input
        .file_names
        .iter()
        .map(|n| n.to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join(" ");

    let mut templates = Vec::new();
    let mut evidence = Vec::new();
    let mut uncertain = Vec::new();
    let mut add = |name: &str, layer: &str, signal: String, source: &str| {
        if !templates.iter().any(|t| t == name) {
            templates.push(name.to_string());
            evidence.push(TemplateEvidence {
                template: name.into(),
                layer: layer.into(),
                signal,
                source: source.into(),
            });
        }
    };
    let found = |pattern: &str, text: &str| re(pattern).find(text).map(|m| m.as_str().to_string());

    // Technology: PRIDE datasets are mass spectrometry proteomics unless an
    // affinity platform is named.
    if let Some(m) = found(r"\bolink\b|somascan|proximity extension assay", &all) {
        add(
            "affinity-proteomics",
            "technology",
            format!("text '{m}'"),
            "project text",
        );
    } else {
        add(
            "ms-proteomics",
            "technology",
            "PRIDE proteomics project".into(),
            "project",
        );
    }

    let samples = sample_layers(project);
    let human = samples.iter().any(|(layer, _)| *layer == "human");
    if samples.is_empty() {
        uncertain.push("sample".to_string());
    } else {
        for (layer, signal) in samples {
            add(layer, "sample", signal, "project.organisms");
        }
    }

    // Single-cell has high recall on purpose: a single-cell dataset sent to the
    // bulk column set loses its single-cell columns. Cell culture and tissue
    // dissociation phrases ("single cell suspension", "single cells were
    // grown", "single cell clones") do not name a single-cell experiment,
    // unless the same sentence names per-cell handling ("individually",
    // "separate wells", "each cell").
    let culture = re(
        r"single[- ]cells?[\s-]+(?:suspensions?|were (?:grown|cultured|seeded|plated|expanded|embedded|resuspended|obtained|generated)|derived|clones?|colon(?:y|ies)|cloning)|(?:into|to obtain|to generate|to produce|yield(?:ing)?) (?:a )?single[- ]cells?(?: suspension)?\b",
    );
    let per_cell = re(
        r"individual|separate|each cell|per well|one cell|isolated single|single[- ]cell proteom",
    );
    let sentence_end = re(r"[.;]\s+");
    let all_sc = sentence_end
        .split(&all)
        .map(|s| {
            if per_cell.is_match(s) {
                s.into()
            } else {
                culture.replace_all(s, " ")
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    if let Some(m) = found(
        r"single-cell|single cell|sc proteomics|single muscle fiber|single fiber|single blastomere|single oocyte|laser capture microdissection|laser microdissection|tims tof scp",
        &all_sc,
    )
    .or_else(|| found(r"single-cell|single_cell|singlecell", &files))
    {
        add("single-cell", "experiment", format!("text '{m}'"), "project text or file names");
    }
    if let Some(m) = found(
        r"data[- ]independent acquisition|\bswath\b|\bdia\b|dia-pasef|diapasef",
        &all,
    )
    .or_else(|| found(r"(^|[_\-. ])dia([_\-. ]|$)", &files))
    {
        add(
            "dia-acquisition",
            "experiment",
            format!("'{}'", m.trim()),
            "project text or file names",
        );
    }
    if let Some(m) = found(
        r"cross-?link(ing|ed|er)? mass spectrometry|\bxl-?ms\b|\bcl-?ms\b|dsso|\bbs3\b|\bdss\b|crosslinker|cross-linker|chemical cross-?linking|\bdsbu\b|phoda|\bdhsd\b",
        &all,
    ) {
        add(
            "crosslinking",
            "experiment",
            format!("text '{m}'"),
            "project text",
        );
    }
    if let Some(m) = found(
        r"immunopeptidom|mhc[- ](class|ligand|peptide|i\b)|hla[- ](class|ligand|peptide|i\b)|hla peptidome|ligandome",
        &all,
    ) {
        add(
            "immunopeptidomics",
            "experiment",
            format!("text '{m}'"),
            "project text",
        );
    }
    if let Some(m) = found(
        r"cell lines?\b|cell-lines?\b|\bhela\b|\bhek ?293|\bmcf-?7\b|\bjurkat\b|\bhepg2\b|\bu2os\b|\ba549\b|\bk562\b|\bhct ?116\b|\bthp-1\b",
        &format!("{sample_protocol} {description} {title}"),
    ) {
        add(
            "cell-lines",
            "experiment",
            format!("text '{m}'"),
            "project title, description or sample protocol",
        );
    }
    let community = format!("{all} {organisms}");
    if let Some(m) = found(
        r"metaproteom|metagenom|microbiome|microbiota|microbial communit",
        &community,
    )
    .or_else(|| found(r"environmental sample|metagenome|uncultured", &organisms))
    {
        add(
            "metaproteomics",
            "experiment",
            format!("'{m}'"),
            "project text or organisms",
        );
        if human {
            if let Some(m) = found(
                r"\bgut\b|fecal|faecal|feces|faeces|stool|intestin",
                &community,
            ) {
                add(
                    "human-gut",
                    "sample",
                    format!("'{m}'"),
                    "project text or organisms",
                );
            }
        }
        if let Some(m) = found(r"\bsoil\b|rhizosphere|sediment", &community) {
            add(
                "soil",
                "sample",
                format!("'{m}'"),
                "project text or organisms",
            );
        }
        if let Some(m) = found(
            r"seawater|sea water|marine water|freshwater|lake water|river water|ocean",
            &community,
        ) {
            add(
                "water",
                "sample",
                format!("'{m}'"),
                "project text or organisms",
            );
        }
    }

    // Drop experiment templates that conflict with the rest of the selection.
    let registry = templates::registry();
    if !registry.selection_problems(&templates).is_empty() {
        let keep: Vec<bool> = templates
            .iter()
            .map(|t| registry.layer(t) != Some("experiment") || t == "single-cell")
            .collect();
        let mut i = 0;
        templates.retain(|_| {
            i += 1;
            keep[i - 1]
        });
        let mut j = 0;
        evidence.retain(|_| {
            j += 1;
            keep[j - 1]
        });
        uncertain.push("experiment".to_string());
    }
    TemplateDetection {
        templates,
        evidence,
        uncertain,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn detect(project: Value, files: &[&str]) -> Vec<String> {
        let names = files.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        detect_templates(&TemplateDetectionInput {
            project: &project,
            file_names: &names,
        })
        .templates
    }

    #[test]
    fn human_single_cell() {
        let t = detect(
            json!({"organisms":[{"name":"Homo sapiens (human)","accession":"NEWT:9606"}],"title":"Single-cell proteomics of HeLa"}),
            &[],
        );
        assert_eq!(
            t,
            vec!["ms-proteomics", "human", "single-cell", "cell-lines"]
        );
        assert!(templates::registry().selection_problems(&t).is_empty());
    }

    #[test]
    fn culture_phrases_are_not_single_cell() {
        let mouse = |text: &str| json!({"organisms":[{"name":"Mus musculus (mouse)"}],"sampleProcessingProtocol": text});
        for text in [
            "Tissue was dissociated and single cells were grown as 3D models.",
            "Tumors were minced to obtain a single cell suspension.",
            "Single cell clones were expanded.",
        ] {
            assert!(!detect(mouse(text), &[]).contains(&"single-cell".to_string()));
        }
        let sorted = mouse("Single cells were sorted into 384-well plates.");
        assert!(detect(sorted, &[]).contains(&"single-cell".to_string()));
        let separate = mouse(
            "Single cells were plated individually into separate wells. Each cell was digested and analyzed separately.",
        );
        assert!(detect(separate, &["sample_01.raw"]).contains(&"single-cell".to_string()));
    }

    #[test]
    fn sample_layer_from_organism_genus() {
        let mouse = json!({"organisms":[{"name":"Mus musculus (mouse)","accession":"NEWT:10090"}],
            "projectDescription":"Heart tissue was transplanted"});
        assert_eq!(detect(mouse, &[]), vec!["ms-proteomics", "vertebrates"]);
        let plant = json!({"organisms":[{"name":"Arabidopsis thaliana (mouse-ear cress)"}]});
        assert_eq!(detect(plant, &[]), vec!["ms-proteomics", "plants"]);
        let yeast = json!({"organisms":[{"name":"Saccharomyces cerevisiae"}]});
        assert_eq!(detect(yeast, &[]), vec!["ms-proteomics"]);
    }

    #[test]
    fn mixed_sample_layers_keep_required_columns_for_each_organism_family() {
        let mixed = json!({
            "organisms": [
                {"name":"Homo sapiens (human)","accession":"NEWT:9606"},
                {"name":"Caenorhabditis elegans","accession":"NEWT:6239"}
            ]
        });
        assert_eq!(
            detect(mixed, &[]),
            vec!["ms-proteomics", "human", "invertebrates"]
        );
    }

    #[test]
    fn affinity_purification_stays_ms_proteomics() {
        let t = detect(
            json!({"sampleProcessingProtocol":"affinity purification with anti-FLAG beads"}),
            &[],
        );
        assert_eq!(t, vec!["ms-proteomics"]);
    }

    #[test]
    fn dia_from_file_names_needs_a_token() {
        assert_eq!(
            detect(json!({}), &["sample_DIA_01.raw"]),
            vec!["ms-proteomics", "dia-acquisition"]
        );
        assert_eq!(detect(json!({}), &["media_01.raw"]), vec!["ms-proteomics"]);
    }

    #[test]
    fn no_signal_fails_closed() {
        let d = detect_templates(&TemplateDetectionInput {
            project: &json!({}),
            file_names: &[],
        });
        assert_eq!(d.templates, vec!["ms-proteomics"]);
        assert!(d.uncertain.contains(&"sample".into()));
    }

    #[test]
    fn file_strings_drop_sdrf_files() {
        let files = json!([{"fileName":"a.raw"},{"fileName":"PXD1.sdrf.tsv"},{"other":"x"}]);
        assert_eq!(detection_file_strings(&files), vec!["a.raw"]);
    }
    #[test]
    fn cr_7GWkBn_detection_cleanup_keeps_single_cell() {
        let project = json!({
            "organisms": [
                {"name": "Homo sapiens (human)"},
                {"name": "Caenorhabditis elegans"}
            ],
            "sampleProcessingProtocol": "Single cells were sorted into wells."
        });
        let detection = detect_templates(&TemplateDetectionInput {
            project: &project,
            file_names: &[],
        });
        assert!(detection.templates.contains(&"single-cell".to_string()));
        assert!(detection.uncertain.contains(&"experiment".to_string()));
    }
}

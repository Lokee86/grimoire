use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use lexicon::adapters::rust::RustAdapter;
use lexicon::{AdapterHost, AdapterRequest, FactRecord, FactStream, LanguageAdapter};

static TEMP_REPOSITORY_ID: AtomicUsize = AtomicUsize::new(0);

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("adapters")
        .join("rust")
        .join("tests")
        .join("fixtures")
        .join(name)
}

fn analyze(name: &str) -> lexicon::Analysis {
    analyze_repository(fixture(name), 1, 1, 2)
}

fn analyze_repository(
    repository: PathBuf,
    workers: usize,
    shards: usize,
    merge_fan_in: usize,
) -> lexicon::Analysis {
    let mut analysis = RustAdapter
        .analyze(&AdapterRequest {
            language: "rust".into(),
            repository,
            workers,
            shards,
            merge_fan_in,
            ..Default::default()
        })
        .unwrap();
    analysis.canonicalize().unwrap();
    analysis.validate().unwrap();
    analysis
}

fn canonical_bytes(analysis: &lexicon::Analysis) -> Vec<u8> {
    FactStream {
        header: analysis.header.clone(),
        records: analysis.records.clone(),
    }
    .canonical_jsonl()
    .unwrap()
}

struct TempRepository(PathBuf);

impl TempRepository {
    fn new(label: &str) -> Self {
        let id = TEMP_REPOSITORY_ID.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("lexicon-rust-{label}-{}-{id}", std::process::id()));
        fs::create_dir(&root).unwrap();
        Self(root)
    }

    fn write(&self, relative: &str, contents: &str) {
        let path = self.0.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }
}

impl Drop for TempRepository {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn rust_is_registered_by_default_with_native_fingerprint() {
    let host = AdapterHost::new(fixture("sample").join("unused-adapters"));
    assert!(host.has_adapter("rust"));
    assert!(host.fingerprint("rust").unwrap().starts_with("sha256:"));
}

#[test]
fn rust_sample_preserves_calls_relationships_dataflow_and_unresolved_semantics() {
    let analysis = analyze("sample");

    for (source, target, relation) in [
        (
            "lexicon_fixture::lexicon_fixture::Service::run_local",
            "lexicon_fixture::lexicon_fixture::child::Worker::work",
            "calls",
        ),
        (
            "lexicon_fixture::lexicon_fixture::Service::Runnable::run",
            "lexicon_fixture::lexicon_fixture::Runnable::run",
            "overrides",
        ),
        (
            "lexicon_fixture::lexicon_fixture::flow",
            "lexicon_fixture::lexicon_fixture::FLOW_CONST",
            "reads",
        ),
    ] {
        assert_edge(&analysis.records, source, target, relation);
    }

    assert!(analysis.records.iter().any(|record| matches!(
        record,
        FactRecord::Edge(edge) if edge.relation == "implements"
    )));
    assert!(analysis.records.iter().any(|record| matches!(
        record,
        FactRecord::Edge(edge)
            if edge.relation == "depends-on"
                && edge.attributes.as_ref().and_then(|value| value.get("path"))
                    == Some(&serde_json::json!(true))
    )));
    for reason in [
        "missing-target",
        "external-target",
        "builtin-target",
        "generated-target",
        "dynamic-target",
    ] {
        assert!(
            analysis.records.iter().any(|record| matches!(
                record,
                FactRecord::Unresolved(value)
                    if value.relation == "calls" && value.reason == reason
            )),
            "missing unresolved reason {reason}"
        );
    }
}

#[test]
fn rust_semantic_fixture_preserves_protocol_facts() {
    let analysis = analyze("semantic_fixture");
    let nodes = analysis
        .records
        .iter()
        .filter_map(|record| match record {
            FactRecord::Node(node) => Some(node),
            _ => None,
        })
        .collect::<Vec<_>>();

    let handlers = nodes
        .iter()
        .filter(|node| node.name == "error-handler:rust")
        .count();
    assert_eq!(handlers, 7);

    let actions = nodes
        .iter()
        .map(|node| node.name.as_str())
        .filter(|name| name.starts_with("error-action:"))
        .collect::<BTreeSet<_>>();
    assert_eq!(
        actions,
        [
            "error-action:propagate",
            "error-action:record",
            "error-action:recover",
        ]
        .into_iter()
        .collect()
    );

    let flows = nodes
        .iter()
        .map(|node| node.name.as_str())
        .filter(|name| name.starts_with("error-flow:"))
        .collect::<BTreeSet<_>>();
    assert_eq!(
        flows,
        [
            "error-flow:continuation",
            "error-flow:enclosing-propagation",
            "error-flow:fallback",
        ]
        .into_iter()
        .collect()
    );

    let operations = nodes
        .iter()
        .filter(|node| node.name == "outcome-operation:rust:fallible")
        .collect::<Vec<_>>();
    assert_eq!(operations.len(), 6);

    let action_ids = nodes
        .iter()
        .filter(|node| node.name == "outcome-action:consume")
        .map(|node| node.id.as_str())
        .collect::<BTreeSet<_>>();
    let consumed = analysis
        .records
        .iter()
        .filter_map(|record| match record {
            FactRecord::Edge(edge)
                if edge.relation == "contains" && action_ids.contains(edge.target.as_str()) =>
            {
                Some(edge.source.as_str())
            }
            _ => None,
        })
        .collect::<BTreeSet<_>>();
    assert_eq!(consumed.len(), 4);
}

#[test]
fn rust_discovers_nested_workspace_without_root_manifest() {
    let analysis = analyze("nested_repository");
    for package in ["nested-core", "nested-cli"] {
        assert!(
            analysis.records.iter().any(|record| matches!(
                record,
                FactRecord::Node(node)
                    if node.kind == "module"
                        && node.attributes.as_ref().and_then(|value| value.get("package"))
                            == Some(&serde_json::json!(package))
            )),
            "missing nested package {package}"
        );
    }
    assert!(analysis.records.iter().any(|record| matches!(
        record,
        FactRecord::Node(node)
            if node.kind == "file" && node.path.starts_with("native/vector-engine/")
    )));
}

#[test]
fn rust_analysis_is_deterministic() {
    for fixture in ["sample", "semantic_fixture", "nested_repository"] {
        assert_eq!(
            analyze(fixture),
            analyze(fixture),
            "fixture {fixture} changed output"
        );
    }
}

#[test]
fn rust_parallel_analysis_matches_serial_records_and_bytes() {
    let serial = analyze_repository(fixture("sample"), 1, 1, 2);
    let serial_bytes = canonical_bytes(&serial);
    for (workers, shards, fan_in) in [(2, 3, 2), (3, 4, 4), (4, 5, 8)] {
        let parallel = analyze_repository(fixture("sample"), workers, shards, fan_in);
        assert_eq!(
            parallel.records, serial.records,
            "records differ for workers={workers}, shards={shards}, fan_in={fan_in}"
        );
        assert_eq!(
            canonical_bytes(&parallel),
            serial_bytes,
            "bytes differ for workers={workers}, shards={shards}, fan_in={fan_in}"
        );
    }
}

#[test]
fn rust_parser_recovers_partial_file_and_preserves_path_module_ownership() {
    let repository = TempRepository::new("recovery-path");
    repository.write(
        "Cargo.toml",
        "[package]\nname = \"recovery_fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    repository.write(
        "src/lib.rs",
        "#[path = \"alternate.rs\"]\nmod relocated;\npub fn root_marker() {}\n",
    );
    repository.write(
        "src/alternate.rs",
        "pub fn recovered_before() {}\npub fn half_edited( {\npub fn recovered_after() {}\n",
    );

    let analysis = analyze_repository(repository.0.clone(), 3, 5, 4);
    let module = node(
        &analysis.records,
        "recovery_fixture::recovery_fixture::relocated",
    );
    let recovered = node(
        &analysis.records,
        "recovery_fixture::recovery_fixture::relocated::recovered_before",
    );
    assert_eq!(recovered.path, "src/alternate.rs");
    let file = analysis
        .records
        .iter()
        .find_map(|record| match record {
            FactRecord::Node(node) if node.kind == "file" && node.path == "src/alternate.rs" => {
                Some(node)
            }
            _ => None,
        })
        .expect("missing external module file node");
    assert!(analysis.records.iter().any(|record| matches!(
        record,
        FactRecord::Edge(edge)
            if edge.relation == "contains"
                && edge.source == file.id
                && edge.target == recovered.id
    )));
    assert!(analysis.records.iter().any(|record| matches!(
        record,
        FactRecord::Edge(edge)
            if edge.relation == "contains"
                && edge.source == module.id
                && edge.target == file.id
    )));
    assert!(analysis.records.iter().any(|record| matches!(
        record,
        FactRecord::Node(node)
            if node.qualified_name
                == "recovery_fixture::recovery_fixture::relocated::recovered_after"
                && node.path == "src/alternate.rs"
    )));
    assert!(analysis.records.iter().any(|record| matches!(
        record,
        FactRecord::Unresolved(value)
            if value.relation == "contains"
                && value.expression == "Rust syntax could not be fully parsed"
                && value.reason == "unsupported-form"
                && value.span.as_ref().is_some_and(|span| span.path == "src/alternate.rs")
    )));
}

fn node<'a>(records: &'a [FactRecord], qualified: &str) -> &'a lexicon::NodeRecord {
    records
        .iter()
        .find_map(|record| match record {
            FactRecord::Node(node) if node.qualified_name == qualified => Some(node),
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing node {qualified}"))
}

fn assert_edge(records: &[FactRecord], source: &str, target: &str, relation: &str) {
    let source = node(records, source);
    let target = node(records, target);
    assert!(
        records.iter().any(|record| matches!(
            record,
            FactRecord::Edge(edge)
                if edge.source == source.id
                    && edge.target == target.id
                    && edge.relation == relation
        )),
        "missing {relation}: {source:?} -> {target:?}"
    );
}

#[test]
fn rust_resolves_renamed_imports_from_implicit_workspace_members() {
    let repo = TempRepository::new("verbatim-members");
    repo.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\"]\nresolver = \"2\"\n",
    );
    repo.write(
        "app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nrenamed-model = { package = \"model\", path = \"../model\" }\n",
    );
    repo.write("app/src/lib.rs", "pub use renamed_model::Member;");
    repo.write(
        "model/Cargo.toml",
        "[package]\nname = \"model\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\nname = \"model_api\"\n",
    );
    repo.write("model/src/lib.rs", "pub struct Member;");

    let analysis = analyze_repository(repo.0.canonicalize().unwrap(), 1, 1, 2);
    assert_edge(
        &analysis.records,
        "app/src/lib.rs",
        "model::model_api::Member",
        "imports",
    );
}

use memora_knowledge::{KnowledgeStore, NodeKind, build};
use memora_memory::MemoryStore;
use std::fs;
use std::io::Write;
use std::path::Path;

fn write_docx(path: &Path, text: &str) {
    let file = fs::File::create(path).unwrap();
    let mut zip = zip::ZipWriter::new(file);
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    zip.start_file("word/document.xml", options).unwrap();
    write!(
        zip,
        r#"<?xml version="1.0"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>{text}</w:t></w:r></w:p><w:p><w:r><w:t>Retries must reuse the original payment identity.</w:t></w:r></w:p></w:body></w:document>"#
    )
    .unwrap();
    zip.finish().unwrap();
}

fn write_pdf(path: &Path, text: &str) {
    let stream = format!("BT /F1 12 Tf 10 100 Td ({text}) Tj ET");
    let objects = [
        "1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n".to_string(),
        "2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n".to_string(),
        "3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >> endobj\n".to_string(),
        format!(
            "4 0 obj << /Length {} >> stream\n{stream}\nendstream endobj\n",
            stream.len()
        ),
        "5 0 obj << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> endobj\n".to_string(),
    ];
    let mut body = String::from("%PDF-1.1\n");
    let mut offsets = vec![0];
    for object in &objects {
        offsets.push(body.len());
        body.push_str(object);
    }
    let xref = body.len();
    body.push_str(&format!(
        "xref\n0 {}\n0000000000 65535 f \n",
        objects.len() + 1
    ));
    for offset in offsets.iter().skip(1) {
        body.push_str(&format!("{offset:010} 00000 n \n"));
    }
    body.push_str(&format!(
        "trailer << /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        objects.len() + 1
    ));
    fs::write(path, body).unwrap();
}

fn write_encrypted_pdf(path: &Path) {
    fs::write(
        path,
        b"%PDF-1.1\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\ntrailer << /Root 1 0 R /Encrypt 9 0 R >>\n%%EOF\n",
    )
    .unwrap();
}

#[test]
fn ingest_non_markdown_docs_with_provenance_and_skip_noise() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"ledger\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("docs")).unwrap();
    fs::create_dir_all(root.join("adr")).unwrap();
    fs::create_dir_all(root.join("rfcs")).unwrap();
    fs::create_dir_all(root.join("specs")).unwrap();
    fs::create_dir_all(root.join("node_modules/pkg")).unwrap();
    fs::write(
        root.join("docs/design.rst"),
        "Payment retry\n=============\n\nRetries reuse the original key.\n\n- Retries must not double charge a payment\n",
    )
    .unwrap();
    fs::write(
        root.join("docs/architecture.adoc"),
        "= Ledger architecture\n\nThe ledger records charges.\n",
    )
    .unwrap();
    fs::write(
        root.join("rfcs/notes.txt"),
        "RETRY POLICY\n\nKeep the original payment identity.\n",
    )
    .unwrap();
    fs::write(
        root.join("adr/0002-identity.txt"),
        "ADR 0002 identity\n\nReuse the original payment identity.\n",
    )
    .unwrap();
    fs::write(
        root.join("specs/ticket.json"),
        r#"{"id":"PAY-1","title":"Retry payment","status":"accepted","description":"Retries reuse the original payment identity"}"#,
    )
    .unwrap();
    fs::write(
        root.join("specs/rfc.yaml"),
        "id: RFC-7\ntitle: Idempotent retry\nstatus: accepted\ndescription: Keep the original key\n",
    )
    .unwrap();
    write_docx(&root.join("docs/handbook.docx"), "Ledger handbook");
    write_pdf(&root.join("docs/policy.pdf"), "Payment retry policy");
    write_encrypted_pdf(&root.join("docs/secret.pdf"));
    fs::write(root.join("docs/broken.pdf"), b"%PDF-1.1\nnot a real pdf").unwrap();
    fs::write(root.join("docs/broken.docx"), b"not a zip").unwrap();
    fs::write(
        root.join("package-lock.json"),
        r#"{"name":"lock","lockfileVersion":3,"title":"should skip","status":"nope"}"#,
    )
    .unwrap();
    fs::write(
        root.join("node_modules/pkg/readme.txt"),
        "DEPENDENCY NOTES\n\nmust not ingest\n",
    )
    .unwrap();

    let memory = MemoryStore::open(":memory:", root).unwrap();
    let store = KnowledgeStore::new(memory.connection(), memory.project()).unwrap();
    let report = build(&store, 1).unwrap();
    assert!(report.sources >= 6, "{report:?}");
    assert!(report.skipped_unreadable >= 2, "{report:?}");
    let nodes = store.nodes(true, 1).unwrap();
    let paths: Vec<_> = nodes.iter().filter_map(|node| node.path.clone()).collect();
    for expected in [
        "docs/design.rst",
        "docs/architecture.adoc",
        "rfcs/notes.txt",
        "adr/0002-identity.txt",
        "specs/ticket.json",
        "specs/rfc.yaml",
        "docs/handbook.docx",
        "docs/policy.pdf",
    ] {
        assert!(
            paths.iter().any(|path| path == expected),
            "missing {expected} in {paths:?}"
        );
    }
    assert!(paths.iter().all(|path| !path.contains("node_modules")));
    assert!(paths.iter().all(|path| path != "package-lock.json"));
    assert!(nodes.iter().any(|node| {
        node.path.as_deref() == Some("docs/design.rst")
            && node.provenance.source.contains("rst")
            && node.provenance.source.contains("section:")
    }));
    assert!(nodes.iter().any(|node| {
        node.path.as_deref() == Some("docs/policy.pdf")
            && node.provenance.source.contains("pdf")
            && node.provenance.source.contains("page:")
    }));
    assert!(nodes.iter().any(|node| {
        node.path.as_deref() == Some("specs/ticket.json")
            && node.provenance.source.contains("json")
            && node.provenance.source.contains("record:")
    }));
    assert!(nodes.iter().any(|node| {
        node.path.as_deref() == Some("docs/handbook.docx")
            && node.provenance.source.contains("docx")
    }));
    assert!(nodes.iter().any(|node| node.kind == NodeKind::Rule
        || node.kind == NodeKind::Decision
        || node.kind == NodeKind::Concept));
}

#[test]
fn knowledge_search_finds_non_markdown_section_prose() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"ledger\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("docs")).unwrap();
    fs::create_dir_all(root.join("rfcs")).unwrap();
    fs::write(
        root.join("docs/design.rst"),
        "Payment retry\n=============\n\nzircon ledger retries reuse the original key.\n",
    )
    .unwrap();
    fs::write(
        root.join("docs/architecture.adoc"),
        "= Ledger architecture\n\nobsidian architecture records settlement charges.\n",
    )
    .unwrap();
    fs::write(
        root.join("rfcs/notes.txt"),
        "RETRY POLICY\n\nquartz payment identity is preserved across retries.\n",
    )
    .unwrap();
    write_docx(
        &root.join("docs/handbook.docx"),
        "amber handbook describes settlement",
    );
    write_pdf(
        &root.join("docs/policy.pdf"),
        "cobalt policy forbids double capture",
    );

    let memory = MemoryStore::open(":memory:", root).unwrap();
    let store = KnowledgeStore::new(memory.connection(), memory.project()).unwrap();
    build(&store, 1).unwrap();
    for (query, path) in [
        ("zircon ledger retries", "docs/design.rst"),
        ("obsidian architecture", "docs/architecture.adoc"),
        ("quartz payment identity", "rfcs/notes.txt"),
        ("amber handbook", "docs/handbook.docx"),
        ("cobalt policy", "docs/policy.pdf"),
    ] {
        let hits = store.search(query, true, 8, 1).unwrap();
        assert!(
            hits.iter().any(|node| {
                node.path.as_deref() == Some(path)
                    && (node.summary.to_lowercase().contains(&query.to_lowercase())
                        || node
                            .provenance
                            .evidence
                            .to_lowercase()
                            .contains(&query.to_lowercase()))
            }),
            "missing prose {query} from {path} in {hits:?}"
        );
    }
}

#[test]
fn two_space_openapi_yaml_extracts_path_records() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("specs")).unwrap();
    fs::write(
        root.join("specs/openapi.yaml"),
        "openapi: 3.0.0\ninfo:\n  title: Ledger payments\n  version: 1.0.0\npaths:\n  /pay:\n    get:\n      summary: Capture payment\n",
    )
    .unwrap();
    let memory = MemoryStore::open(":memory:", root).unwrap();
    let store = KnowledgeStore::new(memory.connection(), memory.project()).unwrap();
    build(&store, 1).unwrap();
    let nodes = store.nodes(true, 1).unwrap();
    assert!(
        nodes.iter().any(|node| {
            node.path.as_deref() == Some("specs/openapi.yaml")
                && (node.name.contains("/pay") || node.summary.contains("/pay"))
        }),
        "{nodes:?}"
    );
}

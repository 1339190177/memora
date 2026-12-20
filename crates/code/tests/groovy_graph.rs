use anyhow::Result;
use memora_code::{CodeIndex, IndexProfile};
use rusqlite::Connection;
use serde_json::Value;
use std::{collections::BTreeSet, fs, process::Command};

#[test]
fn groovy_links_constructors_and_calls_with_explicit_receiver_evidence() -> Result<()> {
    let repo = tempfile::tempdir()?;
    let root = repo.path().canonicalize()?;
    let git = |args: &[&str]| -> Result<()> {
        anyhow::ensure!(
            Command::new("git")
                .current_dir(&root)
                .args(args)
                .status()?
                .success(),
            "git {args:?} failed"
        );
        Ok(())
    };
    git(&["init", "-q"])?;
    let fixture = "Ledger.groovy";
    let library = "model/Entry.groovy";
    let app = "app/Run.GROOVY";
    for (path, source) in [
        (fixture, include_str!("fixtures/groovy/Ledger.groovy")),
        (
            library,
            r#"
package demo.model
class Entry {
    int add(int amount) { return amount }
    int again(int amount) { return this.add(amount) }
    private int hidden(int amount) { return amount }
}
"#,
        ),
        (
            "other/Entry.groovy",
            r#"
package demo.other
class Entry {
    int add(int amount) { return amount }
}
"#,
        ),
        (
            app,
            r#"
package demo.app
import demo.model.Entry as Item
import demo.other.*

int alias(int amount) {
    def entry = new Item()
    return entry?.add(amount)
}
int wildcard(int amount) {
    return new Entry().add(amount)
}
int qualified(int amount) {
    return new demo.model.Entry().add(amount)
}
int typed(Item entry, int amount) {
    return entry.add(amount)
}
int unknown(def entry, int amount) {
    return entry.add(amount)
}
int reassigned(def value, int amount) {
    def entry = new Item()
    entry = value
    return entry.add(amount)
}
int possibleWrite(def value, int amount) {
    def entry = new Item()
    if (value) { entry = value }
    return entry.add(amount)
}
int parameterWrite(Item entry, int amount) {
    entry += amount
    return entry.add(amount)
}
int tupleWrite(Item entry, def other) {
    (entry, other) = [other, entry]
    return entry.add(1)
}
int prefixWrite(Item entry) {
    ++entry
    return entry.add(1)
}
int shadowed(def value, int amount) {
    def entry = new Item()
    if (value) {
        def entry = value
        return entry.add(amount)
    }
    return 0
}
int closure(def value, int amount) {
    def entry = new Item()
    def closure = { entry -> entry.add(amount) }
    return 0
}
int privateMethod() {
    return new Item().hidden(0)
}
"#,
        ),
    ] {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, source)?;
    }
    git(&["add", "."])?;
    git(&[
        "-c",
        "user.name=Groovy Graph test",
        "-c",
        "user.email=graph@example.com",
        "commit",
        "-qm",
        "Groovy fixtures",
    ])?;

    let db = Connection::open_in_memory()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    assert!(
        CodeIndex::capabilities()
            .semantic_languages
            .iter()
            .any(|name| name == "groovy")
    );
    let id = |path, kind, name| format!("compound-v1:{path}:{kind}:{name}");
    let fixture_class = id(fixture, "type", "Ledger");
    let fixture_method = id(fixture, "function", "Ledger::add");
    let fixture_field = id(fixture, "field", "Ledger::total");
    let double = id(fixture, "function", "ledgerDouble");
    let entry = id(library, "type", "Entry");
    let add = id(library, "function", "Entry::add");
    let other_entry = id("other/Entry.groovy", "type", "Entry");
    let other_add = id("other/Entry.groovy", "function", "Entry::add");

    for profile in [
        IndexProfile::Full,
        IndexProfile::Fast,
        IndexProfile::SyntaxOnly,
    ] {
        for snapshot in [
            index.snapshot_ndjson_profile(profile)?,
            index.snapshot_revision_ndjson_profile("HEAD", profile)?,
        ] {
            let rows = snapshot
                .lines()
                .map(serde_json::from_str::<Value>)
                .collect::<serde_json::Result<Vec<_>>>()?;
            let targets = |kind: &str, source: &str| {
                rows.iter()
                    .filter(|row| row["type"] == kind && row["from_id"] == source)
                    .filter_map(|row| row["to_id"].as_str())
                    .filter(|id| id.starts_with("compound-v1:"))
                    .collect::<BTreeSet<_>>()
            };
            for symbol in [&fixture_class, &fixture_method, &fixture_field, &double] {
                assert!(
                    rows.iter()
                        .any(|row| row["id"] == symbol.as_str() && row["language"] == "groovy"),
                    "{profile:?} missing {symbol}"
                );
                assert!(targets("DEFINES", &format!("file:{fixture}")).contains(symbol.as_str()));
            }
            assert_eq!(
                targets("CONTAINS", &fixture_class),
                BTreeSet::from([fixture_method.as_str(), fixture_field.as_str()])
            );
            for (source, calls, constructs) in [
                (
                    double.clone(),
                    Some(fixture_method.as_str()),
                    Some(fixture_class.as_str()),
                ),
                (
                    id(app, "function", "alias"),
                    Some(add.as_str()),
                    Some(entry.as_str()),
                ),
                (
                    id(app, "function", "wildcard"),
                    Some(other_add.as_str()),
                    Some(other_entry.as_str()),
                ),
                (
                    id(app, "function", "qualified"),
                    Some(add.as_str()),
                    Some(entry.as_str()),
                ),
                (id(app, "function", "typed"), Some(add.as_str()), None),
                (
                    id(library, "function", "Entry::again"),
                    Some(add.as_str()),
                    None,
                ),
                (id(app, "function", "unknown"), None, None),
                (
                    id(app, "function", "reassigned"),
                    None,
                    Some(entry.as_str()),
                ),
                (
                    id(app, "function", "possibleWrite"),
                    None,
                    Some(entry.as_str()),
                ),
                (id(app, "function", "parameterWrite"), None, None),
                (id(app, "function", "tupleWrite"), None, None),
                (id(app, "function", "prefixWrite"), None, None),
                (id(app, "function", "shadowed"), None, Some(entry.as_str())),
                (id(app, "function", "closure"), None, Some(entry.as_str())),
                (
                    id(app, "function", "privateMethod"),
                    None,
                    Some(entry.as_str()),
                ),
            ] {
                assert!(
                    rows.iter()
                        .any(|row| row["id"] == source && row["language"] == "groovy"),
                    "{profile:?} missing {source}"
                );
                for (kind, expected) in [("CALLS", calls), ("CONSTRUCTS", constructs)] {
                    let expected = expected
                        .into_iter()
                        .filter(|_| profile != IndexProfile::SyntaxOnly)
                        .collect::<BTreeSet<_>>();
                    assert_eq!(
                        targets(kind, &source),
                        expected,
                        "{profile:?} {kind} {source}\n{snapshot}"
                    );
                }
            }
        }
    }
    Ok(())
}

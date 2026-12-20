use anyhow::Result;
use memora_code::{CodeIndex, IndexProfile};
use rusqlite::Connection;
use serde_json::Value;
use std::{collections::BTreeSet, fs, process::Command};

#[test]
fn cue_fields_and_owners_match_in_worktree_and_commit() -> Result<()> {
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
    fs::write(
        root.join("ledger.cue"),
        include_str!("fixtures/cue/ledger.cue"),
    )?;
    fs::write(
        root.join("compose.CUE"),
        r##"
package fixtures

let key = "derived"
settings: region?: labels!: {
    "type": string
    "display name": string
    "a::b": int
    a: b: int
    strings: ["skip", {listEntry: int}]
    (key): ignored: int
    [string]: patternField: string
    "\(key)-name": interpolationField: string
    if true { conditionalField: int }
}
"##,
    )?;
    git(&["add", "."])?;
    git(&[
        "-c",
        "user.name=CUE Graph test",
        "-c",
        "user.email=graph@example.com",
        "commit",
        "-qm",
        "CUE fixtures",
    ])?;

    let db = Connection::open_in_memory()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    assert!(
        CodeIndex::capabilities()
            .semantic_languages
            .contains(&"cue".into())
    );
    let id = |path: &str, qualified: &str| format!("compound-v1:{path}:field:{qualified}");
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
            for (path, declarations) in [
                (
                    "ledger.cue",
                    &[
                        ("#Ledger", None, 3, 6),
                        ("#Ledger::total", Some("#Ledger"), 4, 4),
                        ("#Ledger::name", Some("#Ledger"), 5, 5),
                        ("ledger", None, 8, 11),
                        ("ledger::total", Some("ledger"), 9, 9),
                        ("ledger::name", Some("ledger"), 10, 10),
                        ("#Add", None, 13, 16),
                        ("#Add::amount", Some("#Add"), 14, 14),
                        ("#Add::out", Some("#Add"), 15, 15),
                    ][..],
                ),
                (
                    "compose.CUE",
                    &[
                        ("settings", None, 5, 15),
                        ("settings::region", Some("settings"), 5, 15),
                        ("settings::region::labels", Some("settings::region"), 5, 15),
                        (
                            "settings::region::labels::type",
                            Some("settings::region::labels"),
                            6,
                            6,
                        ),
                        (
                            "settings::region::labels::\"display name\"",
                            Some("settings::region::labels"),
                            7,
                            7,
                        ),
                        (
                            "settings::region::labels::\"a::b\"",
                            Some("settings::region::labels"),
                            8,
                            8,
                        ),
                        (
                            "settings::region::labels::a",
                            Some("settings::region::labels"),
                            9,
                            9,
                        ),
                        (
                            "settings::region::labels::a::b",
                            Some("settings::region::labels::a"),
                            9,
                            9,
                        ),
                        (
                            "settings::region::labels::strings",
                            Some("settings::region::labels"),
                            10,
                            10,
                        ),
                    ][..],
                ),
            ] {
                let file = format!("file:{path}");
                let symbols = rows
                    .iter()
                    .filter(|row| row["record_type"] == "symbol" && row["path"] == path)
                    .collect::<Vec<_>>();
                assert_eq!(
                    symbols.len(),
                    declarations.len(),
                    "{profile:?} {path}: {symbols:?}"
                );
                for (qualified, owner, start, end) in declarations {
                    let symbol_id = id(path, qualified);
                    assert!(
                        symbols.iter().any(|row| row["id"] == symbol_id
                            && row["language"] == "cue"
                            && row["start"] == *start
                            && row["end"] == *end),
                        "{profile:?} {symbol_id}: {symbols:?}"
                    );
                    let sources = |kind: &str| {
                        rows.iter()
                            .filter(|row| row["type"] == kind && row["to_id"] == symbol_id)
                            .map(|row| {
                                assert_eq!(row["resolution"], "exact");
                                row["from_id"].as_str().unwrap().to_owned()
                            })
                            .collect::<BTreeSet<_>>()
                    };
                    assert_eq!(sources("DEFINES"), BTreeSet::from([file.clone()]));
                    assert_eq!(
                        sources("CONTAINS"),
                        owner.map(|owner| id(path, owner)).into_iter().collect()
                    );
                }
            }
        }
    }
    Ok(())
}

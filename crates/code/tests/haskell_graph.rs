use anyhow::Result;
use memora_code::{CodeIndex, IndexProfile};
use rusqlite::Connection;
use std::{collections::BTreeSet, fs, process::Command};

#[test]
fn haskell_resolves_signature_types_and_application_targets() -> Result<()> {
    let checkout = tempfile::tempdir()?;
    let root = checkout.path().canonicalize()?;
    let git = |args: &[&str]| -> Result<()> {
        anyhow::ensure!(
            Command::new("git")
                .current_dir(&root)
                .args(args)
                .status()?
                .success(),
            "git {args:?}"
        );
        Ok(())
    };
    git(&["init", "-q"])?;
    let ledger_src = r#"
module Fixtures.Ledger where
data Ledger = Ledger { total :: Int }
type Current = Ledger
add :: Ledger -> Int -> Int
add ledger 0 = zeroAmount ledger
  where
    add value = privateAmount value
-- The second equation has a separate call site.
add ledger amount = positiveAmount ledger amount
zeroAmount ledger = total ledger
privateAmount ledger = total ledger
positiveAmount ledger amount = total ledger + amount
sameLine 0 = zeroAmount (Ledger 0); sameLine amount = positiveAmount (Ledger 0) amount
double :: Int -> Int
double amount = add (Ledger 0) amount * 2
rename' amount = add (Ledger 0) amount
infix' amount = amount `add` 0
shadowed add ledger = add ledger
localShadow ledger = let add v = v in add ledger
importedOnly amount = foreignAdd amount
"#;
    fs::write(root.join("Ledger.hs"), ledger_src)?;
    fs::write(
        root.join("Unrelated.hs"),
        "module Unrelated where\nforeignAdd arg = arg\nadd arg = arg\n",
    )?;
    git(&["add", "."])?;
    git(&[
        "-c",
        "user.name=Graph tests",
        "-c",
        "user.email=graph-tests@example.com",
        "commit",
        "-qm",
        "fixture",
    ])?;
    let db = Connection::open_in_memory()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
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
                .map(serde_json::from_str::<serde_json::Value>)
                .collect::<serde_json::Result<Vec<_>>>()?;
            let targets = |kind, source| {
                rows.iter()
                    .filter(|row| row["type"] == kind && row["from_id"] == source)
                    .filter_map(|row| row["to_id"].as_str())
                    .filter(|id| id.starts_with("compound-v1:"))
                    .collect::<BTreeSet<_>>()
            };
            for id in [
                "compound-v1:Ledger.hs:type:Ledger",
                "compound-v1:Ledger.hs:function:add",
                "compound-v1:Ledger.hs:function:double",
                "compound-v1:Ledger.hs:function:rename'",
            ] {
                assert!(
                    rows.iter()
                        .any(|row| row["id"] == id && row["language"] == "haskell"),
                    "{profile:?} {id}"
                );
            }
            let add = "compound-v1:Ledger.hs:function:add";
            let ledger = "compound-v1:Ledger.hs:type:Ledger";
            let equations = rows
                .iter()
                .filter(|row| {
                    row["record_type"] == "symbol"
                        && row["path"] == "Ledger.hs"
                        && row["name"] == "add"
                })
                .collect::<Vec<_>>();
            assert_eq!(equations.len(), 1, "{profile:?}");
            assert_eq!(equations[0]["id"], add);
            assert_eq!(equations[0]["signature"], "add :: Ledger -> Int -> Int");
            let line_of = |declaration: &str| {
                ledger_src
                    .lines()
                    .position(|line| line.starts_with(declaration))
                    .unwrap()
                    + 1
            };
            assert_eq!(equations[0]["start"], line_of("add ledger 0"));
            assert_eq!(equations[0]["end"], line_of("add ledger amount"));
            let clause_calls = if profile == IndexProfile::SyntaxOnly {
                BTreeSet::new()
            } else {
                BTreeSet::from([
                    "compound-v1:Ledger.hs:function:zeroAmount",
                    "compound-v1:Ledger.hs:function:positiveAmount",
                ])
            };
            assert_eq!(
                targets("CALLS", add.to_owned()),
                clause_calls,
                "{profile:?}"
            );
            assert_eq!(
                targets(
                    "CALLS",
                    "compound-v1:Ledger.hs:function:sameLine".to_owned()
                ),
                clause_calls,
                "{profile:?}",
            );
            let calls = if profile == IndexProfile::SyntaxOnly {
                BTreeSet::new()
            } else {
                BTreeSet::from([add])
            };
            let types = if profile == IndexProfile::Full {
                BTreeSet::from([ledger])
            } else {
                BTreeSet::new()
            };
            for caller in ["double", "rename'", "infix'"] {
                assert_eq!(
                    targets("CALLS", format!("compound-v1:Ledger.hs:function:{caller}")),
                    calls,
                    "{profile:?} {caller}"
                );
            }
            for caller in ["shadowed", "localShadow", "importedOnly"] {
                assert!(
                    targets("CALLS", format!("compound-v1:Ledger.hs:function:{caller}")).is_empty(),
                    "{profile:?} {caller}"
                );
            }
            assert_eq!(targets("PARAM_TYPE", add.to_owned()), types);
            assert_eq!(targets("USES_TYPE", add.to_owned()), types);
            assert_eq!(
                targets("USES_TYPE", "compound-v1:Ledger.hs:alias:Current".into()),
                types
            );
        }
    }
    Ok(())
}

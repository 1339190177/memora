use anyhow::Result;
use memora_code::{CodeIndex, IndexProfile};
use rusqlite::Connection;
use std::{collections::BTreeSet, fs, process::Command};

#[test]
fn fsharp_resolves_module_calls_and_signature_types() -> Result<()> {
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
    fs::write(
        root.join("Ledger.fs"),
        r#"module Fixtures.Ledger

type Ledger = { Total: int }

let add (ledger: Ledger) (amount: int) : int =
    ledger.Total + amount

let double (amount: int) : int =
    add { Total = 0 } amount * 2

let importedOnly amount = missing amount
let shadowed add ledger = add ledger
let localShadow ledger =
    let add x = x
    add ledger

let matching args =
    match args with
    | Some add -> add 1
    | None -> 0

module Detail =
    let add (ledger: Ledger) amount = ledger.Total + amount

let nested (ledger: Ledger) = (Detail.add) ledger 1

module Later =
    let before (ledger: Ledger) = add ledger 1
    let add ledger amount = amount
    let after ledger = add ledger 1

let selfWithoutRec x = selfWithoutRec x
let rec countdown x = if x = 0 then 0 else countdown (x - 1)

module Shadowing =
    let add ledger amount = add ledger amount
    let after ledger = add ledger 1

module rec Recursive =
    module Nested =
        let countdown x = if x = 0 then 0 else countdown (x - 1)
"#,
    )?;
    fs::write(
        root.join("Modules.fs"),
        r#"namespace Fixtures

module Ledger =
    type Ledger = { Total: int }
    let add (ledger: Ledger) amount = ledger.Total + amount

module Client =
    let qualified (ledger: Ledger.Ledger) = Ledger.add ledger 1
"#,
    )?;
    fs::write(
        root.join("Ledger.fsi"),
        "module Fixtures.Ledger\ntype Ledger = { Total: int }\nval add: ledger: Ledger -> amount: int -> int\nval create: int -> Ledger\n",
    )?;
    fs::write(
        root.join("Unrelated.fs"),
        "module Unrelated\nlet missing amount = amount\n",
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
            let module = "compound-v1:Ledger.fs:module:Fixtures::Ledger";
            let ledger = "compound-v1:Ledger.fs:type:Fixtures::Ledger::Ledger";
            let add = "compound-v1:Ledger.fs:function:Fixtures::Ledger::add";
            let double = "compound-v1:Ledger.fs:function:Fixtures::Ledger::double";
            let nonrecursive = "compound-v1:Ledger.fs:function:Fixtures::Ledger::selfWithoutRec";
            let recursive = "compound-v1:Ledger.fs:function:Fixtures::Ledger::countdown";
            let recursive_module =
                "compound-v1:Ledger.fs:function:Fixtures::Ledger::Recursive::Nested::countdown";
            let shadowing = "compound-v1:Ledger.fs:function:Fixtures::Ledger::Shadowing::add";
            let signature_type = "compound-v1:Ledger.fsi:type:Fixtures::Ledger::Ledger";
            let signature_add = "compound-v1:Ledger.fsi:function:Fixtures::Ledger::add";
            let signature_create = "compound-v1:Ledger.fsi:function:Fixtures::Ledger::create";
            for id in [
                module,
                ledger,
                add,
                double,
                nonrecursive,
                recursive,
                recursive_module,
                shadowing,
                signature_type,
                signature_add,
                signature_create,
            ] {
                assert!(
                    rows.iter()
                        .any(|row| row["id"] == id && row["language"] == "fsharp"),
                    "{profile:?} {id}"
                );
            }
            let contents = targets("CONTAINS", module);
            assert!(
                contents.contains(ledger) && contents.contains(add) && contents.contains(double)
            );
            for (source, target) in [
                (double, add),
                (recursive, recursive),
                (recursive_module, recursive_module),
                (
                    "compound-v1:Ledger.fs:function:Fixtures::Ledger::Shadowing::after",
                    shadowing,
                ),
                (
                    "compound-v1:Ledger.fs:function:Fixtures::Ledger::nested",
                    "compound-v1:Ledger.fs:function:Fixtures::Ledger::Detail::add",
                ),
                (
                    "compound-v1:Modules.fs:function:Fixtures::Client::qualified",
                    "compound-v1:Modules.fs:function:Fixtures::Ledger::add",
                ),
                (
                    "compound-v1:Ledger.fs:function:Fixtures::Ledger::Later::after",
                    "compound-v1:Ledger.fs:function:Fixtures::Ledger::Later::add",
                ),
            ] {
                let expected = if profile == IndexProfile::SyntaxOnly {
                    BTreeSet::new()
                } else {
                    BTreeSet::from([target])
                };
                assert_eq!(targets("CALLS", source), expected, "{profile:?} {source}");
            }
            for source in [
                nonrecursive,
                shadowing,
                "compound-v1:Ledger.fs:function:Fixtures::Ledger::importedOnly",
                "compound-v1:Ledger.fs:function:Fixtures::Ledger::shadowed",
                "compound-v1:Ledger.fs:function:Fixtures::Ledger::localShadow",
                "compound-v1:Ledger.fs:function:Fixtures::Ledger::matching",
                "compound-v1:Ledger.fs:function:Fixtures::Ledger::Later::before",
            ] {
                assert!(targets("CALLS", source).is_empty(), "{profile:?} {source}");
            }
            for (kind, source, target) in [
                ("PARAM_TYPE", add, ledger),
                ("USES_TYPE", add, ledger),
                ("PARAM_TYPE", signature_add, signature_type),
                ("RETURNS_TYPE", signature_create, signature_type),
                (
                    "PARAM_TYPE",
                    "compound-v1:Modules.fs:function:Fixtures::Client::qualified",
                    "compound-v1:Modules.fs:type:Fixtures::Ledger::Ledger",
                ),
            ] {
                let expected = if profile == IndexProfile::Full {
                    BTreeSet::from([target])
                } else {
                    BTreeSet::new()
                };
                assert_eq!(targets(kind, source), expected, "{profile:?} {source}");
            }
        }
    }
    Ok(())
}

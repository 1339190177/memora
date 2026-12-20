use anyhow::Result;
use memora_code::{CodeIndex, IndexProfile};
use rusqlite::Connection;
use std::{collections::BTreeSet, fs, process::Command};

#[test]
fn ocaml_resolves_local_records_and_module_paths() -> Result<()> {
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
        root.join("ledger.ml"),
        r#"
type ledger = { total : int }
let add ledger amount = ledger.total + amount
let double amount = add { total = 0 } amount * 2

module Ledgers = struct
  let empty = { total = 0 }
  type item = { score : int }
  let add (item : item) amount = item.score + amount
  let nested amount = add { score = 0 } amount
  module Shadow = struct
    let add = 0
    let shadowed () = add 0
  end
end

let qualified (item : Ledgers.item) = Ledgers.add item 1
let shadowed (add : int -> int) x = add x
let imported_only amount = foreign_add amount

module Later = struct
  let outer amount = add { total = 0 } amount
  let add amount = amount
  let inner amount = add amount
end

let forward x = x
let first_binding x = x
let second_binding x = x

module Bindings = struct
  let forward x = forward x
  let after x = forward x

  let rec loop x = if x = 0 then x else loop (x - 1)
  let rec even x = if x = 0 then true else odd (x - 1)
  and odd x = if x = 0 then false else even (x - 1)

  let first_binding x = second_binding x
  and second_binding x = first_binding x
end

let loop x = x

type first = { cost : int }
type second = { cost : int }
let ambiguous () = { cost = 0 }

module ShadowType = struct
  type ledger = int
  let inherited_label () = { total = 0 }
end
"#,
    )?;
    fs::write(root.join("unrelated.ml"), "let foreign_add arg = arg\n")?;
    fs::write(
        root.join("api.mli"),
        "type item\nval add : item -> int -> int\n",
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
            let ledger = "compound-v1:ledger.ml:type:ledger";
            let item = "compound-v1:ledger.ml:type:Ledgers::item";
            let add = "compound-v1:ledger.ml:function:add";
            let module_add = "compound-v1:ledger.ml:function:Ledgers::add";
            let double = "compound-v1:ledger.ml:function:double";
            let qualified = "compound-v1:ledger.ml:function:qualified";
            let nested = "compound-v1:ledger.ml:function:Ledgers::nested";
            let empty = "compound-v1:ledger.ml:variable:Ledgers::empty";
            for id in [
                ledger,
                item,
                add,
                module_add,
                double,
                empty,
                "compound-v1:ledger.ml:field:ledger::total",
                "compound-v1:api.mli:type:item",
                "compound-v1:api.mli:function:add",
            ] {
                assert!(
                    rows.iter()
                        .any(|row| row["id"] == id && row["language"] == "ocaml"),
                    "{profile:?} {id}"
                );
            }
            assert!(
                targets("CONTAINS", "compound-v1:ledger.ml:module:Ledgers").contains(empty),
                "{profile:?}"
            );
            for (source, target) in [
                (double, add),
                (qualified, module_add),
                (nested, module_add),
                (
                    "compound-v1:ledger.ml:function:Bindings::after",
                    "compound-v1:ledger.ml:function:Bindings::forward",
                ),
                (
                    "compound-v1:ledger.ml:function:Bindings::loop",
                    "compound-v1:ledger.ml:function:Bindings::loop",
                ),
                (
                    "compound-v1:ledger.ml:function:Bindings::even",
                    "compound-v1:ledger.ml:function:Bindings::odd",
                ),
                (
                    "compound-v1:ledger.ml:function:Bindings::odd",
                    "compound-v1:ledger.ml:function:Bindings::even",
                ),
                (
                    "compound-v1:ledger.ml:function:Later::inner",
                    "compound-v1:ledger.ml:function:Later::add",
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
                "compound-v1:ledger.ml:function:shadowed",
                "compound-v1:ledger.ml:function:Ledgers::Shadow::shadowed",
                "compound-v1:ledger.ml:function:imported_only",
                "compound-v1:ledger.ml:function:Later::outer",
                "compound-v1:ledger.ml:function:Bindings::forward",
                "compound-v1:ledger.ml:function:Bindings::first_binding",
                "compound-v1:ledger.ml:function:Bindings::second_binding",
            ] {
                assert!(targets("CALLS", source).is_empty(), "{profile:?} {source}");
            }
            for (kind, source, target) in [
                ("USES_TYPE", double, ledger),
                ("USES_TYPE", nested, item),
                ("USES_TYPE", qualified, item),
                ("PARAM_TYPE", qualified, item),
                (
                    "USES_TYPE",
                    "compound-v1:api.mli:function:add",
                    "compound-v1:api.mli:type:item",
                ),
            ] {
                let expected = if profile == IndexProfile::Full {
                    BTreeSet::from([target])
                } else {
                    BTreeSet::new()
                };
                assert_eq!(targets(kind, source), expected, "{profile:?} {source}");
            }
            for source in [
                "compound-v1:ledger.ml:function:ambiguous",
                "compound-v1:ledger.ml:function:ShadowType::inherited_label",
            ] {
                assert!(
                    targets("USES_TYPE", source).is_empty(),
                    "{profile:?} {source}"
                );
            }
        }
    }
    Ok(())
}

use anyhow::Result;
use memora_code::{CodeIndex, IndexProfile};
use rusqlite::Connection;
use serde_json::Value;
use std::{collections::BTreeSet, fs, process::Command};

const LEDGERS: &str = r#"
module Ledgers

struct Ledger
    total::Int
end

function add(ledger::Ledger, amount::Int)
    return ledger.total + amount
end

function double(amount::Int)
    return add(Ledger(0), amount) * 2
end

end

module Examples

abstract type AbstractEntry end

struct Entry{T} <: AbstractEntry
    value::T
end

copy_entry(entry::Entry)::Entry = Entry{Int}(1)

choose(item::Entry) = item
choose(item::Int) = item
uncertain(item) = choose(item)

module Nested
work(item) = item
end

use_nested(item) = Nested.work(item)
build_nested_constructor() = Examples.Entry(1)
shadowed(Entry) = Entry(1)
function reassigned()
    Entry = identity
    return Entry(1)
end

function shadowed_namespace(Nested)
    return Nested.work(0)
end

function let_shadowed()
    let Entry = identity
        Entry(1)
    end
end

wrong_arity() = Nested.work()

quote
    function quoted()
        Entry(1)
    end
end
end
"#;

#[test]
fn julia_structures_calls_constructors_and_types_have_exact_endpoints() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    fs::write(root.join("Ledger.jl"), LEDGERS)?;
    for args in [
        &["init", "-q"][..],
        &["add", "."][..],
        &[
            "-c",
            "user.email=graph@example.com",
            "-c",
            "user.name=Graph",
            "commit",
            "-qm",
            "Julia fixture",
        ][..],
    ] {
        assert!(
            Command::new("git")
                .current_dir(&root)
                .args(args)
                .status()?
                .success()
        );
    }
    let db = Connection::open_in_memory()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    assert!(
        CodeIndex::capabilities()
            .semantic_languages
            .contains(&"julia".to_owned())
    );

    let id = |kind, name| format!("compound-v1:Ledger.jl:{kind}:{name}");
    let ledgers = id("module", "Ledgers");
    let ledger = id("type", "Ledgers::Ledger");
    let total = id("field", "Ledgers::Ledger::total");
    let add = id("function", "Ledgers::add(Ledger,Int)");
    let double = id("function", "Ledgers::double(Int)");
    let examples = id("module", "Examples");
    let entry = id("type", "Examples::Entry");
    let abstract_entry = id("type", "Examples::AbstractEntry");
    let copy_entry = id("function", "Examples::copy_entry(Entry)");
    let nested = id("module", "Examples::Nested");
    let work = id("function", "Examples::Nested::work(Any)");
    let use_nested = id("function", "Examples::use_nested(Any)");
    let build_qualified = id("function", "Examples::build_nested_constructor()");
    let choose_entry = id("function", "Examples::choose(Entry)");
    let choose_int = id("function", "Examples::choose(Int)");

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
            for symbol in [
                &ledgers,
                &ledger,
                &total,
                &add,
                &double,
                &examples,
                &entry,
                &abstract_entry,
                &copy_entry,
                &nested,
                &work,
                &choose_entry,
                &choose_int,
            ] {
                assert_eq!(
                    rows.iter()
                        .filter(|row| row["record_type"] == "symbol"
                            && row["id"] == *symbol
                            && row["language"] == "julia")
                        .count(),
                    1,
                    "{profile:?} {symbol}",
                );
            }
            assert!(
                !rows
                    .iter()
                    .any(|row| row["record_type"] == "symbol" && row["name"] == "quoted")
            );
            let targets = |kind: &str, source: &str| {
                rows.iter()
                    .filter(|row| row["type"] == kind && row["from_id"] == source)
                    .filter_map(|row| row["to_id"].as_str())
                    .collect::<BTreeSet<_>>()
            };
            for (owner, child) in [
                (&ledgers, &ledger),
                (&ledger, &total),
                (&ledgers, &add),
                (&examples, &nested),
                (&nested, &work),
                (&examples, &choose_entry),
                (&examples, &choose_int),
            ] {
                assert!(
                    targets("CONTAINS", owner).contains(child.as_str()),
                    "{profile:?} {owner} → {child}"
                );
            }
            for (relation, caller, target) in [
                ("CALLS", &double, &add),
                ("CALLS", &use_nested, &work),
                ("CONSTRUCTS", &double, &ledger),
                ("CONSTRUCTS", &copy_entry, &entry),
                ("CONSTRUCTS", &build_qualified, &entry),
                ("PARAM_TYPE", &add, &ledger),
                ("USES_TYPE", &add, &ledger),
                ("PARAM_TYPE", &copy_entry, &entry),
                ("RETURNS_TYPE", &copy_entry, &entry),
            ] {
                let expected = profile.relation_set().contains(&relation);
                assert_eq!(
                    targets(relation, caller),
                    if expected {
                        BTreeSet::from([target.as_str()])
                    } else {
                        BTreeSet::new()
                    },
                    "{profile:?} {caller} {relation} {target}",
                );
            }
            for (relation, caller) in [
                ("CALLS", "Examples::uncertain(Any)"),
                ("CALLS", "Examples::shadowed_namespace(Any)"),
                ("CALLS", "Examples::wrong_arity()"),
                ("CONSTRUCTS", "Examples::let_shadowed()"),
                ("CONSTRUCTS", "Examples::shadowed(Any)"),
                ("CONSTRUCTS", "Examples::reassigned()"),
            ] {
                assert!(
                    targets(relation, &id("function", caller)).is_empty(),
                    "{profile:?} {caller}"
                );
            }
        }
    }
    Ok(())
}

use anyhow::Result;
use memora_code::{CodeIndex, IndexProfile};
use rusqlite::Connection;
use serde_json::Value;
use std::{collections::BTreeSet, fs, process::Command};

#[test]
fn python_constructs_visible_classes_in_worktree_and_revision() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    for (path, src) in [
        (
            "model.py",
            r#"
class Ledger:
    def __init__(self):
        self.total = 0

    def add(self, amount):
        return self.total + amount

class Outer:
    class Entry:
        pass

    @staticmethod
    def factory():
        class Hidden:
            pass
        return Hidden

class Duplicate:
    pass

class Duplicate:
    pass

def ledger_double(amount):
    ledger = Ledger()
    return ledger.add(amount) * 2

def nested():
    class Entry:
        pass
    return Entry()

def called_before_definition():
    value = Entry()
    class Entry:
        pass
    return value

def ambiguous():
    return Duplicate()

def shadowed_by_function():
    def Ledger():
        return 1
    return Ledger()

def shadowed_by_assignment():
    Ledger = lambda: 1
    return Ledger()

def shadowed_by_local_import():
    from unknown import Ledger
    return Ledger()

def shadowed_by_lambda():
    return (lambda Ledger: Ledger())(str)

class Group:
    class Inner:
        pass
    def invalid_method(self):
        return Inner()
"#,
        ),
        ("other.py", "class Ledger:\n    pass\n"),
        (
            "wildcard.py",
            "from unknown import *\nclass Ledger: pass\ndef build(): return Ledger()\n",
        ),
        ("pkg/__init__.py", ""),
        ("pkg/data.py", "class Ledger:\n    pass\n"),
        (
            "client.py",
            r#"
from model import Ledger as BooksLedger
from model import Outer as Group
import model as books
import pkg.data

def imported():
    return BooksLedger()

def through_module():
    return books.Ledger()

def through_path():
    return pkg.data.Ledger()

def nested_attribute():
    return Group.Entry()

def function_attribute():
    return Group.factory.Hidden()

def shadowed_parameter(BooksLedger):
    return BooksLedger()

def shadowed_module(books):
    return books.Ledger()

def unbound():
    return Ledger()

def ordinary_factory():
    return 1

def calls_factory():
    return ordinary_factory()
"#,
        ),
        (
            "ambiguous.py",
            r#"
from model import Ledger
from other import Ledger

def ambiguous():
    return Ledger()
"#,
        ),
        (
            "unknown.py",
            r#"
from external import Ledger

class Ledger:
    pass

def uncertain():
    return Ledger()
"#,
        ),
    ] {
        let source = root.join(path);
        fs::create_dir_all(source.parent().unwrap())?;
        fs::write(source, src)?;
    }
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
            "fixtures",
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
    let id = |file, kind, name| format!("compound-v1:{file}:{kind}:{name}");
    let ledger = id("model.py", "type", "Ledger");
    let class = |file, name| id(file, "type", name);
    let function = |file, name| id(file, "function", name);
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
                    .map(str::to_owned)
                    .collect::<BTreeSet<_>>()
            };
            let construct = if profile == IndexProfile::SyntaxOnly {
                BTreeSet::new()
            } else {
                [
                    (function("model.py", "ledger_double"), ledger.clone()),
                    (
                        function("model.py", "nested"),
                        class("model.py", "nested::Entry"),
                    ),
                    (function("client.py", "imported"), ledger.clone()),
                    (function("client.py", "through_module"), ledger.clone()),
                    (
                        function("client.py", "through_path"),
                        class("pkg/data.py", "Ledger"),
                    ),
                    (
                        function("client.py", "nested_attribute"),
                        class("model.py", "Outer::Entry"),
                    ),
                ]
                .into_iter()
                .collect()
            };
            let actual: BTreeSet<_> = rows
                .iter()
                .filter(|row| row["type"] == "CONSTRUCTS")
                .map(|row| {
                    (
                        row["from_id"].as_str().unwrap().to_owned(),
                        row["to_id"].as_str().unwrap().to_owned(),
                    )
                })
                .collect();
            assert_eq!(actual, construct, "{profile:?}");
            assert!(!targets("CALLS", &function("model.py", "ledger_double")).contains(&ledger));
            if profile == IndexProfile::Full {
                assert_eq!(
                    targets("CALLS", &function("model.py", "ledger_double")),
                    BTreeSet::from([function("model.py", "Ledger::add")])
                );
            }
            if profile != IndexProfile::SyntaxOnly {
                assert_eq!(
                    targets("CALLS", &function("client.py", "calls_factory")),
                    BTreeSet::from([function("client.py", "ordinary_factory")])
                );
            }
        }
    }
    Ok(())
}

use anyhow::Result;
use memora_code::{ChangeSet, diff_sources};
use std::collections::BTreeSet;

type Key = (String, String, String);

struct Case {
    before: Vec<(&'static str, &'static str)>,
    after: Vec<(&'static str, &'static str)>,
    expected: Vec<(&'static str, &'static str, &'static str)>,
}

fn keys(set: &ChangeSet) -> BTreeSet<Key> {
    set.files
        .iter()
        .flat_map(|file| {
            file.changes.iter().map(|change| {
                (
                    change.kind.clone(),
                    change.symbol_kind.clone(),
                    change.name.clone(),
                )
            })
        })
        .collect()
}

fn cases() -> Vec<Case> {
    vec![
        Case {
            before: vec![(
                "lib.rs",
                "fn keep() {\n    1;\n}\nfn work() {\n    keep();\n}\n",
            )],
            after: vec![(
                "lib.rs",
                "fn keep() {\n    1;\n}\nfn work() {\n    keep();\n}\nfn added() {\n    2;\n}\n",
            )],
            expected: vec![("added", "function", "added")],
        },
        Case {
            before: vec![("lib.rs", "fn keep() {\n    1;\n}\nfn gone() {\n    2;\n}\n")],
            after: vec![("lib.rs", "fn keep() {\n    1;\n}\n")],
            expected: vec![("removed", "function", "gone")],
        },
        Case {
            before: vec![(
                "lib.rs",
                "fn old_name() {\n    work();\n}\nfn work() {\n    1;\n}\n",
            )],
            after: vec![(
                "lib.rs",
                "fn new_name() {\n    work();\n}\nfn work() {\n    1;\n}\n",
            )],
            expected: vec![("renamed", "function", "new_name")],
        },
        Case {
            before: vec![
                ("a.rs", "fn travel() {\n    1;\n}\n"),
                ("b.rs", "fn stay() {\n    2;\n}\n"),
            ],
            after: vec![
                ("a.rs", "fn stay_placeholder() {\n    0;\n}\n"),
                ("b.rs", "fn stay() {\n    2;\n}\nfn travel() {\n    1;\n}\n"),
            ],
            expected: vec![
                ("moved", "function", "travel"),
                ("added", "function", "stay_placeholder"),
            ],
        },
        Case {
            before: vec![("lib.rs", "fn greet(name: &str) {\n    let _ = name;\n}\n")],
            after: vec![(
                "lib.rs",
                "fn greet(name: &str, excited: bool) {\n    let _ = name;\n}\n",
            )],
            expected: vec![("signature_changed", "function", "greet")],
        },
        Case {
            before: vec![("lib.rs", "trait T {\n    fn f(a: i32, b: u8);\n}\n")],
            after: vec![("lib.rs", "trait T {\n    fn f(a: i32, b: u16);\n}\n")],
            expected: vec![
                ("signature_changed", "function", "T::f"),
                ("body_changed", "interface", "T"),
            ],
        },
        Case {
            before: vec![("lib.rs", "fn greet() {\n    let _ = \"a b\";\n}\n")],
            after: vec![("lib.rs", "fn greet() {\n    let _ = \"a  b\";\n}\n")],
            expected: vec![("body_changed", "function", "greet")],
        },
        Case {
            before: vec![(
                "app.ts",
                "export function keep() {\n  return 1;\n}\nexport function work() {\n  return keep();\n}\n",
            )],
            after: vec![(
                "app.ts",
                "export function keep() {\n  return 2;\n}\nexport function work() {\n  return keep();\n}\n",
            )],
            expected: vec![("body_changed", "function", "keep")],
        },
        Case {
            before: vec![(
                "api.ts",
                "interface Api {\n  greet(name: string): void;\n}\n",
            )],
            after: vec![(
                "api.ts",
                "interface Api {\n  greet(name: string, excited: boolean): void;\n}\n",
            )],
            expected: vec![
                ("signature_changed", "function", "Api.greet"),
                ("body_changed", "interface", "Api"),
            ],
        },
        Case {
            before: vec![("app.ts", "const greet = (name: string) => name;\n")],
            after: vec![(
                "app.ts",
                "const greet = (name: string, excited: boolean) => name;\n",
            )],
            expected: vec![("signature_changed", "function", "greet")],
        },
        Case {
            before: vec![(
                "app.py",
                "def keep():\n    return 1\ndef work():\n    return keep()\n",
            )],
            after: vec![(
                "app.py",
                "def keep():\n    return 1\ndef work():\n    return keep() + 1\n",
            )],
            expected: vec![("body_changed", "function", "work")],
        },
        Case {
            before: vec![("app.py", "def old_name():\n    return 1\n")],
            after: vec![("app.py", "def new_name():\n    return 1\n")],
            expected: vec![("renamed", "function", "new_name")],
        },
        Case {
            before: vec![(
                "lib.rs",
                "fn fact(n: u64) -> u64 {\n    if n <= 1 { 1 } else { n * fact(n - 1) }\n}\n",
            )],
            after: vec![(
                "lib.rs",
                "fn factorial(n: u64) -> u64 {\n    if n <= 1 { 1 } else { n * factorial(n - 1) }\n}\n",
            )],
            expected: vec![("renamed", "function", "factorial")],
        },
        Case {
            before: vec![
                ("a.rs", "fn travel() {\n    1;\n}\n"),
                ("b.rs", "fn stay() {\n    2;\n}\n"),
            ],
            after: vec![
                ("a.rs", "fn placeholder() {\n    0;\n}\n"),
                (
                    "b.rs",
                    "fn stay() {\n    2;\n}\nfn journey() {\n    1;\n}\n",
                ),
            ],
            expected: vec![
                ("moved", "function", "journey"),
                ("added", "function", "placeholder"),
            ],
        },
        Case {
            before: vec![(
                "lib.rs",
                "trait T {\n    fn f(&self);\n}\nstruct S;\nimpl S {\n    fn f(&self) {}\n}\n",
            )],
            after: vec![(
                "lib.rs",
                "trait T {\n    fn f(&self, n: i32);\n}\nstruct S;\nimpl S {\n    fn f(&self, n: i32) {}\n}\n",
            )],
            expected: vec![
                ("signature_changed", "function", "T::f"),
                ("signature_changed", "function", "S::f"),
                ("body_changed", "interface", "T"),
            ],
        },
    ]
}

fn root_commit_fixture() -> Result<ChangeSet> {
    use memora_code::CodeIndex;
    use rusqlite::Connection;
    use std::{fs, path::Path, process::Command};

    fn git(root: &Path, args: &[&str]) {
        assert!(
            Command::new("git")
                .current_dir(root)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }

    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    git(root, &["init", "-q"]);
    git(root, &["config", "user.email", "dev@example.com"]);
    git(root, &["config", "user.name", "dev"]);
    fs::write(root.join("lib.rs"), "fn root_marker() {\n    1;\n}\n")?;
    git(root, &["add", "."]);
    git(root, &["commit", "-q", "-m", "root"]);
    let root = root.canonicalize()?;
    let db = Connection::open_in_memory()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    let (_info, set) = index.commit_change("HEAD")?;
    Ok(set)
}

#[test]
fn labeled_fixture_precision_and_recall() -> Result<()> {
    let mut tp = 0usize;
    let mut fp = 0usize;
    let mut fn_ = 0usize;
    for case in cases() {
        let predicted = keys(&diff_sources(&case.before, &case.after)?);
        let expected = case
            .expected
            .iter()
            .map(|(k, s, n)| (k.to_string(), s.to_string(), n.to_string()))
            .collect::<BTreeSet<_>>();
        tp += predicted.intersection(&expected).count();
        fp += predicted.difference(&expected).count();
        fn_ += expected.difference(&predicted).count();
    }
    let precision = if tp + fp == 0 {
        1.0
    } else {
        tp as f64 / (tp + fp) as f64
    };
    let recall = if tp + fn_ == 0 {
        1.0
    } else {
        tp as f64 / (tp + fn_) as f64
    };
    println!(
        "EVAL_METRICS {{\"tp\":{tp},\"fp\":{fp},\"fn\":{fn_},\"precision\":{precision},\"recall\":{recall}}}"
    );
    assert_eq!(fp, 0, "false positives in labeled fixtures");
    assert_eq!(fn_, 0, "false negatives in labeled fixtures");
    let root = root_commit_fixture()?;
    assert!(
        root.files
            .iter()
            .flat_map(|file| &file.changes)
            .any(|change| change.kind == "added" && change.name == "root_marker"),
        "root commit must report introduced symbols: {root:?}"
    );
    Ok(())
}

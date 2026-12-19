use anyhow::Result;
use memora_code::{ChangeSet, diff_sources};
use std::collections::BTreeSet;

fn kinds(set: &ChangeSet) -> BTreeSet<(String, String, String)> {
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

fn assert_exact(set: &ChangeSet, expected: &[(&str, &str, &str)]) {
    let got = kinds(set);
    let want = expected
        .iter()
        .map(|(k, s, n)| (k.to_string(), s.to_string(), n.to_string()))
        .collect::<BTreeSet<_>>();
    assert_eq!(got, want, "precision/recall mismatch: {set:?}");
    let extracted = set
        .files
        .iter()
        .flat_map(|f| &f.changes)
        .filter(|c| c.provenance == memora_code::Provenance::Extracted)
        .count();
    assert!(extracted > 0 || set.files.is_empty());
}

#[test]
fn rust_fixture_suite_is_exact() -> Result<()> {
    let added = diff_sources(
        &[("lib.rs", "fn keep() {\n    1;\n}\n")],
        &[(
            "lib.rs",
            "fn keep() {\n    1;\n}\nfn added() {\n    2;\n}\n",
        )],
    )?;
    assert_exact(&added, &[("added", "function", "added")]);

    let removed = diff_sources(
        &[("lib.rs", "fn keep() {\n    1;\n}\nfn gone() {\n    2;\n}\n")],
        &[("lib.rs", "fn keep() {\n    1;\n}\n")],
    )?;
    assert_exact(&removed, &[("removed", "function", "gone")]);

    let renamed = diff_sources(
        &[("lib.rs", "fn old_name() {\n    work();\n}\nfn work() {}\n")],
        &[("lib.rs", "fn new_name() {\n    work();\n}\nfn work() {}\n")],
    )?;
    assert_exact(&renamed, &[("renamed", "function", "new_name")]);

    let moved = diff_sources(
        &[
            ("a.rs", "fn travel() {\n    1;\n}\n"),
            ("b.rs", "fn stay() {\n    2;\n}\n"),
        ],
        &[
            ("a.rs", "fn stay_placeholder() {\n    0;\n}\n"),
            ("b.rs", "fn stay() {\n    2;\n}\nfn travel() {\n    1;\n}\n"),
        ],
    )?;
    assert_exact(
        &moved,
        &[
            ("moved", "function", "travel"),
            ("added", "function", "stay_placeholder"),
        ],
    );
    assert!(
        moved.files.iter().flat_map(|f| &f.changes).any(|c| {
            c.kind == "moved"
                && c.old_path.as_deref() == Some("a.rs")
                && c.new_path.as_deref() == Some("b.rs")
        }),
        "{moved:?}"
    );

    let signature = diff_sources(
        &[("lib.rs", "fn greet(name: &str) {\n    let _ = name;\n}\n")],
        &[(
            "lib.rs",
            "fn greet(name: &str, excited: bool) {\n    let _ = name;\n}\n",
        )],
    )?;
    assert_exact(&signature, &[("signature_changed", "function", "greet")]);

    let body = diff_sources(
        &[("lib.rs", "fn greet(name: &str) {\n    let _ = name;\n}\n")],
        &[(
            "lib.rs",
            "fn greet(name: &str) {\n    let _ = name.len();\n}\n",
        )],
    )?;
    assert_exact(&body, &[("body_changed", "function", "greet")]);

    let shifted = diff_sources(
        &[("lib.rs", "fn greet() {\n    1;\n}\n")],
        &[("lib.rs", "\n\nfn greet() {\n    1;\n}\n")],
    )?;
    assert!(
        shifted.files.iter().all(|f| f.changes.is_empty()),
        "line shifts must keep identity: {shifted:?}"
    );

    let multiline = diff_sources(
        &[(
            "lib.rs",
            "fn greet(\n    name: &str,\n) {\n    let _ = name;\n}\n",
        )],
        &[(
            "lib.rs",
            "fn greet(\n    name: &str,\n    excited: bool,\n) {\n    let _ = name;\n}\n",
        )],
    )?;
    assert_exact(&multiline, &[("signature_changed", "function", "greet")]);

    let literal = diff_sources(
        &[("lib.rs", "fn greet() {\n    let _ = \"a b\";\n}\n")],
        &[("lib.rs", "fn greet() {\n    let _ = \"a  b\";\n}\n")],
    )?;
    assert_exact(&literal, &[("body_changed", "function", "greet")]);
    Ok(())
}

#[test]
fn typescript_and_javascript_fixture_suite_is_exact() -> Result<()> {
    let added = diff_sources(
        &[("app.ts", "export function keep() {\n  return 1;\n}\n")],
        &[(
            "app.ts",
            "export function keep() {\n  return 1;\n}\nexport function added() {\n  return 2;\n}\n",
        )],
    )?;
    assert_exact(&added, &[("added", "function", "added")]);

    let renamed = diff_sources(
        &[(
            "app.js",
            "function oldName() {\n  return work();\n}\nfunction work() { return 1; }\n",
        )],
        &[(
            "app.js",
            "function newName() {\n  return work();\n}\nfunction work() { return 1; }\n",
        )],
    )?;
    assert_exact(&renamed, &[("renamed", "function", "newName")]);

    let signature = diff_sources(
        &[(
            "app.ts",
            "export function greet(name: string) {\n  return name;\n}\n",
        )],
        &[(
            "app.ts",
            "export function greet(name: string, excited: boolean) {\n  return name;\n}\n",
        )],
    )?;
    assert_exact(&signature, &[("signature_changed", "function", "greet")]);

    let body = diff_sources(
        &[("app.js", "function greet(name) {\n  return name;\n}\n")],
        &[(
            "app.js",
            "function greet(name) {\n  return name.trim();\n}\n",
        )],
    )?;
    assert_exact(&body, &[("body_changed", "function", "greet")]);

    let removed = diff_sources(
        &[(
            "app.ts",
            "export function keep() {\n  return 1;\n}\nexport function gone() {\n  return 2;\n}\n",
        )],
        &[("app.ts", "export function keep() {\n  return 1;\n}\n")],
    )?;
    assert_exact(&removed, &[("removed", "function", "gone")]);

    let moved = diff_sources(
        &[
            ("a.ts", "export function travel() {\n  return 1;\n}\n"),
            ("b.ts", "export function stay() {\n  return 2;\n}\n"),
        ],
        &[
            ("a.ts", "export function other() {\n  return 0;\n}\n"),
            (
                "b.ts",
                "export function stay() {\n  return 2;\n}\nexport function travel() {\n  return 1;\n}\n",
            ),
        ],
    )?;
    assert_exact(
        &moved,
        &[
            ("moved", "function", "travel"),
            ("added", "function", "other"),
        ],
    );
    Ok(())
}

#[test]
fn python_fixture_suite_is_exact() -> Result<()> {
    let added = diff_sources(
        &[("app.py", "def keep():\n    return 1\n")],
        &[(
            "app.py",
            "def keep():\n    return 1\ndef added():\n    return 2\n",
        )],
    )?;
    assert_exact(&added, &[("added", "function", "added")]);

    let removed = diff_sources(
        &[(
            "app.py",
            "def keep():\n    return 1\ndef gone():\n    return 2\n",
        )],
        &[("app.py", "def keep():\n    return 1\n")],
    )?;
    assert_exact(&removed, &[("removed", "function", "gone")]);

    let renamed = diff_sources(
        &[(
            "app.py",
            "def old_name():\n    return work()\ndef work():\n    return 1\n",
        )],
        &[(
            "app.py",
            "def new_name():\n    return work()\ndef work():\n    return 1\n",
        )],
    )?;
    assert_exact(&renamed, &[("renamed", "function", "new_name")]);

    let signature = diff_sources(
        &[("app.py", "def greet(name):\n    return name\n")],
        &[("app.py", "def greet(name, excited):\n    return name\n")],
    )?;
    assert_exact(&signature, &[("signature_changed", "function", "greet")]);

    let body = diff_sources(
        &[("app.py", "def greet(name):\n    return name\n")],
        &[("app.py", "def greet(name):\n    return name.strip()\n")],
    )?;
    assert_exact(&body, &[("body_changed", "function", "greet")]);

    let moved = diff_sources(
        &[
            ("a.py", "def travel():\n    return 1\n"),
            ("b.py", "def stay():\n    return 2\n"),
        ],
        &[
            ("a.py", "def other():\n    return 0\n"),
            (
                "b.py",
                "def stay():\n    return 2\ndef travel():\n    return 1\n",
            ),
        ],
    )?;
    assert_exact(
        &moved,
        &[
            ("moved", "function", "travel"),
            ("added", "function", "other"),
        ],
    );
    Ok(())
}

#[test]
fn fixture_precision_and_recall_are_complete() -> Result<()> {
    rust_fixture_suite_is_exact()?;
    typescript_and_javascript_fixture_suite_is_exact()?;
    python_fixture_suite_is_exact()?;
    Ok(())
}

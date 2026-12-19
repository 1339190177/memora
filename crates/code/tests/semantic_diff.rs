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

    let self_call_to_underscore = diff_sources(
        &[("app.js", "function f() {\n  return f();\n}\n")],
        &[("app.js", "function f() {\n  return _();\n}\n")],
    )?;
    assert_exact(
        &self_call_to_underscore,
        &[("body_changed", "function", "f")],
    );

    let recursive = diff_sources(
        &[(
            "lib.rs",
            "fn fact(n: u64) -> u64 {\n    if n <= 1 { 1 } else { n * fact(n - 1) }\n}\n",
        )],
        &[(
            "lib.rs",
            "fn factorial(n: u64) -> u64 {\n    if n <= 1 { 1 } else { n * factorial(n - 1) }\n}\n",
        )],
    )?;
    assert_exact(&recursive, &[("renamed", "function", "factorial")]);

    let same_name_local = diff_sources(
        &[(
            "lib.rs",
            "fn keep() {\n    1;\n}\nfn get() -> i32 {\n    let get = 1;\n    get\n}\n",
        )],
        &[(
            "lib.rs",
            "fn keep() {\n    1;\n}\nfn set() -> i32 {\n    let set = 1;\n    set\n}\n",
        )],
    )?;
    assert_exact(
        &same_name_local,
        &[("removed", "function", "get"), ("added", "function", "set")],
    );

    let moved_renamed = diff_sources(
        &[
            ("a.rs", "fn travel() {\n    1;\n}\n"),
            ("b.rs", "fn stay() {\n    2;\n}\n"),
        ],
        &[
            ("a.rs", "fn placeholder() {\n    0;\n}\n"),
            (
                "b.rs",
                "fn stay() {\n    2;\n}\nfn journey() {\n    1;\n}\n",
            ),
        ],
    )?;
    assert_exact(
        &moved_renamed,
        &[
            ("moved", "function", "journey"),
            ("added", "function", "placeholder"),
        ],
    );
    assert!(
        moved_renamed
            .files
            .iter()
            .flat_map(|f| &f.changes)
            .any(|c| {
                c.kind == "moved"
                    && c.old_name.as_deref() == Some("travel")
                    && c.new_name.as_deref() == Some("journey")
                    && c.old_path.as_deref() == Some("a.rs")
                    && c.new_path.as_deref() == Some("b.rs")
            }),
        "{moved_renamed:?}"
    );

    let ambiguous_move = diff_sources(
        &[
            ("a.rs", "fn a() {\n    1;\n}\n"),
            ("b.rs", "fn b() {\n    1;\n}\n"),
            ("c.rs", "fn stay() {\n    2;\n}\n"),
        ],
        &[
            ("a.rs", "fn gone_a() {\n    0;\n}\n"),
            ("b.rs", "fn gone_b() {\n    3;\n}\n"),
            ("c.rs", "fn stay() {\n    2;\n}\nfn c() {\n    1;\n}\n"),
        ],
    )?;
    assert!(
        ambiguous_move
            .files
            .iter()
            .flat_map(|f| &f.changes)
            .all(|c| c.kind != "moved"),
        "ambiguous identical bodies must not invent a move: {ambiguous_move:?}"
    );

    let duplicate_methods = diff_sources(
        &[(
            "lib.rs",
            "trait T {\n    fn f(&self);\n}\nstruct S;\nimpl S {\n    fn f(&self) {}\n}\n",
        )],
        &[(
            "lib.rs",
            "trait T {\n    fn f(&self, n: i32);\n}\nstruct S;\nimpl S {\n    fn f(&self, n: i32) {}\n}\n",
        )],
    )?;
    assert_exact(
        &duplicate_methods,
        &[
            ("signature_changed", "function", "T::f"),
            ("signature_changed", "function", "S::f"),
            ("body_changed", "interface", "T"),
        ],
    );

    let literal = diff_sources(
        &[("lib.rs", "fn greet() {\n    let _ = \"a b\";\n}\n")],
        &[("lib.rs", "fn greet() {\n    let _ = \"a  b\";\n}\n")],
    )?;
    assert_exact(&literal, &[("body_changed", "function", "greet")]);

    let trait_sig = diff_sources(
        &[("lib.rs", "trait T {\n    fn f(a: i32, b: u8);\n}\n")],
        &[("lib.rs", "trait T {\n    fn f(a: i32, b: u16);\n}\n")],
    )?;
    assert_exact(
        &trait_sig,
        &[
            ("signature_changed", "function", "T::f"),
            ("body_changed", "interface", "T"),
        ],
    );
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

    let method = diff_sources(
        &[(
            "api.ts",
            "interface Api {\n  greet(name: string): void;\n}\n",
        )],
        &[(
            "api.ts",
            "interface Api {\n  greet(name: string, excited: boolean): void;\n}\n",
        )],
    )?;
    assert_exact(
        &method,
        &[
            ("signature_changed", "function", "Api.greet"),
            ("body_changed", "interface", "Api"),
        ],
    );

    let arrow = diff_sources(
        &[("app.ts", "const greet = (name: string) => name;\n")],
        &[(
            "app.ts",
            "const greet = (name: string, excited: boolean) => name;\n",
        )],
    )?;
    assert_exact(&arrow, &[("signature_changed", "function", "greet")]);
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
fn duplicate_symbols_in_one_file_are_not_dropped() -> Result<()> {
    let set = diff_sources(
        &[(
            "dup.js",
            "function twin() {\n  return 1;\n}\nfunction twin() {\n  return 2;\n}\n",
        )],
        &[(
            "dup.js",
            "function twin() {\n  return 1;\n}\nfunction twin() {\n  return 3;\n}\n",
        )],
    )?;
    let bodies = set
        .files
        .iter()
        .flat_map(|f| &f.changes)
        .filter(|c| c.kind == "body_changed" && c.name == "twin")
        .count();
    assert_eq!(bodies, 1, "{set:?}");
    Ok(())
}

#[test]
fn fixture_precision_and_recall_are_complete() -> Result<()> {
    rust_fixture_suite_is_exact()?;
    typescript_and_javascript_fixture_suite_is_exact()?;
    python_fixture_suite_is_exact()?;
    Ok(())
}

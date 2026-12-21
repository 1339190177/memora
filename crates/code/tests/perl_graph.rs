use anyhow::Result;
use memora_code::{CodeIndex, IndexProfile};
use rusqlite::Connection;
use serde_json::Value;
use std::{collections::BTreeSet, fs, process::Command};

#[test]
fn perl_packages_and_explicit_calls_match_in_worktree_and_commit() -> Result<()> {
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
    let fixture = "Ledger.pl";
    let scopes = "Scopes.PM";
    let other = "Other.pm";
    fs::write(root.join(fixture), include_str!("fixtures/perl/Ledger.pl"))?;
    fs::write(
        root.join(scopes),
        r#"
package Company::Book;
sub attach { Ledger::add() }
sub local { attach() }
sub explicit { 'Ledger'->new() }
sub method { __PACKAGE__->attach() }
sub dynamic { my ($class) = @_; $class->new() }
sub indirect { my ($method) = @_; Ledger->$method() }
sub absolute { ::ledger_double() }
sub dup { Shared::same() }
sub ambiguous { Ledger->new() }
sub Ledger { 'SomethingElse' }
sub with_lexical {
    my sub attach { 1 }
    attach()
}
sub qualified { Company::Book::attach() }
sub anonymous { my $callback = sub { Ledger::add() }; }
package Temporary {
    sub inside { helper() }
    sub helper { Company::Book::attach() }
}
sub after { attach() }
package Company::Book;
sub fresh { explicit() }
package Shared;
sub same { 1 }
"#,
    )?;
    fs::write(root.join(other), "package Shared; sub same { 2 }\n")?;
    git(&["add", "."])?;
    git(&[
        "-c",
        "user.name=Perl Graph test",
        "-c",
        "user.email=graph@example.com",
        "commit",
        "-qm",
        "Perl fixtures",
    ])?;

    let db = Connection::open_in_memory()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    assert!(
        CodeIndex::capabilities()
            .semantic_languages
            .iter()
            .any(|name| name == "perl")
    );
    let function = |path, name| format!("compound-v1:{path}:function:{name}");
    let module = |path, name| format!("compound-v1:{path}:module:{name}");
    let constructor = function(fixture, "Ledger::new");
    let addition = function(fixture, "Ledger::add");
    let double = function(fixture, "main::ledger_double");
    let attach = function(scopes, "Company::Book::attach");
    let origin = format!("file:{fixture}");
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
                    .filter(|row| {
                        row["to_id"]
                            .as_str()
                            .is_some_and(|id| id.starts_with("compound-v1:"))
                    })
                    .map(|row| row["to_id"].as_str().unwrap())
                    .collect::<BTreeSet<_>>()
            };
            for symbol in [
                &module(fixture, "Ledger"),
                &module(fixture, "main"),
                &constructor,
                &addition,
                &double,
            ] {
                assert!(
                    rows.iter()
                        .any(|row| row["id"] == symbol.as_str() && row["language"] == "perl"),
                    "{profile:?} missing {symbol}"
                );
                assert!(targets("DEFINES", &origin).contains(symbol.as_str()));
            }
            for (owner, children) in [
                (
                    module(fixture, "Ledger"),
                    BTreeSet::from([constructor.as_str(), addition.as_str()]),
                ),
                (module(fixture, "main"), BTreeSet::from([double.as_str()])),
                (
                    module(scopes, "Temporary"),
                    BTreeSet::from([
                        "compound-v1:Scopes.PM:function:Temporary::inside",
                        "compound-v1:Scopes.PM:function:Temporary::helper",
                    ]),
                ),
                (
                    format!("{}#2", module(scopes, "Company::Book")),
                    BTreeSet::from(["compound-v1:Scopes.PM:function:Company::Book::fresh"]),
                ),
            ] {
                assert_eq!(targets("CONTAINS", &owner), children, "{profile:?} {owner}");
            }
            for (source, expected) in [
                (double.clone(), Some(constructor.as_str())),
                (attach.clone(), Some(addition.as_str())),
                (
                    function(scopes, "Company::Book::absolute"),
                    Some(double.as_str()),
                ),
                (
                    function(scopes, "Company::Book::explicit"),
                    Some(constructor.as_str()),
                ),
                (
                    function(scopes, "Company::Book::method"),
                    Some(attach.as_str()),
                ),
                (
                    function(scopes, "Company::Book::qualified"),
                    Some(attach.as_str()),
                ),
                (
                    function(scopes, "Company::Book::fresh"),
                    Some("compound-v1:Scopes.PM:function:Company::Book::explicit"),
                ),
                (
                    function(scopes, "Temporary::inside"),
                    Some("compound-v1:Scopes.PM:function:Temporary::helper"),
                ),
                (
                    function(scopes, "Company::Book::local"),
                    Some(attach.as_str()),
                ),
                (
                    function(scopes, "Company::Book::after"),
                    Some(attach.as_str()),
                ),
                (function(scopes, "Company::Book::dynamic"), None),
                (function(scopes, "Company::Book::indirect"), None),
                (function(scopes, "Company::Book::dup"), None),
                (function(scopes, "Company::Book::ambiguous"), None),
                (function(scopes, "Company::Book::with_lexical"), None),
                (function(scopes, "Company::Book::anonymous"), None),
            ] {
                let mut expected = expected.into_iter().collect::<BTreeSet<_>>();
                if profile == IndexProfile::SyntaxOnly {
                    expected.clear();
                }
                assert_eq!(
                    targets("CALLS", &source),
                    expected,
                    "{profile:?} {source}\n{snapshot}"
                );
            }
        }
    }
    Ok(())
}

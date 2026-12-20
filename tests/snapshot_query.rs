#![cfg(feature = "cli")]

use serde_json::Value;
use std::{fs, process::Command};

const COMPACT: &str = concat!(
    r#"["h",1,{"schema_version":"1.6"}]"#,
    "\n",
    r#"["d",1,["z:id","a:id","invoke","pkg::invoke","CALLS","example.rs","compound-v1","function","site","EVIDENCE_TRUNCATED","old_alias"]]"#,
    "\n",
    r#"["s",1,7,8,3,4,6,3,4,0,0,0,0,[11]]"#,
    "\n",
    r#"["s",2,7,8,3,4,6,1,1,0,0,0,0,[]]"#,
    "\n",
    r#"["r",1,2,5,0.9,0,0,0,0,[[9,6,3,3,0]],[10],2]"#,
    "\n",
    r#"["m",{}]"#,
    "\n",
);

#[test]
fn compact_query_validates_the_artifact_before_emitting_matches() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    fs::create_dir(temp.path().join("outside-repo"))?;
    let snapshot = temp.path().join("compact.ndjson");
    let run_query = |data: &str| -> anyhow::Result<_> {
        fs::write(&snapshot, data)?;
        Ok(Command::new(env!("CARGO_BIN_EXE_memora"))
            .current_dir(temp.path().join("outside-repo"))
            .args([
                "--db",
                temp.path().join("missing/db.sqlite").to_str().unwrap(),
            ])
            .args([
                "code",
                "snapshot-query",
                "--input",
                snapshot.to_str().unwrap(),
            ])
            .args([
                "--symbol",
                "invoke",
                "--from",
                "z:id",
                "--relation",
                "calls",
                "--format",
                "ndjson",
            ])
            .output()?)
    };
    let valid = run_query(&format!("\u{feff}{COMPACT}"))?;
    assert!(valid.status.success(), "{:?}", valid);
    assert!(valid.stderr.is_empty());
    assert!(!temp.path().join("missing").exists());
    let records: Vec<Value> = std::str::from_utf8(&valid.stdout)?
        .lines()
        .map(serde_json::from_str)
        .collect::<serde_json::Result<_>>()?;
    assert_eq!(records[0]["id"], "a:id");
    assert_eq!(records[1]["id"], "z:id");
    assert_eq!(records[1]["aliases"][0], "old_alias");
    assert_eq!(records[2]["evidence"][0]["start_line"], 3);
    assert_eq!(records[2]["evidence_dropped"], 2);

    let newer = COMPACT.replace("1.6", "1.99").replace(
        r#"["m",{}]"#,
        concat!(r#"["new_type",true]"#, "\n", r#"["m",{}]"#),
    );
    let output = run_query(&newer)?;
    assert!(output.status.success(), "{:?}", output);
    assert_eq!(output.stdout, valid.stdout);
    assert!(String::from_utf8_lossy(&output.stderr).contains("W_NEWER_SCHEMA_MINOR"));

    for (data, message) in [
        (
            COMPACT.replace("1.6", "2.0"),
            "unsupported compact snapshot schema major",
        ),
        (
            COMPACT.replace(r#"["h",1"#, r#"["h",2"#),
            "unsupported compact snapshot format version",
        ),
        (
            COMPACT.replace(r#"["m",{}]"#, r#"["r",1,2000,5,1.0,0,0,0,0,[],null]"#),
            "dictionary index",
        ),
        (COMPACT.replace("[10],2]", "[10],-2]"), "invalid field"),
        (
            COMPACT.lines().take(5).collect::<Vec<_>>().join("\n"),
            "missing its summary",
        ),
        (format!("{COMPACT}[]\n"), "data after its summary"),
    ] {
        let invalid = run_query(&data)?;
        assert!(!invalid.status.success());
        assert!(invalid.stdout.is_empty());
        assert!(
            String::from_utf8_lossy(&invalid.stderr).contains(message),
            "{invalid:?}"
        );
    }
    Ok(())
}

#[test]
fn saved_memora_relations_keep_their_provenance() -> anyhow::Result<()> {
    use memora::code::{CompactSnapshotQuery, query_compact_snapshot};
    for (provider, reason, resolution, expected) in [
        ("memora", "extracted", "local_scope", "EXTRACTED"),
        ("memora", "inferred", "receiver_type", "INFERRED"),
        ("memora", "ambiguous", "unique_name", "AMBIGUOUS"),
        ("other", "inferred", "exact", "EXTRACTED"),
    ] {
        let data = format!(
            r#"["h",1,{{"schema_version":"1.6","provider":"{provider}"}}]
["d",1,["a","b","CALLS","{reason}","{resolution}"]]
["r",1,2,3,0.95,4,0,5,0,[],[]]
["m",{{}}]"#
        );
        let query = CompactSnapshotQuery {
            from: Some("a"),
            ..Default::default()
        };
        let matches = query_compact_snapshot(data.as_bytes(), query)?;
        assert_eq!(matches.records[0]["provenance"], expected);
    }
    Ok(())
}

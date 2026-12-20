use anyhow::Result;
use memora_code::{CodeIndex, IndexProfile};
use rusqlite::Connection;
use serde_json::Value;
use std::{collections::BTreeSet, fs, process::Command};

#[test]
fn beam_calls_respect_module_arity_and_visibility() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    for (path, src) in [
        (
            "ledger.ex",
            r#"
defmodule Fixtures.Ledger do
  defstruct total: 0
  def add(0), do: zero()
  def add(value), do: positive(value)
  def add(ledger, amount), do: ledger.total + amount
  defp zero(), do: 0
  defp positive(value), do: value
  def double(amount), do: add(%Fixtures.Ledger{}, amount) * 2
  def piped(amount), do: amount |> add()
  def quoted() do
    quote do
      add(1)
    end
  end
end
"#,
        ),
        (
            "app.ex",
            r#"
defmodule Fixtures.App do
  alias Fixtures.Ledger, as: Account
  alias Fixtures.{Ledger}

  defmodule Nested do
    def nested(amount), do: __MODULE__.identity(amount)
    def identity(amount), do: amount
  end

  def run(amount) do
    Fixtures.Ledger.add(amount)
    Fixtures.Ledger.zero()
    Fixtures.Ledger.add()
  end

  def via_alias(amount), do: Account.add(amount)
  def via_group(amount), do: Ledger.add(amount)
  def via_nested(amount), do: Nested.nested(amount)
  def shadow(amount) do
    if amount do
      alias Elsewhere.Ledger, as: Account
      Account.add(amount, amount)
    end
    Account.add(amount)
  end
  def absolute(amount), do: Elixir.Account.add(amount, amount)
end
"#,
        ),
        (
            "account.ex",
            r#"
defmodule Account do
  def add(value), do: value
  def add(ledger, amount), do: ledger + amount
end
"#,
        ),
        (
            "ledger.erl",
            r#"
-module(ledger).
-export([add/2, double/1]).
-record(ledger, {total = 0}).
add([], Amount) -> empty(Amount);
add(Ledger, Amount) -> Ledger#ledger.total + Amount.
empty(Amount) -> Amount.
add(Amount) -> Amount.
double(Amount) -> add(#ledger{}, Amount) * 2.
"#,
        ),
        (
            "app.erl",
            r#"
-module(app).
-export([run/1]).
run(Amount) ->
    ledger:add([], Amount),
    ledger:add(Amount),
    ledger:empty(Amount),
    duplicate:unique(Amount),
    Mod = ledger,
    Mod:double(Amount).
"#,
        ),
        (
            "duplicate1.erl",
            "-module(duplicate).\n-export([unique/1]).\nunique(X) -> X.\n",
        ),
        (
            "duplicate2.erl",
            "-module(duplicate).\n-export([different/1]).\ndifferent(X) -> X.\n",
        ),
    ] {
        fs::write(root.join(path), src)?;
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
    let id = |path, kind, name| format!("compound-v1:{path}:{kind}:{name}");
    let function = |path, name| id(path, "function", name);
    let elixir_module = id("ledger.ex", "module", "Fixtures.Ledger");
    let erlang_module = id("ledger.erl", "module", "ledger");
    let erlang_record = id("ledger.erl", "type", "ledger::ledger");
    let elixir_add1 = function("ledger.ex", "Fixtures.Ledger::add/1");
    let elixir_add2 = function("ledger.ex", "Fixtures.Ledger::add/2");
    let erlang_add2 = function("ledger.erl", "ledger::add/2");
    let app = id("app.ex", "module", "Fixtures.App");
    let nested = id("app.ex", "module", "Fixtures.App::Nested");
    let nested_fn = function("app.ex", "Fixtures.App::Nested::nested/1");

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
            for (symbol, name, language) in [
                (&elixir_module, "Ledger", "elixir"),
                (&erlang_module, "ledger", "erlang"),
                (&erlang_record, "ledger", "erlang"),
                (&elixir_add1, "add", "elixir"),
                (&elixir_add2, "add", "elixir"),
                (&erlang_add2, "add", "erlang"),
            ] {
                assert_eq!(
                    rows.iter()
                        .filter(|row| {
                            row["record_type"] == "symbol"
                                && row["id"] == *symbol
                                && row["name"] == name
                                && row["language"] == language
                        })
                        .count(),
                    1,
                    "{profile:?} {symbol}",
                );
            }
            let targets = |kind: &str, source: &str| {
                rows.iter()
                    .filter(|row| row["type"] == kind && row["from_id"] == source)
                    .filter_map(|row| row["to_id"].as_str())
                    .map(str::to_owned)
                    .collect::<BTreeSet<_>>()
            };
            assert!(targets("CONTAINS", &elixir_module).contains(&elixir_add2));
            assert!(targets("CONTAINS", &app).contains(&nested));
            assert!(targets("CONTAINS", &nested).contains(&nested_fn));
            assert!(targets("CONTAINS", &erlang_module).contains(&erlang_record));
            assert!(targets("CONTAINS", &erlang_module).contains(&erlang_add2));
            assert!(targets("CONTAINS", &erlang_record).contains(&id(
                "ledger.erl",
                "field",
                "ledger::ledger::total"
            ),));
            for (caller, expected) in [
                (
                    function("ledger.ex", "Fixtures.Ledger::double/1"),
                    vec![elixir_add2.clone()],
                ),
                (
                    function("ledger.ex", "Fixtures.Ledger::piped/1"),
                    vec![elixir_add1.clone()],
                ),
                (function("ledger.ex", "Fixtures.Ledger::quoted/0"), vec![]),
                (
                    elixir_add1.clone(),
                    vec![
                        function("ledger.ex", "Fixtures.Ledger::zero/0"),
                        function("ledger.ex", "Fixtures.Ledger::positive/1"),
                    ],
                ),
                (
                    function("app.ex", "Fixtures.App::run/1"),
                    vec![elixir_add1.clone()],
                ),
                (
                    function("app.ex", "Fixtures.App::via_alias/1"),
                    vec![elixir_add1.clone()],
                ),
                (
                    function("app.ex", "Fixtures.App::via_group/1"),
                    vec![elixir_add1.clone()],
                ),
                (
                    function("app.ex", "Fixtures.App::shadow/1"),
                    vec![elixir_add1.clone()],
                ),
                (
                    function("app.ex", "Fixtures.App::via_nested/1"),
                    vec![nested_fn.clone()],
                ),
                (
                    nested_fn.clone(),
                    vec![function("app.ex", "Fixtures.App::Nested::identity/1")],
                ),
                (
                    function("app.ex", "Fixtures.App::absolute/1"),
                    vec![function("account.ex", "Account::add/2")],
                ),
                (
                    erlang_add2.clone(),
                    vec![function("ledger.erl", "ledger::empty/1")],
                ),
                (
                    function("ledger.erl", "ledger::double/1"),
                    vec![erlang_add2.clone()],
                ),
                (function("app.erl", "app::run/1"), vec![erlang_add2.clone()]),
            ] {
                let expected = if profile == IndexProfile::SyntaxOnly {
                    BTreeSet::new()
                } else {
                    expected.into_iter().collect()
                };
                assert_eq!(targets("CALLS", &caller), expected, "{profile:?} {caller}");
            }
        }
    }
    Ok(())
}

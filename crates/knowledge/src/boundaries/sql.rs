//! Deliberately small SQLite subset. Do not mine table names from literal
//! contents, UPSERT's DO UPDATE clause, or aliases of derived tables.
use std::collections::BTreeSet;

fn tokens(sql: &str) -> Vec<String> {
    let mut words = vec![];
    let mut it = sql.chars().peekable();
    while let Some(c) = it.next() {
        if c.is_whitespace() {
            continue;
        }
        let mut word = String::new();
        match c {
            '\'' | '"' | '[' | '`' => {
                let end = if c == '[' { ']' } else { c };
                loop {
                    let Some(ch) = it.next() else {
                        return vec![];
                    };
                    if ch == end && it.next_if_eq(&end).is_none() {
                        break;
                    }
                    word.push(ch);
                }
                if c == '\'' {
                    // Keep short enum-like tags, preserving case. Quoted
                    // contents never enter the keyword or identifier stream.
                    if word.len() > 48
                        || !word
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
                        || memora_storage::sensitive(&word)
                    {
                        word.clear()
                    }
                    word.insert(0, '\'');
                    words.push(word);
                    continue;
                } else {
                    word.insert(0, '"')
                }
            }
            _ if c.is_ascii_alphanumeric() || c == '_' => {
                word.push(c);
                while let Some(ch) = it.next_if(|c| c.is_ascii_alphanumeric() || *c == '_') {
                    word.push(ch)
                }
            }
            _ => word.push(c),
        }
        words.push(word.to_ascii_lowercase());
    }
    words
}

pub(super) fn tables(sql: &str) -> BTreeSet<(String, bool)> {
    let words = tokens(sql);
    let mut result = BTreeSet::new();
    let get = |i: usize| words.get(i).map_or("", String::as_str);
    let mut add = |mut i: usize, write| {
        if get(i + 1) == "." {
            i += 2
        }
        let name = get(i).trim_start_matches('"');
        if !name.is_empty()
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            && (write || get(i + 1) != "(")
        {
            result.insert((name.into(), write));
        }
    };
    let start = match get(0) {
        "delete" if get(1) == "from" => {
            add(2, true);
            3
        }
        "update" => {
            let i = if get(1) == "or" { 3 } else { 1 };
            add(i, true);
            i + 1
        }
        "insert" | "replace" => {
            let i = if get(1) == "or" { 3 } else { 1 };
            if get(i) == "into" {
                add(i + 1, true)
            }
            i + 2
        }
        "select" => 1,
        _ => return result,
    };
    for i in start..words.len() {
        if matches!(get(i), "from" | "join") && !(i > 0 && get(i - 1) == "distinct") {
            add(i + 1, false)
        }
    }
    result
}

// Only infer properties of the outer UPDATE. A nested SELECT, a quoted
// literal or one side of an OR is not a required precondition of the write.
#[derive(Default, Debug)]
pub(super) struct Update {
    pub fields: std::collections::BTreeMap<String, Assignment>,
    pub bindings: std::collections::BTreeMap<String, Vec<usize>>,
    pub non_null: BTreeSet<String>,
    pub filters: std::collections::BTreeMap<String, String>,
    pub ambiguous: BTreeSet<String>,
    pub opaque: bool,
    pub values: std::collections::BTreeMap<String, Vec<String>>,
    pub literals: std::collections::BTreeMap<String, String>,
}
#[derive(Debug, PartialEq)]
pub(super) enum Assignment {
    Increment,
    Slot(usize),
    Literal,
    Other,
}

fn column(s: &str) -> Option<String> {
    let id = s.trim_start_matches('"');
    (!id.is_empty()
        && id.as_bytes()[0].is_ascii_alphabetic()
        && id.bytes().all(|c| c == b'_' || c.is_ascii_alphanumeric()))
    .then(|| id.into())
}

fn split<'a>(words: &'a [&'a str], separator: &str) -> Option<Vec<&'a [&'a str]>> {
    let mut start = 0;
    let mut depth = 0i32;
    let mut out = vec![];
    for (i, word) in words.iter().enumerate() {
        match *word {
            "(" => depth += 1,
            ")" => {
                depth -= 1;
                if depth < 0 {
                    return None;
                }
            }
            "or" | "between" | "case" | "returning" if depth == 0 && separator == "and" => {
                return None;
            }
            s if depth == 0 && s == separator => {
                out.push(&words[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&words[start..]);
    (depth == 0).then_some(out)
}

fn tag(word: &str) -> Option<&str> {
    word.strip_prefix('\'').filter(|s| !s.is_empty())
}

fn predicate(expr: &[&str]) -> Option<&'static str> {
    match expr {
        ["=", "?"] => Some("parameter"),
        ["=", "?", n] if n.parse::<u32>().is_ok() => Some("parameter"),
        ["=", v]
            if v.starts_with('\'')
                || matches!(*v, "true" | "false")
                || v.parse::<i64>().is_ok() =>
        {
            Some("value")
        }
        ["in", "(", values @ .., ")"]
            if !values.is_empty()
                && values.iter().all(|v| {
                    v.starts_with('\'') || matches!(*v, "," | "?") || v.parse::<u32>().is_ok()
                }) =>
        {
            Some("value")
        }
        ["is", "null"] => Some("is_null"),
        ["is", "not", "null"] => Some("not_null"),
        [op @ ("<" | ">"), rest @ ..] => {
            match rest.strip_prefix(&["="]).unwrap_or(rest) {
                ["?"] => {}
                ["?", n] if n.parse::<u32>().is_ok() => {}
                _ => return None,
            }
            Some(if *op == "<" {
                "upper_bound"
            } else {
                "lower_bound"
            })
        }
        _ => None,
    }
}

// SQLite allocates anonymous slots after the highest numbered slot so far,
// including those inside other assignments and subqueries.
fn slots(words: &[&str], next: &mut usize) -> Option<Vec<usize>> {
    let mut result = vec![];
    for (idx, token) in words.iter().enumerate() {
        if matches!(*token, ":" | "@" | "$") {
            return None;
        }
        if *token == "?" {
            let n = words
                .get(idx + 1)
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(next.checked_add(1)?);
            *next = (*next).max(n);
            result.push(n.checked_sub(1)?);
        }
    }
    Some(result)
}

pub(super) fn update(sql: &str) -> Option<Update> {
    let words = tokens(sql);
    let words: Vec<_> = words.iter().map(String::as_str).collect();
    if words.first() != Some(&"update") {
        return None;
    }
    let start = words.iter().position(|w| *w == "set")? + 1;
    let parts = split(&words[start..], "where")?;
    if parts.len() > 2 {
        return None;
    }
    let mut update = Update::default();
    let mut next = 0usize;
    for set in split(parts[0], ",")? {
        let [name, "=", rhs @ ..] = set else {
            return None;
        };
        let field = column(name)?;
        let slot = slots(rhs, &mut next)?.first().copied();
        let value = match rhs {
            [id, "+", "1"] if column(id).as_ref() == Some(&field) => Assignment::Increment,
            ["?"] => Assignment::Slot(slot?),
            ["?", n] if n.parse::<usize>().is_ok() => Assignment::Slot(slot?),
            [v] if v.starts_with('\'')
                || matches!(*v, "null" | "true" | "false")
                || v.parse::<i64>().is_ok() =>
            {
                Assignment::Literal
            }
            _ => Assignment::Other,
        };
        if let [v] = rhs
            && let Some(value) = tag(v)
        {
            update.literals.insert(field.clone(), value.to_string());
        }
        if update.fields.insert(field, value).is_some() {
            return None;
        }
    }
    if let Some(filter) = parts.get(1) {
        let Some(terms) = split(filter, "and") else {
            update.opaque = true;
            return Some(update);
        };
        let mut positional = true;
        for term in terms {
            let params = slots(term, &mut next);
            positional &= params.is_some();
            let Some((lhs, expr)) = term.split_first() else {
                update.opaque = true;
                continue;
            };
            if let Some(field) = column(lhs)
                && let Some(kind) = predicate(expr)
            {
                let explicit_set = matches!(expr, ["in","(", members @ .., ")"]
                    if members.split(|w| *w==",").all(|slot| matches!(slot, ["?"] | ["?", _])));
                if positional && (matches!(kind, "parameter" | "upper_bound") || explicit_set) {
                    update
                        .bindings
                        .insert(field.clone(), params.unwrap_or_default());
                }
                if kind == "not_null" {
                    // An explicit null check supplements a comparison on the
                    // same field. Keep the stronger filter in either order.
                    update.non_null.insert(field.clone());
                    update.filters.entry(field).or_insert_with(|| kind.into());
                    continue;
                }
                if kind == "value" {
                    let values = expr
                        .iter()
                        .filter(|s| !matches!(**s, "=" | "in" | "(" | ")" | ","))
                        .map(|s| tag(s).map(str::to_string))
                        .collect::<Option<Vec<_>>>();
                    if let Some(values) = values {
                        update.values.insert(field.clone(), values);
                    }
                }
                update.filters.insert(field, kind.into());
            } else {
                update
                    .ambiguous
                    .extend(term.iter().filter_map(|s| column(s)));
            }
        }
    }
    Some(update)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_outer_conjuncts_count_as_row_filters() {
        let stmt=update("UPDATE task SET note='done, WHERE rev=?', stage='Closed' WHERE id=? AND stage IN ('Open','Ready') AND EXISTS (SELECT 1 FROM log WHERE rev=? OR rev IS NULL)").unwrap();
        assert_eq!(stmt.filters["id"], "parameter");
        assert_eq!(predicate(&["<", "=", "?", "3"]), Some("upper_bound"));
        assert_eq!(predicate(&["<", ">", "?"]), None);
        assert!(!stmt.filters.contains_key("rev"));
        assert!(stmt.ambiguous.contains("rev"));
        assert_eq!(stmt.literals["stage"], "Closed");
        assert_eq!(stmt.values["stage"], ["Open", "Ready"]);
        assert!(
            update("UPDATE task SET rev=rev+1 WHERE id=? OR rev=?")
                .unwrap()
                .opaque
        );
        assert!(
            update("UPDATE task SET rev=rev+1 WHERE id BETWEEN ? AND ?")
                .unwrap()
                .opaque
        );
        assert_eq!(
            tables("UPDATE task SET note='FROM ghost JOIN leak' WHERE id=?"),
            BTreeSet::from([("task".into(), true)])
        );
    }

    #[test]
    fn numbered_and_anonymous_parameters_keep_sqlite_slot_order() {
        let stmt =
            update("UPDATE items SET aux=coalesce(?3,0), phase=?, rev=rev+1, tag=?1 WHERE name=?")
                .unwrap();
        assert_eq!(stmt.fields["phase"], Assignment::Slot(3));
        assert_eq!(stmt.fields["tag"], Assignment::Slot(0));
        assert_eq!(stmt.fields["rev"], Assignment::Increment);
        assert!(update("UPDATE items SET phase=:named WHERE id=?").is_none());
    }
}

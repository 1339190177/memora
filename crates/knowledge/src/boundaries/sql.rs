//! Deliberately small SQLite subset. Do not mine table names from literal
//! contents, UPSERT's DO UPDATE clause, or aliases of derived tables.
use std::collections::BTreeSet;

pub(super) fn tables(sql: &str) -> BTreeSet<(String, bool)> {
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
                        return BTreeSet::new();
                    };
                    if ch == end && it.next_if_eq(&end).is_none() {
                        break;
                    }
                    word.push(ch);
                }
                if c == '\'' {
                    word.clear()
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

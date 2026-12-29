//! Source abstention for prose tasks. Only the unexpanded query can vote.
//! An index with no usable scores cannot establish negative evidence.
use super::*;

pub(super) fn abstain(q: &str, result: &Results, allowed: &HashSet<String>) -> bool {
    let raw = std::env::var("MEMORA_TASK_MIN_SIMILARITY").ok();
    let floor = raw
        .as_deref()
        .and_then(|s| s.parse::<f32>().ok())
        .filter(|v| *v > 0. && *v <= 1.);
    let Some(floor) = floor else {
        // A set-but-invalid value silently disabling abstention hides a
        // configuration error; warn once instead of failing open quietly.
        if let Some(value) = raw {
            static WARN: std::sync::Once = std::sync::Once::new();
            WARN.call_once(|| {
                eprintln!(
                    "memora: ignoring invalid MEMORA_TASK_MIN_SIMILARITY={value:?} (expected 0 < value <= 1); abstention disabled"
                );
            });
        }
        return false;
    };
    below_floor(q, result, allowed, floor)
}

fn below_floor(q: &str, result: &Results, allowed: &HashSet<String>, floor: f32) -> bool {
    if !result.full_semantic_weight
        || result.offline
        || !result.stale.is_empty()
        || result.literal_only
        || q.contains(['\n', '`'])
        || q.split(|c: char| c.is_whitespace() || "'\"()[],，？?".contains(c))
            .any(|p| allowed.contains(p))
    {
        return false;
    }
    if result
        .hits
        .iter()
        .filter_map(|h| h.similarity)
        .filter(|s| s.is_finite())
        .max_by(f32::total_cmp)
        .is_none_or(|peak| peak >= floor)
    {
        return false;
    }
    let tokens = crate::search::terms(q);
    let terms = crate::search::query_terms(&tokens).collect::<HashSet<_>>();
    if terms.len() < 3 || (!q.chars().any(crate::search::han) && !q.contains(char::is_whitespace)) {
        return false;
    }
    let names = q
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .collect::<HashSet<_>>();
    !result.hits.iter().any(|h| {
        let name = h.location.name.rsplit("::").next().unwrap_or_default();
        // An exact symbol mention is explicit evidence even for lowercase
        // names (render, parse, main); require a minimum length so short
        // common words cannot veto abstention on their own.
        if names.contains(name)
            && (name.contains('_')
                || name.chars().any(char::is_uppercase)
                || q.contains("::")
                || name.len() >= 4)
        {
            return true;
        }
        let text = crate::search::terms(&format!("{} {}", h.location.name, h.snippet));
        let words: HashSet<_> = text.split_whitespace().collect();
        terms.intersection(&words).count() * 2 >= terms.len()
    })
}

/// A named technology in a prose request needs some lexical support.
/// Do not treat missing results, a partial index, or a tight budget as a
/// negative. Protect explicit source requests and corroborating identifiers.
pub(super) fn unsupported(q: &str, result: &Results, allowed: &HashSet<String>) -> bool {
    if result.hits.is_empty()
        || result.literal_only
        || result.offline
        || !result.stale.is_empty()
        || q.contains(['\n', '`', '_', '/', '\\'])
        || q.contains("::")
        || q.split(|c: char| c.is_whitespace() || "'\"()[],，？?".contains(c))
            .any(|s| allowed.contains(s))
        || (!q.chars().any(crate::search::han) && q.split_whitespace().count() < 4)
    {
        return false;
    }
    let prose = crate::search::affirmative_prose(q);
    let anchors = q
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| {
            s.len() >= 2
                && (s.chars().filter(char::is_ascii_uppercase).count() >= 2
                    || (s.starts_with(char::is_uppercase)
                        && (!q.starts_with(s) || s.chars().any(|c| c.is_ascii_digit()))))
        })
        .map(str::to_ascii_lowercase)
        .filter(|s| prose.contains(s))
        .collect::<Vec<_>>();
    if anchors.is_empty() {
        return false;
    }
    let normalized = crate::search::terms(&prose);
    let terms = crate::search::query_terms(&normalized).collect::<HashSet<_>>();
    !result.hits.iter().any(|hit| {
        let name = hit
            .location
            .name
            .rsplit("::")
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let src = format!(
            "{} {} {}",
            hit.location.path, hit.location.name, hit.snippet
        )
        .to_ascii_lowercase();
        if anchors.iter().any(|a| {
            src.split(|c: char| !c.is_ascii_alphanumeric())
                .any(|w| w == a)
        }) || (name.len() >= 4 && terms.contains(name.as_str()))
        {
            return true;
        }
        let text = crate::search::terms(&src);
        let words = text.split_whitespace().collect::<HashSet<_>>();
        let matched = terms.intersection(&words).count();
        matched >= 3 && matched * 2 >= terms.len()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weak_prose_needs_a_usable_score_and_no_direct_evidence() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        std::fs::write(
            root.join("sample.py"),
            "def scale_value(x):\n    return x * 2\n",
        )?;
        for args in [&["init", "-q"][..], &["add", "-f", "."]] {
            assert!(
                std::process::Command::new("git")
                    .current_dir(&root)
                    .args(args)
                    .status()?
                    .success()
            );
        }
        let db = rusqlite::Connection::open_in_memory()?;
        let index = CodeIndex::new(&db, root.to_str().unwrap());
        index.refresh()?;
        let mut result = index.search("scale_value", 8, false, &[])?;
        let allowed = HashSet::from(["sample.py".to_owned()]);
        let request = "How does Kafka reconnect after a timeout?";
        assert!(unsupported(request, &result, &allowed));
        assert!(unsupported("如何配置 Kafka 的重连？", &result, &allowed));
        for q in [
            "read Kafka settings in sample.py",
            "Where does Kafka call scale_value?",
            "Where does Scale run?",
            "Kafka",
            "如何更新队列？",
        ] {
            assert!(!unsupported(q, &result, &allowed), "{q}");
        }
        result.stale.push("sample.py".into());
        assert!(!unsupported(request, &result, &allowed));
        result.stale.clear();
        let saved = std::mem::take(&mut result.hits);
        assert!(!unsupported(request, &result, &allowed));
        result.hits = saved;
        let check = |q, r: &Results| below_floor(q, r, &allowed, 0.5);
        let unrelated = "Where are discarded messages archived?";
        result.hits[0].similarity = Some(0.3);
        assert!(!check(unrelated, &result));
        result.full_semantic_weight = true;
        assert!(check(unrelated, &result));
        assert!(check("过期消息归档到哪里？", &result));
        for q in [
            "inspect sample.py for old messages",
            "what else uses scale_value here",
            "scale value now",
            "one",
            "one_two_three",
            "explain `other` here",
        ] {
            assert!(!check(q, &result), "{q}");
        }
        for score in [None, Some(f32::NAN), Some(0.5), Some(0.9)] {
            result.hits[0].similarity = score;
            assert!(!check(unrelated, &result));
        }
        result.hits[0].similarity = Some(0.3);
        result.offline = true;
        assert!(!check(unrelated, &result));
        Ok(())
    }
}

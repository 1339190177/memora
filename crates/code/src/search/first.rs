//! Separate the described starting point from the requested implementation.
//! A test is a seed only when the question asks what it exercises.
use super::*;

#[derive(Default)]
pub(super) struct Goal<'a> {
    pub anchor: Option<&'a str>,
    pub action: Option<&'a str>,
    pub backend: bool,
}

impl<'a> Goal<'a> {
    pub fn parse(task: &'a str, intent: Intent) -> Self {
        let lower = task.to_ascii_lowercase();
        let has = |words: &[&str]| words.iter().any(|w| lower.contains(w));
        if intent == Intent::Tests {
            if has(&[
                "哪个测试",
                "哪些测试",
                "什么测试",
                "哪条测试",
                "which test",
                "what test",
            ]) {
                return Self::default();
            }
            for word in ["测试", "用例", " test "] {
                if let Some((left, right)) = lower.split_once(word)
                    && !left.trim().is_empty()
                    && [
                        "调用哪",
                        "哪个方法",
                        "哪个函数",
                        "交给哪",
                        "依靠哪",
                        "在哪里",
                        "calls which",
                        "invokes which",
                        "which method",
                        "which function",
                        "where does",
                    ]
                    .iter()
                    .any(|s| right.contains(s))
                {
                    let (anchor, rest) = task.split_at(left.len() + word.len());
                    let action = [
                        "哪个方法",
                        "哪个函数",
                        "在哪里",
                        "which method",
                        "which function",
                    ]
                    .iter()
                    .filter_map(|s| right.find(s).map(|i| &rest[i + s.len()..]))
                    .find(|tail| tail.chars().count() >= 5)
                    .unwrap_or(rest);
                    return Self {
                        anchor: Some(anchor),
                        action: Some(action),
                        backend: false,
                    };
                }
            }
            return Self::default();
        }
        if matches!(intent, Intent::Callers | Intent::Impact) {
            return Self::default();
        }
        let server = has(&[
            "后端",
            "服务端",
            "服务器端",
            "backend",
            "server-side",
            "on the server",
        ]);
        if has(&["谁发起", "哪个前端", "which client", "which frontend"])
            || !server
                && has(&[
                    "桌面",
                    "desktop",
                    "浏览器",
                    "browser",
                    "前端",
                    "渲染",
                    "客户端",
                    "界面上",
                    "frontend",
                    "front-end",
                    "client-side",
                    "render",
                    "发起请求",
                ])
        {
            return Self::default();
        }
        let action = ["在哪里", "在哪", "哪里", "where does ", "where is "]
            .iter()
            .filter_map(|s| lower.find(s).map(|i| (i, s.len())))
            .filter(|(i, _)| *i > 0)
            .min_by_key(|(i, len)| (*i, std::cmp::Reverse(*len)))
            .map(|(i, len)| &task[i + len..])
            .filter(|s| s.chars().count() >= 5);
        Self {
            anchor: None,
            action,
            backend: server,
        }
    }
}

impl CodeIndex<'_> {
    // The test and its callee must both pass the same freshness checks as
    // normal one-hop expansion. Compare the action only among its callees.
    pub(super) fn test_callee(
        &self,
        scores: &mut Scores,
        verified: &mut HashMap<String, bool>,
    ) -> Result<Option<(i64, i64)>> {
        let mut seeds = scores
            .iter()
            .filter_map(|(&id, c)| Some((id, c.anchor?)))
            .collect::<Vec<_>>();
        seeds.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        let mut lookup = self.db.prepare(
            "SELECT f.path,s.qualified,f.digest,s.is_test FROM code_symbol s
             JOIN code_file f ON s.file=f.id WHERE f.project=? AND s.id=?",
        )?;
        for (seed, strength) in seeds.into_iter().take(24) {
            if strength < 0.45 {
                break;
            }
            let (path, name, hash, test): (String, String, String, bool) = lookup
                .query_row(params![self.project, seed], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })?;
            if !test || !verify(verified, Path::new(self.project), &path, hash)? {
                continue;
            }
            let links = self.neighbors(seed, verified, scores, Intent::Implementation)?;
            let mut choices = links
                .into_iter()
                .filter_map(|link| {
                    if link.incoming || link.test || link.loc.confidence? < 0.6 {
                        return None;
                    }
                    let c = scores.get(&link.id)?;
                    let action = c.action?;
                    if action < 0.35 {
                        return None;
                    }
                    let typed = matches!(
                        link.loc.resolution.as_deref(),
                        Some("local_type" | "parameter_type" | "constructor" | "field_type")
                    );
                    Some((action + if typed { 0.04 } else { 0. }, link))
                })
                .collect::<Vec<_>>();
            choices.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.id.cmp(&b.1.id)));
            let Some((_, link)) = choices.into_iter().next() else {
                return Ok(None);
            };
            scores.get_mut(&link.id).unwrap().via = Some(Expansion {
                path,
                name,
                call_line: link.loc.call_line.unwrap(),
                direction: "callee",
                resolution: link.loc.resolution.unwrap(),
                confidence: link.loc.confidence.unwrap(),
            });
            return Ok(Some((seed, link.id)));
        }
        Ok(None)
    }
}

pub(super) fn promote(ranked: &mut [(f32, i64)], id: i64) {
    if let Some(pos) = ranked.iter().position(|r| r.1 == id) {
        ranked[..=pos].rotate_right(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn distinguish_anchor_and_destination() {
        let parse = |s| Goal::parse(s, Intent::detect(s));
        let q = parse("支付测试调用哪个方法保存账单记录？");
        assert_eq!(q.anchor, Some("支付测试"));
        assert_eq!(q.action, Some("保存账单记录？"));
        assert!(
            parse("In the payment test which method saves the invoice?")
                .anchor
                .is_some()
        );
        assert!(
            parse("Which test calls the invoice backend?")
                .anchor
                .is_none()
        );
        assert!(parse("哪些测试调用哪个函数？").anchor.is_none());
        assert!(!parse("Who calls the backend?").backend);
        assert!(parse("浏览器在哪里渲染项目列表？").action.is_none());
        assert!(parse("From the browser, where does the backend store invoices?").backend);
        assert_eq!(
            parse("提交表单后，在哪里处理新请求？").action,
            Some("处理新请求？")
        );
    }
}

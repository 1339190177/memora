//! Query-aware augmentation for tasks and test queries. Search verified lines for rare query identifiers,
//! paired field reads/writes and tests near concrete literals.
use super::{candidates::Seed, *};

pub(super) fn expand(q: &str) -> String {
    let mut out = q.to_owned();
    let mut add = |words: &str| {
        if out.len() + words.len() < 4096 {
            out.push(' ');
            out.push_str(words);
        }
    };
    for (phrase, words) in [
        ("跟随", "follow"),
        ("链接", "links"),
        ("测试", "test"),
        ("断言", "assert test"),
        ("构造", "new"),
        ("调用", "call"),
        ("并行", "parallel"),
        ("回调", "callback"),
        ("遍历", "walk"),
        ("标准输入", "stdin"),
        ("标准输出", "stdout"),
        ("元数据", "metadata"),
        ("错误", "error"),
        ("路径", "path"),
        ("分支", "branch"),
        ("默认", "default"),
        ("过滤", "filter"),
        ("标准", "standard"),
        ("命令", "command"),
        ("规则", "rule"),
        ("配置", "config"),
        ("匹配", "match"),
        ("绝对", "absolute"),
        ("相对", "relative"),
        ("选项", "option"),
        ("覆盖", "override"),
        ("忽略", "ignore"),
        ("隐藏", "hidden"),
        ("父", "parent"),
        ("子目录", "child"),
        ("全局", "global"),
        ("仓库", "repository git"),
        ("版本控制", "git"),
        ("排除", "exclude"),
        ("目录", "dir directory"),
        ("文件", "file"),
        ("符号链接", "symlink"),
        ("大小写", "case"),
        ("不区分", "insensitive"),
        ("注释", "comment"),
        ("前缀", "prefix"),
        ("尾空", "trailing space"),
        ("空格", "space"),
        ("空", "empty"),
        ("数量", "count num"),
        ("白名单", "whitelist"),
        ("大小", "size"),
        ("类型", "type"),
        ("选择", "select"),
        ("增量", "incremental"),
        ("嵌套", "nested"),
        ("限制", "limit"),
        ("自定义", "custom"),
        ("优先", "precedence"),
        ("反转", "invert reverse"),
        ("逆序", "reverse"),
        ("否定", "negate"),
        ("不匹配", "unmatched"),
        ("直接", "directly"),
        ("下钻", "descend"),
        ("斜线", "slash"),
        ("未闭合", "unclosed"),
        ("访问", "visit"),
        ("要求", "require"),
        ("至少", "min"),
        ("最大", "max"),
        ("缓存", "cache"),
        ("读取", "read"),
        ("写入", "write"),
        ("重试", "retry"),
        ("超时", "timeout"),
        ("并发", "concurrent"),
        ("鉴权", "auth"),
        ("认证", "auth"),
        ("登录", "login"),
        ("令牌", "token"),
        ("请求", "request"),
        ("响应", "response"),
        ("支付", "payment"),
        ("数据库", "database"),
        ("连接", "connection"),
        ("失败", "fail"),
        ("取消", "cancel"),
        ("队列", "queue"),
        ("解析", "parse"),
        ("编码", "encode"),
        ("索引", "index"),
        ("搜索", "search"),
        ("更新", "update"),
        ("删除", "delete"),
        ("加载", "load"),
        ("保存", "save"),
        ("启动", "start"),
        ("关闭", "close"),
        ("校验", "validate"),
        ("注册", "register"),
        ("路由", "route"),
        ("事务", "transaction"),
        ("权限", "permission"),
        ("加锁", "lock"),
        ("释放", "release"),
    ] {
        if q.contains(phrase) {
            add(words);
        }
    }
    out
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .filter(|s| s.len() >= 3 && s.len() <= 96)
}

fn stem(word: &str) -> &str {
    match word {
        "directory" | "directories" => "dir",
        "ancestor" | "ancestors" => "parent",
        "vcs" | "repository" => "git",
        "excluding" | "excludes" => "exclude",
        "configuration" => "config",
        "following" => "follow",
        "folding" => "insensitive",
        "gitignore" => "ignore",
        "matching" | "matcher" => "match",
        "filtering" | "filters" => "filter",
        "whitelisted" => "whitelist",
        "tests" | "testing" => "test",
        "requires" | "requiring" => "require",
        "maximum" => "max",
        "reverse" | "reversed" | "reversal" => "rev",
        "negated" | "negation" => "negate",
        _ if word.len() > 4 && !word.ends_with("ss") => word.strip_suffix('s').unwrap_or(word),
        _ => word,
    }
}

fn step(q: &str) -> Option<usize> {
    let text = q.to_lowercase();
    ["step ", "第"]
        .into_iter()
        .find_map(|prefix| {
            text.split_once(prefix)?
                .1
                .split(|c: char| !c.is_ascii_digit())
                .next()?
                .parse()
                .ok()
        })
        .filter(|n| (1..=24).contains(n))
}

// A predicate alone may just be a branch in production code. Require
// a test cue or an example input before enabling the heavier compact pass.
pub(super) fn compact_tests(lower: &str) -> bool {
    supplement::wants_tests(lower)
        || lower.contains("assert")
        || (lower.contains("predicate") || lower.contains("谓词"))
            && lower.split_whitespace().any(|word| {
                word.trim_matches(|c: char| !c.is_alphanumeric())
                    .contains(['.', '/'])
            })
}

pub(super) fn test_intent(lower: &str) -> bool {
    supplement::wants_tests(lower)
        || lower.contains("assert")
        || lower.contains("predicate")
        || lower.contains("谓词")
}

impl Plan {
    pub(super) fn focus(&mut self, q: &str) {
        let lower = q.to_ascii_lowercase();
        let terms = words(&lower)
            .map(stem)
            .filter(|s| {
                !matches!(
                    *s,
                    "the"
                        | "for"
                        | "give"
                        | "then"
                        | "and"
                        | "what"
                        | "are"
                        | "why"
                        | "with"
                        | "where"
                        | "which"
                        | "does"
                        | "when"
                        | "how"
                        | "from"
                        | "each"
                        | "field"
                        | "method"
                        | "value"
                        | "call"
                        | "option"
                        | "name"
                        | "argument"
                        | "builder"
                        | "test"
                        | "assert"
                        | "used"
                        | "step"
                        | "its"
                        | "return"
                        | "this"
                        | "type_of"
                        | "that"
                        | "repeat"
                )
            })
            .take(48)
            .collect::<HashSet<_>>();
        let tests = test_intent(&lower);
        let literals = lower
            .split(|c: char| !(c.is_ascii_alphanumeric() || "_./-".contains(c)))
            .filter(|t| t.len() >= 4 && t.contains('.') && !t.ends_with('.'))
            .take(6)
            .collect::<Vec<_>>();
        if tests {
            self.test_pairs(&lower, &literals, |name| terms.contains(stem(name)));
        }
        let mut signals = Vec::new();
        let mut counts = HashMap::<String, usize>::new();
        let mut budget = 1024 * 1024usize;
        let ordinal = step(q);
        let mut reached = HashSet::new();
        // Use ordinal hints only when a query actually names a fluent chain.
        if let Some(n) = ordinal {
            for f in self.files.iter().take(12) {
                for (i, line) in f.lines.iter().take(8192).enumerate() {
                    if line
                        .split_once("fn ")
                        .and_then(|(_, s)| s.split_once('('))
                        .is_some_and(|(name, _)| {
                            terms.contains(stem(name))
                                || (name.contains('_')
                                    && name.split('_').all(|part| terms.contains(stem(part))))
                        })
                    {
                        let mut calls = f.lines[i + 1..]
                            .iter()
                            .take(32)
                            .take_while(|s| s.trim() != "}")
                            .filter_map(|s| {
                                s.split_once('.')?.1.split_once('(').map(|v| v.0.trim())
                            });
                        if let Some(name) = calls.nth(n - 1).filter(|s| {
                            s.len() >= 3
                                && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
                        }) {
                            reached.insert(name.to_lowercase());
                        }
                    }
                }
            }
        }
        if ordinal.is_some()
            || [
                "config", "builder", "option", "stored", "default", "delegate", "setting",
                "forward", "赋值", "转发", "委托", "配置", "默认", "存储", "选项",
            ]
            .iter()
            .any(|s| lower.contains(s))
        {
            self.flows(
                |word| {
                    let parts = word.split('_').filter(|s| terms.contains(stem(s))).count();
                    parts * 3 + usize::from(terms.contains(stem(word))) * 2
                },
                &reached,
            );
        }
        for (file, f) in self.files.iter().enumerate().take(16) {
            let mut test = supplement::test_file(&f.path);
            for (i, line) in f.lines.iter().enumerate() {
                budget = budget.saturating_sub(line.len() + 1);
                if budget == 0 {
                    break;
                }
                let line = line.trim();
                if line.len() > 512 || line.is_empty() {
                    continue;
                }
                if line.starts_with("#[test]")
                    || line.starts_with("mod tests {")
                    || line.starts_with("@Test")
                {
                    test = true;
                }
                let l = line.to_ascii_lowercase();
                let mut found = Vec::new();
                for word in words(&l) {
                    let parts = word
                        .split('_')
                        .map(stem)
                        .filter(|w| terms.contains(*w))
                        .count();
                    let direct = terms.contains(stem(word));
                    if parts == 0 && !direct && !reached.contains(word) {
                        continue;
                    }
                    if found.iter().any(|(w, _)| w == word) {
                        continue;
                    }
                    let boost = if reached.contains(word) {
                        12.
                    } else if direct && word.contains('_') {
                        6.
                    } else if direct {
                        1.6
                    } else {
                        parts as f32
                    };
                    *counts.entry(word.to_owned()).or_default() += 1;
                    found.push((word.to_owned(), boost));
                }
                let literal = literals.iter().any(|w| l.contains(w));
                if !found.is_empty() || literal {
                    signals.push((file, i, test, literal, found));
                }
            }
        }
        let mut ranked = Vec::new();
        for (file, i, test, literal, found) in signals {
            let f = &self.files[file];
            let line = f.lines[i].trim();
            let mut best = 0f32;
            let mut name = String::new();
            let mut score = 0.;
            for (word, boost) in found {
                let weight = boost / (counts[&word] as f32 + 2.).ln();
                score += weight;
                if weight > best {
                    best = weight;
                    name = word;
                }
            }
            let comment = line.starts_with("//") || line.starts_with('#') || line.starts_with('*');
            let role = if test || supplement::assertion(line) {
                Role::Test
            } else if line.contains("fn ") || line.starts_with("def ") || line.contains("function ")
            {
                Role::Definition
            } else if line.contains(" = ") || line.contains(": ") {
                Role::Write
            } else if line.contains('(') {
                Role::Call
            } else {
                Role::Read
            };
            let hint = if literal { 65. } else { 0. }
                + if test && tests {
                    12.
                } else if test {
                    -33.
                } else {
                    0.
                }
                + if comment { -20. } else { 0. };
            let score = 57. + (score * 41.).min(94.) + hint;
            ranked.push(Seed {
                file,
                start: i + 1,
                end: i + 1,
                role,
                symbol: name,
                score,
                origin: Origin::Companion,
                confidence: 1.,
            });
        }
        ranked.sort_by(|a, b| b.score.total_cmp(&a.score));
        let mut counts = HashMap::new();
        for seed in ranked
            .iter()
            .filter(|s| {
                let n = counts.entry((s.file, &s.symbol, s.role)).or_insert(0);
                *n += 1;
                *n <= 6
            })
            .take(96)
        {
            let n = seed.start;
            self.offer(seed, n, n, seed.score);
            let (left, right) = match seed.role {
                Role::Definition => (0, 8),
                Role::Test => (5, 7),
                _ => (1, 2),
            };
            self.offer(
                seed,
                n.saturating_sub(left).max(1),
                n + right,
                seed.score - 9.,
            );
        }
    }
}

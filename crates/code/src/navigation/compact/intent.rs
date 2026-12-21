//! A small pairwise model for statement selection in natural-language tasks.
use super::*;

// Use the original question for gating. History and rewrite terms may contain
// code even when the user supplied only a description.
pub(super) fn descriptive(q: &str) -> bool {
    q.len() >= 24
        && q.contains(['?', '？'])
        && !q.contains(['_', ':', '/', '\\', '(', ')', '`', '\n'])
        && !q
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|w| !w.is_empty())
            .enumerate()
            .any(|(i, w)| {
                i > 0
                    && w.as_bytes()[0].is_ascii_uppercase()
                    && w.bytes().any(|c| c.is_ascii_lowercase())
                    || w.as_bytes()
                        .windows(2)
                        .any(|p| p[0].is_ascii_lowercase() && p[1].is_ascii_uppercase())
            })
}

type Features = [f32; 9];

fn features(line: &str, terms: &HashSet<&str>) -> Features {
    let s = line.trim();
    let parts = crate::search::terms(s);
    let mut matches = parts.split_whitespace().filter(|p| terms.contains(p));
    let first = matches.next();
    let second = matches.any(|p| Some(p) != first);
    [
        first.is_some(),
        second,
        s.starts_with("//") || s.starts_with('#') || s.starts_with('*'),
        s.starts_with("import ") || s.starts_with("use ") || s.starts_with("from "),
        s.contains(" = ") || s.contains(": ") || s.contains(" := "),
        s.contains('('),
        s.contains("return ") || s.contains("throw ") || s.contains("raise "),
        s.starts_with("if ") || s.starts_with("match ") || s.starts_with("while "),
        s.contains('.') || s.contains("::"),
    ]
    .map(|x| u8::from(x) as f32)
}

fn dot(a: Features, b: Features) -> f32 {
    a.into_iter().zip(b).map(|(x, y)| x * y).sum()
}

pub(super) fn adjustment(line: &str, terms: &HashSet<&str>) -> f32 {
    const WEIGHTS: Features = [
        0.778, 0.728, -0.787, -0.017, 0.511, 0.808, 0.467, -0.026, 0.345,
    ];
    dot(features(line, terms), WEIGHTS).clamp(-1., 3.)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skip_explicit_code_queries() {
        assert!(descriptive("Where is the token checked before dispatch?"));
        assert!(descriptive("在调用之前如何验证请求的令牌？"));
        for name in [
            "Routing",
            "foo_bar",
            "getData",
            "x::y",
            "example/lib",
            "go()",
        ] {
            assert!(!descriptive(&format!(
                "Where is the token checked in {name}?"
            )));
        }
    }

    #[test]
    fn rank_implementation_above_comment() {
        let terms = HashSet::from(["save", "account"]);
        let call = adjustment("return account.save()", &terms);
        let comment = adjustment("// account.save()", &terms);
        assert!(call > comment && call <= 3.);
    }

    // Run against the three public snapshots from eval/evidence/prepare.py.
    #[test]
    #[ignore = "requires frozen Requests, Cobra and Express source trees"]
    fn train_statement_model() {
        let root = std::path::PathBuf::from(std::env::var_os("MEMORA_TRAIN_SOURCES").unwrap());
        let mut pairs = Vec::new();
        let cases = include_str!("../../../../../eval/evidence/cases.tsv");
        for row in cases.lines().skip(1) {
            let fields: Vec<_> = row.split('\t').collect();
            if fields[2] == "N" {
                continue;
            }
            for q in &fields[3..=4] {
                // Train before the separate action expansion stage.
                let expanded = format!("{} {}", q.to_ascii_lowercase(), rewrite::expand(q, false));
                let terms = focus::query_terms(&expanded);
                for target in [fields[5], fields[7]] {
                    let (path, n) = target.rsplit_once(':').unwrap();
                    let n = n.parse::<usize>().unwrap() - 1;
                    let src = std::fs::read_to_string(root.join(fields[1]).join(path)).unwrap();
                    let lines: Vec<_> = src.lines().collect();
                    let pos = features(lines[n], &terms);
                    for (i, line) in lines.iter().enumerate() {
                        if !(4..=36).contains(&i.abs_diff(n))
                            || line.trim().len() < 5
                            || [fields[5], fields[7]]
                                .contains(&format!("{path}:{}", i + 1).as_str())
                        {
                            continue;
                        }
                        let neg = features(line, &terms);
                        pairs.push(std::array::from_fn(|j| pos[j] - neg[j]));
                    }
                }
            }
        }
        let mut weights = [0.; 9];
        for _ in 0..160 {
            let mut grad = [0.; 9];
            for &x in &pairs {
                let step = 1. / (1. + dot(x, weights).exp());
                for j in 0..9 {
                    grad[j] += step * x[j];
                }
            }
            for j in 0..9 {
                weights[j] += grad[j] / pairs.len() as f32 - 0.04 * weights[j];
            }
        }
        assert_eq!(pairs.len(), 8500, "check the frozen repository versions");
        println!("{} pairs, weights {weights:.3?}", pairs.len());
    }
}

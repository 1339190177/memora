//! Follow the same property through a default, a forwarding call, a setter
//! and a consumer. Only verified files can contribute to the evidence.
use super::{candidates::Seed, *};

#[derive(Default)]
struct Field {
    roles: HashSet<Role>,
    files: HashSet<usize>,
    sites: Vec<(usize, usize, Role)>,
    default: bool,
}

impl Plan {
    pub(super) fn flows(&mut self, focus: impl Fn(&str) -> usize, chain: &HashSet<String>) {
        let mut fields = HashMap::<String, Field>::new();
        let mut bytes = 1024 * 1024usize;
        for (file, f) in self.files.iter().enumerate().take(16) {
            if supplement::test_file(&f.path) {
                continue;
            }
            for (i, line) in f.lines.iter().enumerate() {
                bytes = bytes.saturating_sub(line.len() + 1);
                if bytes == 0 {
                    break;
                }
                let line = line.trim();
                if line.len() > 512 || line.starts_with("//") {
                    continue;
                }
                let mut track = |name: &str, role: Role, default: bool| {
                    if name.len() < 3 || name.len() > 96 {
                        return;
                    }
                    let name = name.to_ascii_lowercase();
                    if focus(&name) == 0 && !chain.contains(&name) {
                        return;
                    }
                    let field = fields.entry(name).or_default();
                    field.default |= default;
                    field.files.insert(file);
                    field.roles.insert(role);
                    if field.sites.len() < 96 {
                        field.sites.push((file, i + 1, role));
                    }
                };
                if let Some((name, value)) = line.split_once(':')
                    && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
                    && matches!(
                        value.trim().trim_end_matches(','),
                        "true" | "false" | "None" | "null" | "0" | "nil"
                    )
                {
                    track(name, Role::Write, true);
                }
                for suffix in line.match_indices('.').map(|(at, _)| &line[at + 1..]) {
                    let end = suffix
                        .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                        .unwrap_or(suffix.len());
                    let after = suffix[end..].trim_start();
                    if after.starts_with('.') {
                        continue;
                    }
                    let role = if after.starts_with('(') {
                        Role::Call
                    } else if after.starts_with("= ") {
                        Role::Write
                    } else {
                        Role::Read
                    };
                    track(&suffix[..end], role, false);
                }
            }
        }
        let mut fields = fields
            .into_iter()
            .filter(|(name, f)| {
                chain.contains(name) || f.roles.contains(&Role::Write) && f.roles.len() >= 2
            })
            .collect::<Vec<_>>();
        fields.sort_by_cached_key(|(name, f)| {
            (
                std::cmp::Reverse((
                    chain.contains(name),
                    focus(name),
                    f.roles.len(),
                    f.default,
                    f.files.len(),
                )),
                name.clone(),
            )
        });
        for (rank, (name, field)) in fields.into_iter().take(5).enumerate() {
            let mut counts = HashMap::new();
            for (file, n, role) in field.sites {
                let count = counts.entry((file, role)).or_insert(0);
                *count += 1;
                if *count > 8 {
                    continue;
                }
                let score = 202. - rank as f32 * 18. - (*count - 1) as f32 * 4.;
                let seed = Seed {
                    file,
                    start: n,
                    end: n,
                    role,
                    symbol: name.clone(),
                    score,
                    confidence: 1.,
                    origin: Origin::Companion,
                };
                self.offer(&seed, n, n, score);
                self.offer(&seed, n.saturating_sub(1).max(1), n + 1, score - 13.);
            }
        }
    }
}

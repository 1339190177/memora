//! Resolve only against the current project's tracked file set. No filesystem
//! probes, package installation, or execution of project configuration.
use anyhow::Result;
use rusqlite::{Connection, params};
use std::{
    collections::{BTreeSet, HashMap},
    path::{Component, Path, PathBuf},
};

pub struct Target {
    pub file: i64,
    pub name: String,
    pub owner: String,
    pub forwarded: Option<i64>,
    pub imported: bool,
    pub manifest: Option<i64>,
}
#[derive(Clone, PartialEq)]
pub(crate) struct Binding {
    pub(crate) file: i64,
    pub(crate) original: String,
}
pub(crate) type Files = HashMap<PathBuf, i64>;
// Follow a single Rust library-root import through a local path dependency.
// Match only conventional src/module.rs or src/module/mod.rs in tracked files.
// Go module paths come from tracked go.mod files so root packages can resolve.
#[derive(Clone, Default)]
pub struct PathDeps {
    deps: HashMap<PathBuf, HashMap<String, PathBuf>>,
    crates: HashMap<String, PathBuf>,
    go_modules: Vec<(PathBuf, String)>,
}
impl PathDeps {
    pub fn collect(&mut self, manifest: &Path, src: &str) {
        if manifest.file_name().and_then(|s| s.to_str()) == Some("go.mod") {
            if let Some(module) = parse_go_module(src) {
                let dir = manifest.parent().unwrap_or(Path::new("")).to_owned();
                self.go_modules.push((dir, module));
            }
            return;
        }
        let Ok(doc) = src.parse::<toml::Table>() else {
            return;
        };
        let dir = manifest.parent().unwrap();
        if let Some(name) = doc
            .get("package")
            .and_then(toml::Value::as_table)
            .and_then(|p| p.get("name"))
            .and_then(toml::Value::as_str)
        {
            self.crates
                .entry(name.replace('-', "_"))
                .or_insert_with(|| dir.join("src"));
        }
        let paths = self.deps.entry(dir.join("src/lib.rs")).or_default();
        for table in ["dependencies", "dev-dependencies"] {
            let Some(deps) = doc.get(table).and_then(toml::Value::as_table) else {
                continue;
            };
            for (name, dep) in deps {
                if let Some(path) = dep.get("path").and_then(toml::Value::as_str)
                    && let Some(base) = normalize(dir, path)
                {
                    paths.insert(name.replace('-', "_"), base.join("src"));
                    self.crates
                        .entry(name.replace('-', "_"))
                        .or_insert_with(|| base.join("src"));
                }
            }
        }
    }

    fn crate_src(&self, name: &str) -> Option<&Path> {
        self.crates.get(name).map(PathBuf::as_path)
    }
}

pub(super) fn parse_go_module(src: &str) -> Option<String> {
    for line in src.lines() {
        let line = line.split("//").next().unwrap_or(line).trim();
        let Some(rest) = line.strip_prefix("module") else {
            continue;
        };
        if !rest.starts_with(|c: char| c.is_whitespace()) {
            continue;
        }
        let path = rest.split_whitespace().next()?.trim_matches('"');
        if !path.is_empty() {
            return Some(path.to_owned());
        }
    }
    None
}

type Bindings = HashMap<i64, HashMap<String, Option<Binding>>>;

/// External Rust module declarations are recorded as synthetic imports.
pub(crate) fn rust_module_slot(path: &str, module: &str, original: &str, local: &str) -> bool {
    path.ends_with(".rs") && original == "*" && module.strip_prefix("self::") == Some(local)
}

pub struct Resolver {
    go: crate::go::Packages,
    modules: HashMap<(i64, String), Option<(i64, i64)>>,
    files: Files,
    parents: HashMap<i64, i64>,
    bindings: Bindings,
    rust_module_bindings: Bindings,
    shell_sources: HashMap<i64, BTreeSet<i64>>,
    crates: PathDeps,
}

fn normalize(base: &Path, relative: &str) -> Option<PathBuf> {
    let mut buf = base.to_owned();
    for part in Path::new(relative).components() {
        match part {
            Component::CurDir => {}
            Component::Normal(s) => buf.push(s),
            Component::ParentDir if buf.pop() => {}
            _ => return None,
        }
    }
    Some(buf)
}

pub(crate) fn zig_import(path: &Path, module: &str) -> Option<PathBuf> {
    let target = normalize(path.parent()?, module)?;
    (crate::lang::Family::of(&target) == Some(crate::lang::Family::Zig)).then_some(target)
}

pub(crate) fn dart_import(path: &Path, uri: &str) -> Option<PathBuf> {
    if uri.is_empty() || uri.contains([':', '?', '#', '%', '\\']) {
        return None;
    }
    let target = normalize(path.parent()?, uri)?;
    (crate::lang::Family::of(&target) == Some(crate::lang::Family::Dart)).then_some(target)
}

fn one(files: &Files, paths: impl IntoIterator<Item = PathBuf>) -> Option<i64> {
    let mut matches = paths.into_iter().filter_map(|p| files.get(&p));
    let first = *matches.next()?;
    matches.next().is_none().then_some(first)
}

pub(crate) fn rust_root(path: &Path) -> &Path {
    path.ancestors()
        .find(|p| p.ends_with("src"))
        .unwrap_or(Path::new(""))
}

fn rust_path(path: &Path, module: &str) -> Option<PathBuf> {
    let root = rust_root(path);
    let mut parts = module.split("::").peekable();
    let mut base = root.to_owned();
    if matches!(parts.peek(), Some(&"super" | &"self")) {
        base = path.parent()?.to_owned();
        if !matches!(path.file_name()?.to_str()?, "lib.rs" | "main.rs" | "mod.rs") {
            base.push(path.file_stem()?);
        }
    }
    for part in parts {
        match part {
            "crate" | "self" => {}
            "super" if base != root && base.pop() => {}
            "super" | "" => return None,
            name => base.push(name),
        }
    }
    Some(base)
}
fn rust_file(files: &Files, path: &Path, base: &Path) -> Option<i64> {
    if base == rust_root(path) {
        let name = if path.ends_with("main.rs") {
            "main.rs"
        } else {
            "lib.rs"
        };
        return files
            .get(&base.join(name))
            .copied()
            .or_else(|| files.get(&base.join("main.rs")).copied());
    }
    one(files, [base.with_extension("rs"), base.join("mod.rs")])
}

fn javascript(files: &Files, path: &Path, module: &str) -> Option<i64> {
    if !module.starts_with("./") && !module.starts_with("../") {
        return None;
    }
    let base = normalize(path.parent()?, module)?;
    if let Some(id) = files.get(&base) {
        return matches!(
            base.extension()?.to_str()?,
            "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts"
        )
        .then_some(*id);
    }
    let extensions: &[&str] = match base.extension().and_then(|s| s.to_str()) {
        Some("js" | "jsx") => &["ts", "tsx"],
        Some("mjs") => &["mts"],
        Some("cjs") => &["cts"],
        _ => &[],
    };
    if !extensions.is_empty() {
        return one(files, extensions.iter().map(|e| base.with_extension(e)));
    }
    let extensions = ["ts", "tsx", "js", "jsx", "mts", "cts", "mjs", "cjs"];
    let mut candidates = Vec::new();
    for ext in extensions {
        let mut filename = base.clone().into_os_string();
        filename.push(format!(".{ext}"));
        candidates.push(PathBuf::from(filename));
        candidates.push(base.join(format!("index.{ext}")));
    }
    one(files, candidates)
}

fn slash_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn path_boundary_match(candidate: &str, suffix: &str) -> bool {
    candidate == suffix || candidate.ends_with(&format!("/{suffix}"))
}

fn go_under(path: &Path, dir: &Path) -> bool {
    dir.as_os_str().is_empty() || path.starts_with(dir)
}

fn go_module_for<'a>(path: &Path, modules: &'a [(PathBuf, String)]) -> Option<(&'a Path, &'a str)> {
    let mut best: Option<(&Path, &str)> = None;
    for (dir, module) in modules {
        if !go_under(path, dir) {
            continue;
        }
        let better = best
            .map(|(current, _)| dir.as_os_str().len() >= current.as_os_str().len())
            .unwrap_or(true);
        if better {
            best = Some((dir.as_path(), module.as_str()));
        }
    }
    best
}

fn go_stdlib(import: &str, module: Option<&str>) -> bool {
    if import == "." || import == ".." || import.starts_with("./") || import.starts_with("../") {
        return false;
    }
    if let Some(module) = module
        && (import == module || import.starts_with(&format!("{module}/")))
    {
        return false;
    }
    import
        .split('/')
        .next()
        .is_some_and(|first| !first.contains('.'))
}

// Build once per resolver. A directory may have multiple files, and the
// importing file itself must never stand in for its own package.
type GoDirs<'a> = HashMap<&'a Path, Vec<(&'a Path, i64)>>;
fn go_dirs(files: &Files) -> GoDirs<'_> {
    let mut dirs = GoDirs::new();
    for (path, &id) in files {
        if path.extension().is_some_and(|s| s == "go") {
            dirs.entry(path.parent().unwrap_or(Path::new("")))
                .or_default()
                .push((path, id));
        }
    }
    for files in dirs.values_mut() {
        files.sort_unstable_by_key(|&(path, _)| {
            (path.to_string_lossy().ends_with("_test.go"), path)
        });
    }
    dirs
}

fn go_package(
    files: &GoDirs<'_>,
    path: &Path,
    module: &str,
    modules: &[(PathBuf, String)],
) -> Option<i64> {
    let representative = |dir: &Path| {
        files
            .get(dir)?
            .iter()
            .find(|(p, _)| *p != path)
            .map(|(_, id)| *id)
    };
    let import = module.trim_matches('/');
    if import.is_empty() {
        return None;
    }
    if import.starts_with("./") || import.starts_with("../") {
        let base = path.parent().unwrap_or(Path::new(""));
        let dir = normalize(base, import)?;
        return representative(&dir);
    }
    let mapped = go_module_for(path, modules);
    if go_stdlib(import, mapped.map(|(_, module)| module)) {
        return None;
    }
    let want = mapped.and_then(|(dir, go_mod)| {
        if import == go_mod {
            Some(dir.to_owned())
        } else {
            import
                .strip_prefix(&format!("{go_mod}/"))
                .map(|rest| dir.join(rest))
        }
    });
    if let Some(dir) = want {
        return representative(&dir);
    }
    let mut matches = files.keys().filter(|dir| {
        let suffix = slash_path(dir);
        !suffix.is_empty() && (suffix == import || import.ends_with(&format!("/{suffix}")))
    });
    let dir = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    representative(dir)
}

fn java_type(files: &Files, module: &str, name: &str, ext: &str) -> Option<i64> {
    let mut rel = module.replace('.', "/");
    if name != "*" {
        if !rel.is_empty() {
            rel.push('/');
        }
        rel.push_str(name);
    }
    if rel.is_empty() {
        return None;
    }
    let suffix = format!("{rel}.{ext}");
    let mut matches = files
        .iter()
        .filter(|(candidate, _)| {
            candidate
                .to_str()
                .is_some_and(|p| path_boundary_match(&p.replace('\\', "/"), &suffix))
        })
        .map(|(_, id)| *id)
        .collect::<Vec<_>>();
    matches.sort_unstable();
    matches.dedup();
    unique_id(&matches)
}

fn include_file(files: &Files, path: &Path, module: &str, system: bool) -> Option<i64> {
    if system {
        return None;
    }
    if let Some(parent) = path.parent()
        && let Some(base) = normalize(parent, module)
        && let Some(id) = files.get(&base)
    {
        return Some(*id);
    }
    let suffix = module.replace('\\', "/");
    let mut matches = files
        .iter()
        .filter(|(candidate, _)| path_boundary_match(&slash_path(candidate), &suffix))
        .map(|(_, id)| *id)
        .collect::<Vec<_>>();
    matches.sort_unstable();
    matches.dedup();
    unique_id(&matches)
}

fn cobol_copy(files: &Files, path: &Path, module: &str) -> Option<i64> {
    let book = module
        .trim()
        .trim_matches(['"', '\''])
        .trim_end_matches(['.', ' ']);
    if book.is_empty() {
        return None;
    }
    if let Some(id) = include_file(files, path, book, false) {
        return Some(id);
    }
    let stem = Path::new(book)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(book);
    let parent = path.parent().unwrap_or(Path::new(""));
    let extensions = ["cpy", "cob", "cbl", "cobol"];
    let mut candidates = Vec::new();
    for ext in extensions {
        candidates.push(parent.join(format!("{stem}.{ext}")));
        candidates.push(parent.join(format!("{}.{ext}", stem.to_ascii_uppercase())));
        candidates.push(PathBuf::from(format!("{stem}.{ext}")));
    }
    if let Some(id) = one(files, candidates) {
        return Some(id);
    }
    let suffix = stem.to_ascii_lowercase();
    let mut matches = files
        .iter()
        .filter(|(candidate, _)| {
            let name = candidate
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let ext = candidate
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            name == suffix && matches!(ext.as_str(), "cpy" | "cob" | "cbl" | "cobol")
        })
        .map(|(_, id)| *id)
        .collect::<Vec<_>>();
    matches.sort_unstable();
    matches.dedup();
    unique_id(&matches)
}

fn proto_import(files: &Files, path: &Path, module: &str) -> Option<i64> {
    let module = module.trim().trim_matches(['"', '\'']);
    if module.is_empty() {
        return None;
    }
    if module.starts_with("google/protobuf/") {
        return None;
    }
    include_file(files, path, module, false)
}

fn unique_id(matches: &[i64]) -> Option<i64> {
    if matches.len() == 1 {
        Some(matches[0])
    } else {
        None
    }
}

fn crate_file(files: &Files, src: &Path, module_rest: &str, name: &str) -> Option<Binding> {
    let module_binding = |file| Binding {
        file,
        original: "*".into(),
    };
    let mut base = src.to_owned();
    if !module_rest.is_empty() {
        for part in module_rest.split("::") {
            if part.is_empty() {
                return None;
            }
            base.push(part);
        }
    }
    if name != "*"
        && let Some(child) = one(
            files,
            [
                base.join(format!("{name}.rs")),
                base.join(name).join("mod.rs"),
            ],
        )
    {
        return Some(module_binding(child));
    }
    let file = if module_rest.is_empty() {
        files
            .get(&src.join("lib.rs"))
            .copied()
            .or_else(|| files.get(&src.join("main.rs")).copied())?
    } else {
        one(files, [base.with_extension("rs"), base.join("mod.rs")])?
    };
    Some(Binding {
        file,
        original: name.into(),
    })
}

fn binding(
    files: &Files,
    path: &Path,
    module: &str,
    name: &str,
    crates: &PathDeps,
) -> Option<Binding> {
    let module_binding = |file| Binding {
        file,
        original: "*".into(),
    };
    if crate::lang::Family::shell(path).is_some() {
        // A literal source path may be relative to the repository or the
        // script's directory. Resolve only when the tracked candidate is unique.
        let candidates: BTreeSet<_> = [Path::new(""), path.parent()?]
            .into_iter()
            .filter_map(|base| normalize(base, module))
            .filter(|candidate| crate::lang::Family::shell(candidate).is_some())
            .collect();
        return one(files, candidates).map(module_binding);
    }
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    let file = match extension.as_str() {
        "rs" => {
            if let Some((krate, rest)) = module.split_once("::")
                && let Some(src) = crates.crate_src(krate)
            {
                return crate_file(files, src, rest, name);
            }
            if let Some(src) = crates.crate_src(module) {
                return crate_file(files, src, "", name);
            }
            let base = rust_path(path, module)?;
            if name != "*"
                && let Some(child) = rust_file(files, path, &base.join(name))
            {
                return Some(module_binding(child));
            }
            rust_file(files, path, &base)?
        }
        "py" => {
            let rest = module.trim_start_matches('.');
            let dots = module.len() - rest.len();
            let mut base = if dots == 0 {
                PathBuf::new()
            } else {
                path.parent()?.to_owned()
            };
            for _ in 1..dots {
                if !base.pop() {
                    return None;
                }
            }
            if !rest.is_empty() {
                base.push(rest.replace('.', "/"));
            }
            let py = |p: &Path| one(files, [p.with_extension("py"), p.join("__init__.py")]);
            if name != "*"
                && let Some(child) = py(&base.join(name))
            {
                return Some(module_binding(child));
            }
            py(&base)?
        }
        "go" => {
            return go_package(&go_dirs(files), path, module, &crates.go_modules)
                .map(module_binding);
        }
        "java" => java_type(files, module, name, "java")?,
        "cs" | "php" | "swift" | "scala" | "sc" => return None,
        "dart" if name != "?" => *files.get(&dart_import(path, module)?)?,
        "dart" => return None,
        "zig" => *files.get(&zig_import(path, module)?)?,
        "kt" | "kts" => java_type(files, module, name, "kt")?,
        "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" | "ipp" => {
            include_file(files, path, module, name == "system")?
        }
        "cob" | "cbl" | "cpy" | "cobol" => cobol_copy(files, path, module)?,
        "proto" => proto_import(files, path, module)?,
        _ => javascript(files, path, module)?,
    };
    Some(Binding {
        file,
        original: name.into(),
    })
}

/// Resolve an explicit path without the Go directory-suffix fallback.
pub(crate) fn shallow_binding(
    files: &Files,
    path: &Path,
    module: &str,
    original: &str,
    deps: &PathDeps,
) -> Option<Binding> {
    if path.extension().is_some_and(|ext| ext == "go")
        && !module.starts_with("./")
        && !module.starts_with("../")
    {
        let (_, declared) = go_module_for(path, &deps.go_modules)?;
        if module != declared
            && !module
                .strip_prefix(declared)
                .is_some_and(|rest| rest.starts_with('/'))
        {
            return None;
        }
    }
    binding(files, path, module, original, deps)
}

impl Resolver {
    pub(crate) fn go_packages(&self) -> &crate::go::Packages {
        &self.go
    }

    pub fn load(db: &Connection, project: &str, paths: &PathDeps) -> Result<Self> {
        let files: Files = db
            .prepare("SELECT path,id FROM code_file WHERE project=?")?
            .query_map([project], |r| {
                Ok((PathBuf::from(r.get::<_, String>(0)?), r.get(1)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut modules = HashMap::new();
        let mut parents = HashMap::new();
        let mut go = crate::go::Packages::load(db, project)?;
        let go_files = go_dirs(&files);
        let mut shell_sources: HashMap<i64, BTreeSet<i64>> = HashMap::new();
        let mut bindings = Bindings::new();
        let mut rust_module_bindings = Bindings::new();
        let mut stmt = db.prepare(
            "SELECT i.rowid,i.file,f.path,i.local,i.module,i.original,i.target
            FROM code_import i JOIN code_file f ON f.id=i.file WHERE f.project=? ORDER BY i.file,i.rowid",
        )?;
        let mut rows = stmt.query([project])?;
        let mut updates = vec![];
        while let Some(row) = rows.next()? {
            let file = row.get(1)?;
            let module = row.get_ref(4)?.as_str()?;
            let original = row.get_ref(5)?.as_str()?;
            if row.get_ref(2)?.as_str()?.ends_with(".go") {
                go.import(
                    file,
                    Path::new(row.get_ref(2)?.as_str()?),
                    row.get(3)?,
                    module,
                    original == crate::lang::go::IMPLICIT_IMPORT,
                );
            }
            let value = if module.is_empty() {
                Some(Binding {
                    file,
                    original: original.into(),
                })
            } else if row.get_ref(2)?.as_str()?.ends_with(".go") {
                go_package(
                    &go_files,
                    Path::new(row.get_ref(2)?.as_str()?),
                    module,
                    &paths.go_modules,
                )
                .map(|file| Binding {
                    file,
                    original: "*".into(),
                })
            } else {
                binding(
                    &files,
                    Path::new(row.get_ref(2)?.as_str()?),
                    module,
                    original,
                    paths,
                )
            };
            let target = value.as_ref().map(|b| b.file).filter(|id| *id != file);
            if original == crate::lang::shell::TOP_LEVEL_SOURCE
                && let Some(target) = target
                && crate::lang::Family::shell(Path::new(row.get_ref(2)?.as_str()?)).is_some()
            {
                shell_sources.entry(file).or_default().insert(target);
            }
            if target != row.get(6)? {
                updates.push((row.get::<_, i64>(0)?, target));
            }
            // A wildcard supplies a file edge, never a binding for a dynamic receiver.
            if row.get_ref(3)?.as_str()? == "*" {
                if module == "super"
                    && let Some(parent) = target
                {
                    parents.insert(file, parent);
                }
                continue;
            }
            let path = Path::new(row.get_ref(2)?.as_str()?);
            if let Some(deps) = paths.deps.get(path) {
                let binding = deps.get(module).and_then(|base| {
                    let manifest = files.get(&path.parent()?.parent()?.join("Cargo.toml"))?;
                    let target = rust_file(&files, path, &base.join(original))?;
                    Some((target, *manifest))
                });
                modules
                    .entry((file, row.get(3)?))
                    .and_modify(|v| *v = None)
                    .or_insert(binding);
            }
            let local = row.get_ref(3)?.as_str()?;
            let slots = if rust_module_slot(row.get_ref(2)?.as_str()?, module, original, local) {
                &mut rust_module_bindings
            } else {
                &mut bindings
            };
            slots
                .entry(file)
                .or_default()
                .entry(local.to_owned())
                .and_modify(|old| {
                    if old != &value {
                        *old = None
                    }
                })
                .or_insert(value);
        }
        drop(rows);
        let mut update = db.prepare("UPDATE code_import SET target=? WHERE rowid=?")?;
        for (id, target) in updates {
            update.execute(params![target, id])?;
        }
        Ok(Self {
            go,
            modules,
            files,
            bindings,
            rust_module_bindings,
            shell_sources,
            parents,
            crates: paths.clone(),
        })
    }

    pub(crate) fn shell_sources(&self, file: i64) -> impl Iterator<Item = i64> + '_ {
        self.shell_sources.get(&file).into_iter().flatten().copied()
    }

    pub(crate) fn import_slot(&self, file: i64, name: &str) -> Option<Option<&Binding>> {
        self.bindings.get(&file)?.get(name).map(Option::as_ref)
    }

    fn imported(&self, file: i64, name: &str) -> Option<&Binding> {
        self.import_slot(file, name).flatten()
    }

    /// Rust permits an impl in a different module from the struct. Require
    /// a matching import in the impl file rather than guessing by type name.
    pub fn implements(&self, file: i64, target: &Target, caller: i64) -> bool {
        // A child impl may import the calling module's exact binding.
        // Never use a glob to resolve a dynamic receiver by name alone.
        if self.parents.get(&file) == Some(&caller)
            && self
                .bindings
                .get(&file)
                .is_none_or(|m| !m.contains_key(&target.owner))
            && self
                .imported(caller, &target.owner)
                .is_some_and(|b| b.file == target.file && b.original == target.owner)
        {
            return true;
        }
        self.imported(file, &target.owner).is_some_and(|b| {
            (b.file == target.file || Some(b.file) == target.forwarded)
                && b.original == target.owner
        })
    }

    // No binding permits the existing heuristic. An explicit but unresolved
    // import blocks fallback, including after its target is removed.
    pub fn lookup(&self, file: i64, path: &str, receiver: &str, name: &str) -> Lookup {
        if path.ends_with(".go") && (receiver.is_empty() || self.go.has_module(Path::new(path))) {
            return self.go.lookup(file, Path::new(path), receiver, name);
        }
        let local = if receiver.is_empty() { name } else { receiver };
        let namespace = self
            .rust_module_bindings
            .get(&file)
            .and_then(|m| m.get(local));
        let ordinary = self.bindings.get(&file).and_then(|m| m.get(local));
        let slot = if receiver.is_empty() {
            // A module lives in the type namespace. A bare call uses the
            // value namespace, where a function can have the same name.
            if ordinary.is_none() && namespace.is_some() {
                return Lookup::SameFile;
            }
            ordinary
        } else {
            namespace.or(ordinary)
        };
        if let Some(slot) = slot {
            let Some(b) = slot else {
                return Lookup::Missing;
            };
            // Follow a single named Rust forwarding import, as in a
            // library root exposing a type declared in another module.
            let first = b.file;
            let b = if path.ends_with(".rs") && b.original != "*" {
                self.imported(b.file, &b.original).unwrap_or(b)
            } else {
                b
            };
            let mut original = b.original.as_str();
            if original == "default" {
                let Some(Some(default)) = self.bindings.get(&b.file).and_then(|m| m.get("default"))
                else {
                    return Lookup::Missing;
                };
                original = &default.original;
            }
            let (symbol, owner) = if receiver.is_empty() {
                (original, "")
            } else if original == "*" {
                (name, "")
            } else {
                (name, original)
            };
            return Lookup::Bound(Target {
                file: b.file,
                forwarded: (first != b.file).then_some(first),
                imported: true,
                manifest: None,
                name: symbol.into(),
                owner: owner.into(),
            });
        }
        if path.ends_with(".rs")
            && (receiver.contains("::") || matches!(receiver, "super" | "crate"))
        {
            if let Some((alias, owner)) = receiver.split_once("::")
                && let Some(binding) = self
                    .rust_module_bindings
                    .get(&file)
                    .and_then(|m| m.get(alias))
                    .map_or_else(|| self.imported(file, alias), Option::as_ref)
                && binding.original == "*"
                && !owner.contains("::")
            {
                return Lookup::Bound(Target {
                    forwarded: None,
                    imported: true,
                    manifest: None,
                    file: binding.file,
                    name: name.into(),
                    owner: owner.into(),
                });
            }
            let path = Path::new(path);
            if let Some(b) = binding(&self.files, path, receiver, "*", &self.crates) {
                return Lookup::Bound(Target {
                    forwarded: None,
                    imported: false,
                    manifest: None,
                    file: b.file,
                    name: name.into(),
                    owner: String::new(),
                });
            }
            if let Some(module) = receiver.strip_prefix("crate::")
                && !module.contains("::")
                && !path.ends_with("main.rs")
                && let Some(&lib) = self.files.get(&rust_root(path).join("lib.rs"))
                && let Some(&Some((file, manifest))) = self.modules.get(&(lib, module.into()))
            {
                return Lookup::Bound(Target {
                    forwarded: Some(lib),
                    imported: true,
                    manifest: Some(manifest),
                    file,
                    name: name.into(),
                    owner: String::new(),
                });
            }
            if let Some((module, owner)) = receiver.rsplit_once("::")
                && let Some(b) = binding(&self.files, path, module, "*", &self.crates)
            {
                return Lookup::Bound(Target {
                    forwarded: None,
                    imported: false,
                    manifest: None,
                    file: b.file,
                    name: name.into(),
                    owner: owner.into(),
                });
            }
            return Lookup::Missing;
        }
        Lookup::Unbound
    }
}

pub enum Lookup {
    Unbound,
    SameFile,
    Missing,
    Bound(Target),
}

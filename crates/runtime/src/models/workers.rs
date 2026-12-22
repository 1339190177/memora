//! Launch configuration belongs to the running model, not a subsequently
//! selected executable. The extra CPU process exists only for a bulk backlog.
use super::{Models, Role};
use anyhow::{Result, ensure};
use std::{
    fs::File,
    io::{Read, Seek},
    net::{Ipv4Addr, TcpListener},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, OnceLock},
    time::{Duration, Instant, SystemTime},
};

pub(crate) struct Embedding {
    pub launch: u64,
    server: PathBuf,
    weights: Vec<Weight>,
    digest: OnceLock<[u8; 32]>,
    pub parallel: bool,
    pub cpu_threads: usize,
}

struct Weight {
    path: PathBuf,
    size: u64,
    modified: SystemTime,
}

impl Weight {
    fn parts(first: &Path) -> Result<Vec<Self>> {
        // llama.cpp opens the remaining GGUF shards itself. They must all
        // participate in the cache identity, even if the first shard matches.
        let split = first
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| s.rsplit_once("-00001-of-"));
        let mut paths = vec![first.to_owned()];
        if let Some((prefix, count)) = split {
            ensure!(
                count.len() == 5 && count.bytes().all(|c| c.is_ascii_digit()),
                "invalid GGUF shard name"
            );
            let total = count.parse::<usize>()?;
            ensure!(total > 0, "invalid GGUF shard count");
            for i in 2..=total {
                paths.push(first.with_file_name(format!("{prefix}-{i:05}-of-{count}.gguf")));
            }
        }
        paths
            .into_iter()
            .map(|path| {
                let meta = path.metadata()?;
                ensure!(meta.is_file(), "expected GGUF file");
                Ok(Self {
                    path,
                    size: meta.len(),
                    modified: meta.modified()?,
                })
            })
            .collect()
    }

    fn check(&self) -> Result<()> {
        let meta = self.path.metadata()?;
        ensure!(
            meta.len() == self.size && meta.modified()? == self.modified,
            "embedding file changed, restart model"
        );
        Ok(())
    }
}

// Some server builds do not understand --help. A capability check must
// never leave workbench startup waiting indefinitely on such a process.
fn server_help(server: &Path, timeout: Duration) -> Result<String> {
    let mut output = tempfile::tempfile()?;
    let mut child = Command::new(server)
        .env_clear()
        .arg("--help")
        .stdin(Stdio::null())
        .stdout(output.try_clone()?)
        .stderr(Stdio::null())
        .spawn()?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                ensure!(status.success(), "llama-server help unavailable");
                break;
            }
            Ok(None) if start.elapsed() < timeout => std::thread::sleep(Duration::from_millis(4)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                anyhow::bail!("llama-server help unavailable");
            }
        }
    }
    output.rewind()?;
    let mut text = String::new();
    output.take(512 * 1024).read_to_string(&mut text)?;
    Ok(text)
}

fn parallel_options(help: &str) -> bool {
    ["--kv-unified", "--kv-unified-per-slot", "--parallel"]
        .iter()
        .all(|flag| {
            help.split_whitespace()
                .any(|word| word.trim_end_matches(',') == *flag)
        })
}

fn helper_threads(cores: usize, cap: Option<usize>) -> usize {
    if cores < 8 {
        return 0;
    }
    (cores / 2).min(6).min(cap.unwrap_or(usize::MAX))
}

impl Embedding {
    pub(crate) fn new(server: PathBuf, model: PathBuf) -> Result<Self> {
        let weights = Weight::parts(&model)?;
        let help = server_help(&server, Duration::from_secs(1)).unwrap_or_default();
        let parallel = parallel_options(&help);
        let cores = std::thread::available_parallelism().map_or(1, usize::from);
        let cpu_threads = if parallel
            && cfg!(all(target_os = "macos", target_arch = "aarch64"))
            && cores >= 8
            && help.contains("--no-op-offload")
            && help.contains("--device")
        {
            let cap = std::env::var("MEMORA_INDEX_CPU_THREADS")
                .ok()
                .and_then(|s| s.parse().ok());
            helper_threads(cores, cap)
        } else {
            0
        };
        use std::sync::atomic::{AtomicU64, Ordering};
        static LAUNCH: AtomicU64 = AtomicU64::new(1);
        Ok(Self {
            launch: LAUNCH.fetch_add(1, Ordering::Relaxed),
            server,
            weights,
            parallel,
            cpu_threads,
            digest: OnceLock::new(),
        })
    }

    // Compute once per loaded weight on the background thread, never during a
    // UI dispatch. A renamed GGUF with identical contents has the same cache.
    pub fn fingerprint(&self) -> Result<[u8; 32]> {
        for part in &self.weights {
            part.check()?;
        }
        if let Some(hash) = self.digest.get() {
            return Ok(*hash);
        }
        let mut hash = blake3::Hasher::new();
        for part in &self.weights {
            if self.weights.len() > 1 {
                hash.update(&part.size.to_le_bytes());
            }
            hash.update_reader(File::open(&part.path)?)?;
            part.check()?;
        }
        Ok(*self.digest.get_or_init(|| *hash.finalize().as_bytes()))
    }

    pub(crate) fn configure(&self, cmd: &mut Command) {
        if self.parallel {
            // Keep the full context for single long requests. Unified KV shares
            // the fixed 8192 pool, rather than partitioning it into 256s.
            cmd.args(["-np", "32", "--kv-unified", "--kv-unified-per-slot", "8192"]);
        } else {
            cmd.args(["-np", "1"]);
        }
    }

    fn start_helper(&self) -> Result<(Child, u16)> {
        ensure!(self.cpu_threads > 0, "CPU embedding helper unavailable");
        for part in &self.weights {
            part.check()?;
        }
        let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?
            .local_addr()?
            .port();
        let threads = self.cpu_threads.to_string();
        let mut cmd = Command::new(&self.server);
        cmd.env_clear()
            .args([
                "--offline",
                "--no-ui",
                "--host",
                memora_model::LOOPBACK,
                "--port",
                &port.to_string(),
                "-m",
            ])
            .arg(&self.weights[0].path)
            .args(Role::Embed.args());
        self.configure(&mut cmd);
        let child = cmd
            .args([
                "--device",
                "none",
                "--no-op-offload",
                "-ngl",
                "0",
                "-t",
                &threads,
                "-tb",
                &threads,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        Ok((child, port))
    }
}

impl Models {
    pub(crate) fn managed_embedding(&mut self) -> Option<(u32, Arc<Embedding>)> {
        self.reap();
        Some((self.owned.get(&Role::Embed)?.id(), self.embedding.clone()?))
    }

    pub(crate) fn embedding_identity(&mut self, port: u16) -> Result<(u64, u32)> {
        // A saved embedding port can differ from the still-running managed
        // listener. Treat that configured port as an external server.
        if self
            .managed_embed_port()
            .is_some_and(|managed| managed != port)
        {
            return Ok((0, 0));
        }
        let Some((pid, config)) = self.managed_embedding() else {
            return Ok((0, 0));
        };
        ensure!(
            self.managed_embed_port() == Some(port),
            "embedding port changed"
        );
        for w in &config.weights {
            w.check()?;
        }
        Ok((config.launch, pid))
    }

    pub(crate) fn helper(&mut self, pid: u32) -> Result<(u32, u16)> {
        let Some((primary, config)) = self.managed_embedding() else {
            anyhow::bail!("embedding service stopped")
        };
        ensure!(primary == pid, "embedding service changed");
        if self.cpu.is_none() {
            self.cpu = Some(config.start_helper()?);
        }
        let (child, port) = self.cpu.as_mut().unwrap();
        if child.try_wait()?.is_some() {
            self.cpu = None;
            anyhow::bail!("CPU embedding helper exited");
        }
        Ok((child.id(), *port))
    }

    pub(crate) fn helper_matches(&mut self, pid: u32, helper: u32, port: u16) -> bool {
        self.managed_embedding().is_some_and(|(primary, config)| {
            primary == pid && config.weights.iter().all(|w| w.check().is_ok())
        }) && self.cpu.as_mut().is_some_and(|(child, p)| {
            *p == port && child.id() == helper && matches!(child.try_wait(), Ok(None))
        })
    }

    pub(crate) fn stop_helper(&mut self) {
        if let Some((mut child, _)) = self.cpu.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[test]
fn require_both_unified_kv_and_an_explicit_slot_limit() {
    assert!(!parallel_options("--parallel --kv-unified,"));
    assert!(!parallel_options("--parallel --kv-unified-per-slot"));
    assert!(parallel_options(
        "--parallel --kv-unified, --kv-unified-per-slot"
    ));
}

#[test]
fn leave_cores_for_ui_and_keep_an_explicit_cpu_cap() {
    assert_eq!(helper_threads(4, None), 0);
    assert_eq!(helper_threads(8, None), 4);
    assert_eq!(helper_threads(16, None), 6);
    assert_eq!(helper_threads(16, Some(1)), 1);
    assert_eq!(helper_threads(16, Some(0)), 0);
    assert_eq!(helper_threads(16, Some(20)), 6);
}

#[test]
fn fingerprints_cover_all_shards_and_cached_weights_are_rechecked() -> Result<()> {
    let folder = tempfile::tempdir()?;
    let first = folder.path().join("sample-00001-of-00002.gguf");
    let second = folder.path().join("sample-00002-of-00002.gguf");
    std::fs::write(&first, "GGUF part 1")?;
    let open = |path: &Path| Embedding::new(folder.path().join("unavailable"), path.to_owned());
    assert!(open(&first).is_err());
    std::fs::write(&second, "GGUF part 2")?;
    let model = open(&first)?;
    assert!(!model.parallel);
    let digest = model.fingerprint()?;
    std::fs::write(&second, "GGUF replaced shard")?;
    assert!(model.fingerprint().is_err());
    assert_ne!(open(&first)?.fingerprint()?, digest);
    let single = folder.path().join("single.gguf");
    std::fs::copy(&first, &single)?;
    assert_eq!(
        open(&single)?.fingerprint()?,
        *blake3::hash(b"GGUF part 1").as_bytes()
    );
    Ok(())
}

#[cfg(all(unix, test))]
#[test]
fn a_hung_capability_check_is_stopped() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir()?;
    let file = temp.path().join("llama-server");
    std::fs::write(&file, "#!/bin/sh\nexec /bin/sleep 10\n")?;
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o700))?;
    let start = Instant::now();
    assert!(server_help(&file, Duration::from_millis(40)).is_err());
    assert!(start.elapsed() < Duration::from_secs(3));
    Ok(())
}

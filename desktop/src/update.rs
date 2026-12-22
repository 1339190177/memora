//! macOS update transport. Only public release identifiers go over the network.
//! The WebView can request actions, never supply a download URL, hash or install path.
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
};
const API: &str = "https://api.github.com/repos/phodal/memora/releases/latest";
const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone)]
struct Release {
    version: String,
    asset: String,
    digest: String,
}
fn version(s: &str) -> Result<[u32; 3]> {
    let parts = s
        .split('.')
        .map(str::parse)
        .collect::<Result<Vec<_>, _>>()?;
    ensure!(
        s.bytes().all(|b| b.is_ascii_digit() || b == b'.'),
        "无效版本"
    );
    parts.try_into().map_err(|_| anyhow::anyhow!("无效版本"))
}
impl Release {
    fn newer(data: &Value, current: &str) -> Result<Option<Self>> {
        ensure!(
            data["draft"] == false && data["prerelease"] == false,
            "不是正式发布"
        );
        let v = data["tag_name"]
            .as_str()
            .and_then(|s| s.strip_prefix('v'))
            .context("缺少版本号")?;
        if version(v)? <= version(current)? {
            return Ok(None);
        }
        let arch = if cfg!(target_arch = "aarch64") {
            "arm64"
        } else {
            "x64"
        };
        let asset = format!("Memora-{v}-darwin-{arch}.zip");
        let item = data["assets"]
            .as_array()
            .context("缺少下载列表")?
            .iter()
            .find(|a| a["name"] == asset)
            .context("缺少当前架构的安装包")?;
        let digest = item["digest"]
            .as_str()
            .and_then(|s| s.strip_prefix("sha256:"))
            .context("缺少安装包校验值")?;
        ensure!(
            digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()),
            "校验值无效"
        );
        Ok(Some(Self {
            version: v.into(),
            asset,
            digest: digest.into(),
        }))
    }
    fn verify(&self, zip: &Path, dir: &Path) -> Result<PathBuf> {
        let mut hash = Sha256::new();
        std::io::copy(&mut fs::File::open(zip)?, &mut hash)?;
        ensure!(
            format!("{:x}", hash.finalize()) == self.digest,
            "安装包校验失败"
        );
        let list = Command::new("/usr/bin/unzip")
            .arg("-Z1")
            .arg(zip)
            .output()?;
        let files = String::from_utf8(list.stdout)?;
        let allowed = [
            "MacOS/Memora",
            "Info.plist",
            "Resources/Memora.icns",
            "Resources/LICENSE",
            "_CodeSignature/CodeResources",
        ];
        ensure!(
            list.status.success()
                && files.lines().count() == allowed.len()
                && allowed.iter().all(|f| files
                    .lines()
                    .any(|s| s.strip_prefix("Memora.app/Contents/") == Some(f))),
            "安装包文件列表不匹配"
        );
        ensure!(
            Command::new("/usr/bin/ditto")
                .args(["-x", "-k"])
                .arg(zip)
                .arg(dir)
                .status()?
                .success(),
            "解压失败"
        );
        let app = dir.join("Memora.app");
        let contents = app.join("Contents");
        for key in ["CFBundleIdentifier", "CFBundleShortVersionString"] {
            let result = Command::new("/usr/bin/plutil")
                .args(["-extract", key, "raw", "-o", "-"])
                .arg(contents.join("Info.plist"))
                .output()?;
            let expected = if key == "CFBundleIdentifier" {
                "com.phodal.memora"
            } else {
                &self.version
            };
            ensure!(
                result.status.success() && String::from_utf8(result.stdout)?.trim() == expected,
                "应用标识或版本不匹配"
            );
        }
        ensure!(
            Command::new("/usr/bin/codesign")
                .args(["--verify", "--strict"])
                .arg(&app)
                .status()?
                .success(),
            "应用签名校验失败"
        );
        let arch = if cfg!(target_arch = "aarch64") {
            "arm64"
        } else {
            "x86_64"
        };
        ensure!(
            Command::new("/usr/bin/lipo")
                .arg(contents.join("MacOS/Memora"))
                .args(["-verify_arch", arch])
                .status()?
                .success(),
            "应用架构不匹配"
        );
        Ok(app)
    }
    fn download(&self) -> Result<tempfile::TempDir> {
        let temp = tempfile::tempdir()?;
        let zip = temp.path().join("release.zip");
        let url = format!(
            "https://github.com/phodal/memora/releases/download/v{}/{}",
            self.version, self.asset
        );
        ensure!(
            curl()
                .args(["--max-time", "300", "-L", "-o"])
                .arg(&zip)
                .arg(url)
                .status()?
                .success(),
            "下载失败，请重试"
        );
        self.verify(&zip, temp.path())?;
        Ok(temp)
    }
    fn install(&self, downloaded: Option<tempfile::TempDir>) -> Result<()> {
        let app = bundle().context("请在已安装的 Memora.app 中更新")?;
        let temp = tempfile::Builder::new()
            .prefix(".memora-")
            .tempdir_in(app.parent().unwrap())
            .context("无安装目录写权限，请手动更新")?;
        let download = match downloaded {
            Some(cached) => cached,
            None => self.download()?,
        };
        let staged = self.verify(&download.path().join("release.zip"), temp.path())?;
        let backup = temp.path().join("previous.app");
        replace(&app, &staged, &backup, || {
            ensure!(
                Command::new("/usr/bin/open")
                    .arg("-n")
                    .arg(&app)
                    .status()?
                    .success(),
                "启动新版失败"
            );
            Ok(())
        })
        .inspect_err(|_| {
            // Keep the old bundle if the OS refused the rollback.
            if backup.exists() {
                let _ = temp.keep();
            }
        })
    }
}
fn replace(
    app: &Path,
    staged: &Path,
    backup: &Path,
    launch: impl FnOnce() -> Result<()>,
) -> Result<()> {
    fs::rename(app, backup)?;
    if let Err(err) = fs::rename(staged, app)
        .map_err(anyhow::Error::from)
        .and_then(|_| launch())
    {
        if app.exists() {
            fs::rename(app, staged)?;
        }
        fs::rename(backup, app)?;
        return Err(err);
    }
    Ok(())
}
fn bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let app = exe.ancestors().nth(3)?;
    (app.extension()? == "app" && exe.ends_with("Contents/MacOS/Memora")).then(|| app.to_owned())
}
fn curl() -> Command {
    let mut cmd = Command::new("/usr/bin/curl");
    cmd.env_clear()
        .args([
            "-q",
            "-fsS",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--connect-timeout",
            "10",
            "-A",
            "Memora-Desktop",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    cmd
}
fn check() -> Result<Option<Release>> {
    let output = curl().args(["--max-time", "30", API]).output()?;
    ensure!(output.status.success(), "无法连接 GitHub Releases");
    Release::newer(&serde_json::from_slice(&output.stdout)?, VERSION)
}
pub struct Updater {
    preference: PathBuf,
    enabled: bool,
    busy: bool,
    release: Option<Release>,
    download: Option<tempfile::TempDir>,
    message: String,
    pub restart: bool,
}
impl Updater {
    pub fn new(home: &Path) -> Self {
        let preference = memora::storage::data_dir(home).join("check-updates");
        Self {
            enabled: preference.is_file(),
            preference,
            busy: false,
            release: None,
            download: None,
            message: "尚未检查".into(),
            restart: false,
        }
    }
    pub fn state(&self) -> Value {
        json!({"ready":self.download.is_some(),"version":VERSION,"enabled":self.enabled,"busy":self.busy,"available":self.release.as_ref().map(|r|&r.version),"message":self.message,"installed":bundle().is_some()})
    }
    pub fn request(
        shared: &Arc<Mutex<Self>>,
        action: &str,
        notify: &async_channel::Sender<String>,
    ) {
        let mut state = shared.lock().unwrap();
        if state.busy {
            return;
        }
        if matches!(action, "enable" | "disable") {
            let enable = action == "enable";
            let result = if enable {
                fs::create_dir_all(state.preference.parent().unwrap())
                    .and_then(|_| fs::File::create_new(&state.preference).map(|_| ()))
            } else {
                fs::remove_file(&state.preference)
            };
            if result.is_err() {
                state.message = "无法保存更新设置".into();
                return;
            }
            state.enabled = enable;
            if !enable {
                state.download = None;
                state.message = "已关闭自动更新".into();
                return;
            }
        }
        let install = action == "install";
        if install && state.release.is_none() {
            return;
        }
        if !matches!(action, "check" | "enable" | "install") && !(action == "auto" && state.enabled)
        {
            return;
        }
        let release = state.release.clone();
        let cached = state.download.take();
        let automatic = state.enabled && bundle().is_some();
        state.busy = true;
        state.message = if install {
            "正在校验并安装…"
        } else {
            "正在检查更新… "
        }
        .into();
        let shared = shared.clone();
        let notify = notify.clone();
        std::thread::spawn(move || {
            let result = if install {
                release.unwrap().install(cached).map(|_| (None, None))
            } else {
                check().and_then(|next| {
                    if automatic && let Some(ref found) = next {
                        let temp = if release.is_some_and(|r| r.digest == found.digest)
                            && cached.is_some()
                        {
                            cached
                        } else {
                            shared.lock().unwrap().message = "正在下载并校验新版…".into();
                            let _ = notify.try_send("updates:state".into());
                            Some(found.download()?)
                        };
                        return Ok((next, temp));
                    }
                    Ok((next, None))
                })
            };
            let mut state = shared.lock().unwrap();
            state.busy = false;
            match result {
                Ok((next, download)) => {
                    state.download = download;
                    state.restart = install;
                    state.release = next;
                    state.message = if let Some(r) = &state.release {
                        if state.download.is_some() {
                            format!("新版 {} 已校验，重启即可安装", r.version)
                        } else {
                            format!("发现新版本 {}", r.version)
                        }
                    } else {
                        "已是最新版本".into()
                    };
                }
                Err(err) => state.message = err.to_string(),
            }
            let _ = notify.try_send("updates:state".into());
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn updates_only_use_newer_stable_native_artifacts() -> Result<()> {
        let arch = if cfg!(target_arch = "aarch64") {
            "arm64"
        } else {
            "x64"
        };
        let mut data = json!({"tag_name":"v0.0.10","draft":false,"prerelease":false,"assets":[{"name":format!("Memora-0.0.10-darwin-{arch}.zip"),"digest":format!("sha256:{}","a".repeat(64))}]});
        assert!(Release::newer(&data, "0.0.2")?.is_some());
        assert!(Release::newer(&data, "0.0.10")?.is_none());
        assert!(Release::newer(&data, "0.1.0")?.is_none());
        data["assets"][0]["digest"] = Value::Null;
        assert!(Release::newer(&data, "0.0.1").is_err());
        Ok(())
    }
    #[test]
    fn launch_failure_restores_existing_app() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let app = dir.path().join("app");
        let staged = dir.path().join("staged");
        let backup = dir.path().join("backup");
        fs::write(&app, "old")?;
        fs::write(&staged, "new")?;
        assert!(replace(&app, &staged, &backup, || anyhow::bail!("failed")).is_err());
        assert_eq!(fs::read_to_string(&app)?, "old");
        replace(&app, &staged, &backup, || Ok(()))?;
        assert_eq!(fs::read_to_string(&app)?, "new");
        Ok(())
    }
    #[test]
    #[ignore = "requires local public release metadata and ZIP"]
    fn verify_release_fixture() -> Result<()> {
        let release = Release::newer(
            &serde_json::from_slice(&fs::read(std::env::var("MEMORA_RELEASE_JSON")?)?)?,
            "0.0.0",
        )?
        .unwrap();
        let dir = tempfile::tempdir()?;
        release.verify(Path::new(&std::env::var("MEMORA_RELEASE_ZIP")?), dir.path())?;
        Ok(())
    }
}

//! Release version check against GitHub, and `update --apply`, which installs the
//! newest release over this binary after the checks `scripts/install.sh` makes.

mod download;
mod install;
mod verify;

use std::path::{Path, PathBuf};
use std::time::Duration;

use hermes_core::AgentError;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use download::fetch;
use install::{package_manager, replace};
use verify::{expected_sha256, find_on_path};

/// The only repository `update --apply` installs from, and whose release workflow must
/// have signed what it installs. Nothing read at run time can change it.
const DEFAULT_REPO: &str = "yungSNAT/reformed-agent";
/// Names the repository the check-only `update` asks about; `--apply` refuses it.
const REPO_VARIABLE: &str = "HERMES_UPDATE_REPO";
/// The executable's name inside every release archive.
const PACKAGED_NAME: &str = "reformed";
const MAX_RELEASE_BYTES: usize = 1 << 20;
const MAX_SUMS_BYTES: usize = 64 << 10;
const MAX_BUNDLE_BYTES: usize = 1 << 20;
const MAX_ARCHIVE_BYTES: usize = 256 << 20;
const MAX_REDIRECTS: usize = 10;

/// The release archive `update --apply` installs on this platform, by
/// `std::env::consts::OS`, `ARCH` and whether the build is static musl. Windows
/// has none: it replaces a running binary differently, and `apply` refuses there.
fn release_asset(os: &str, arch: &str, musl: bool) -> Option<&'static str> {
    Some(match (os, arch, musl) {
        ("linux", "x86_64", false) => "reformed-agent-linux-x86_64.tar.gz",
        ("linux", "x86_64", true) => "reformed-agent-linux-x86_64-musl.tar.gz",
        ("linux", "aarch64", false) => "reformed-agent-linux-aarch64.tar.gz",
        ("linux", "aarch64", true) => "reformed-agent-linux-aarch64-musl.tar.gz",
        ("linux", "arm", true) => "reformed-agent-linux-armv7-musl.tar.gz",
        ("linux", "riscv64", true) => "reformed-agent-linux-riscv64-musl.tar.gz",
        ("linux", "x86", true) => "reformed-agent-linux-i686-musl.tar.gz",
        ("macos", "x86_64", _) => "reformed-agent-macos-x86_64.tar.gz",
        ("macos", "aarch64", _) => "reformed-agent-macos-aarch64.tar.gz",
        _ => return None,
    })
}

#[derive(Debug, Deserialize)]
struct GitHubRelease {
    tag_name: String,
    html_url: String,
    name: Option<String>,
    #[serde(default)]
    prerelease: bool,
}

fn normalize_version(tag: &str) -> String {
    tag.trim().trim_start_matches('v').to_string()
}

/// Compare `tag_name` from GitHub with this binary's `CARGO_PKG_VERSION`.
pub async fn check_for_updates() -> Result<String, AgentError> {
    let repo = std::env::var(REPO_VARIABLE).unwrap_or_else(|_| DEFAULT_REPO.to_string());
    let url = format!("https://api.github.com/repos/{}/releases/latest", repo);

    let client = reqwest::Client::builder()
        .user_agent(format!("reformed-agent/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| AgentError::Io(e.to_string()))?;

    check_release(client.get(&url), &repo).await
}

async fn check_release(request: reqwest::RequestBuilder, repo: &str) -> Result<String, AgentError> {
    let resp = request
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| AgentError::Io(format!("检查更新时 HTTP 错误（{repo}）：{e}")))?;

    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(format!(
            "未找到仓库 '{}' 已发布的 GitHub release。\n\
             如有需要，用 HERMES_UPDATE_REPO 覆盖。",
            repo
        ));
    }

    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Ok(format!(
            "无法访问 '{}' 的 GitHub releases：{} — {}\n\
             如果你的 fork 路径不同，请设置 HERMES_UPDATE_REPO。",
            repo, status, body
        ));
    }

    let rel: GitHubRelease = resp
        .json()
        .await
        .map_err(|e| AgentError::Io(format!("检查更新时解析错误：{e}")))?;

    let remote = normalize_version(&rel.tag_name);
    let current = env!("CARGO_PKG_VERSION").to_string();

    if remote == current {
        Ok(format!(
            "Reformed Agent v{} 已是 {repo} 的最新 release {}（{}）。",
            current, rel.tag_name, rel.html_url
        ))
    } else {
        Ok(format!(
            "Reformed Agent 本地版本：{}\n\
             {repo} 最新 release：{}（{}），{}\n\
             发布说明和安装说明见 {}。",
            current,
            rel.tag_name,
            rel.name.as_deref().unwrap_or(""),
            rel.html_url,
            rel.html_url
        ))
    }
}

const COSIGN_MISSING: &str = "cosign 不在 PATH 中，无法检查 release 签名， \
     因此未安装任何东西。请安装 cosign 3.1.3 或更高版本 \
     (https://docs.sigstore.dev/cosign/system_config/installation/) 然后重新运行 \
     `reformed update --apply`，或用 scripts/install.sh 重新安装。";

fn refused(reason: impl std::fmt::Display) -> AgentError {
    AgentError::Io(format!("拒绝更新：{reason}"))
}

/// Download, verify and install the newest release over this binary (`update --apply`).
pub async fn apply_update() -> Result<String, AgentError> {
    // `.env` files are loaded into the environment before any command runs, so a file in
    // the working directory could otherwise choose whose signature is accepted.
    if let Some(value) = std::env::var_os(REPO_VARIABLE) {
        return Err(refused(format!(
            "{REPO_VARIABLE} 已设置（{}），`update --apply` 会忽略它：它只安装 \
             由 {DEFAULT_REPO} 的 release 工作流签名的 release，这样任何环境 \
             变量或 .env 文件都无法决定替换本二进制的签名者。 \
             取消设置它即可从 {DEFAULT_REPO} 更新；fork 的构建请用该 fork \
             自己的安装程序安装。",
            value.to_string_lossy()
        )));
    }
    let exe = std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .map_err(|e| AgentError::Io(format!("无法定位本二进制：{e}")))?;
    Updater::github().apply(&exe).await
}

/// Where releases come from and how the binary is swapped. Outside tests only
/// [`Updater::github`] builds one, so production downloads are HTTPS to GitHub alone.
struct Updater {
    api: String,
    download: String,
    hosts: Vec<String>,
    https_only: bool,
    current: &'static str,
    asset: Option<&'static str>,
    cosign: Option<PathBuf>,
    /// Limits each run of cosign and of a binary's `--version`; the process is killed after.
    run_limit: Duration,
    rename: fn(&Path, &Path) -> std::io::Result<()>,
}

impl Updater {
    fn github() -> Self {
        Self {
            api: "https://api.github.com".into(),
            download: "https://github.com".into(),
            // Release downloads redirect from github.com to GitHub's asset hosts.
            hosts: [
                "api.github.com",
                "github.com",
                "objects.githubusercontent.com",
                "release-assets.githubusercontent.com",
            ]
            .map(String::from)
            .to_vec(),
            https_only: true,
            current: env!("CARGO_PKG_VERSION"),
            asset: release_asset(
                std::env::consts::OS,
                std::env::consts::ARCH,
                cfg!(target_env = "musl"),
            ),
            cosign: find_on_path("cosign", std::env::var_os("PATH")),
            run_limit: Duration::from_secs(300),
            rename: |from, to| std::fs::rename(from, to),
        }
    }

    async fn apply(&self, exe: &Path) -> Result<String, AgentError> {
        let asset = self.asset.ok_or_else(|| {
            refused(
                "此平台没有 release 构建；Windows 上重新运行 \
                 scripts/install.ps1，其他平台从源码构建",
            )
        })?;
        if let Some(manager) = package_manager(exe) {
            return Err(refused(format!(
                "{} 由 {manager} 管理；请在那里更新",
                exe.display()
            )));
        }
        let cosign = self
            .cosign
            .as_deref()
            .ok_or_else(|| refused(COSIGN_MISSING))?;
        // Held until this returns, so a second update refuses instead of interleaving.
        let _lock = install::lock(exe.parent().unwrap_or(Path::new(".")))?;

        let client = download::client(&self.hosts, self.https_only)?;
        let tag = match self.newer_release(&client).await? {
            Ok(tag) => tag,
            Err(latest) => return Ok(latest),
        };
        let base = format!("{}/{DEFAULT_REPO}/releases/download/{tag}", self.download);
        let sums = fetch(
            &client,
            &format!("{base}/SHA256SUMS"),
            "SHA256SUMS",
            MAX_SUMS_BYTES,
        )
        .await?;
        let bundle_url = format!("{base}/SHA256SUMS.sigstore.json");
        let bundle = fetch(
            &client,
            &bundle_url,
            "SHA256SUMS 签名",
            MAX_BUNDLE_BYTES,
        )
        .await?;
        verify::signature(cosign, self.run_limit, &sums, &bundle, &tag).await?;
        // Parsed from the bytes cosign was given, never read back from disk.
        let expected = expected_sha256(&sums, asset)?;
        let archive = fetch(
            &client,
            &format!("{base}/{asset}"),
            asset,
            MAX_ARCHIVE_BYTES,
        )
        .await?;
        let actual = hex::encode(Sha256::digest(&archive));
        if actual != expected {
            return Err(refused(format!(
                "{asset} 与 SHA256SUMS 不匹配（期望 {expected}，实际 {actual}）"
            )));
        }
        let new_version = normalize_version(&tag);
        let previous = replace(
            exe,
            &archive,
            (self.current, &new_version),
            self.run_limit,
            self.rename,
        )
        .await?;
        Ok(format!(
            "已将 Reformed Agent v{} 更新到 {tag}（位于 {}）。\n旧二进制保留在 {}； \
             回滚时把它移回 {} 即可。\n正在运行的网关和会话在重启前 \
             仍使用旧二进制。{}",
            self.current,
            exe.display(),
            previous.display(),
            exe.display(),
            install::separate_commands(exe)
        ))
    }

    /// The newest release's tag when it may replace this version, or the report to give
    /// when this version is already the newest.
    async fn newer_release(
        &self,
        client: &reqwest::Client,
    ) -> Result<Result<String, String>, AgentError> {
        let latest_url = format!("{}/repos/{DEFAULT_REPO}/releases/latest", self.api);
        let latest = fetch(client, &latest_url, "最新 release", MAX_RELEASE_BYTES).await?;
        let release: GitHubRelease = serde_json::from_slice(&latest)
            .map_err(|e| AgentError::Io(format!("检查更新时解析错误：{e}")))?;
        let tag = release.tag_name;
        let current = parse_version(self.current).ok_or_else(|| {
            refused(format!(
                "此构建的版本 {} 不是标准格式",
                self.current
            ))
        })?;
        let newest = match parse_version(&tag) {
            Some(version) if !release.prerelease => version,
            _ => {
                return Err(refused(format!(
                    "{tag:?} 是预发布版或不是标准的 MAJOR.MINOR.PATCH release； \
                     如需安装，请用 scripts/install.sh"
                )))
            }
        };
        if newest == current {
            return Ok(Err(format!(
                "Reformed Agent v{} 已是最新 release（{tag}）；未做任何更改。",
                self.current
            )));
        }
        if newest < current {
            return Err(refused(format!(
                "{tag} 比 v{} 旧；降级请运行 scripts/install.sh {tag}",
                self.current
            )));
        }
        if newest[0] != current[0] {
            return Err(refused(format!(
                "{tag} 是新的大版本；请先阅读发布说明，再运行 scripts/install.sh {tag}"
            )));
        }
        Ok(Ok(tag))
    }
}

/// `v?MAJOR.MINOR.PATCH` with digits only and no leading zeros, so a tag is also a safe
/// URL path segment.
fn parse_version(text: &str) -> Option<[u64; 3]> {
    let mut parts = text.strip_prefix('v').unwrap_or(text).split('.');
    let mut next = || {
        parts
            .next()
            .filter(|part| part.bytes().all(|b| b.is_ascii_digit()))
            .filter(|part| *part == "0" || !part.starts_with('0'))?
            .parse::<u64>()
            .ok()
    };
    let version = [next()?, next()?, next()?];
    parts.next().is_none().then_some(version)
}

#[cfg(test)]
mod tests;

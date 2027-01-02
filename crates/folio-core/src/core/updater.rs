use std::cmp::Ordering;
use std::path::Path;
use std::time::{Duration, Instant};

use reqwest::header::{HeaderValue, ACCEPT, USER_AGENT};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;
use url::Url;

use crate::core::http::{HttpClient, HttpError, HttpRequest};

pub const DEFAULT_GITHUB_REPO: &str = "windowsxd7/folio-mac";
const CHECK_TIMEOUT: Duration = Duration::from_secs(12);
const ASSET_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const MAX_CHECKSUM_BYTES: usize = 64 * 1024;
const MAX_UNKNOWN_ASSET_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const RELEASES_PER_PAGE: u8 = 15;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum PreId {
    Num(u64),
    Text(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    prerelease: Option<Vec<PreId>>,
}

impl SemVer {
    pub fn parse(raw: &str) -> Option<Self> {
        let s = strip_v(raw.trim());
        let s = s.split_once('+').map_or(s, |(base, _)| base);
        let (core, pre_raw) = s.split_once('-').map_or((s, None), |(c, p)| (c, Some(p)));
        let mut p = core.split('.');
        let (major, minor, patch) = (
            parse_ascii_u64(p.next()?)?,
            parse_ascii_u64(p.next()?)?,
            parse_ascii_u64(p.next()?)?,
        );
        if p.next().is_some() {
            return None;
        }
        let prerelease = match pre_raw {
            None => None,
            Some("") => return None,
            Some(pre) => Some(
                pre.split('.')
                    .map(|seg| {
                        (!seg.is_empty()).then(|| {
                            parse_ascii_u64(seg)
                                .map_or_else(|| PreId::Text(seg.to_string()), PreId::Num)
                        })
                    })
                    .collect::<Option<Vec<_>>>()?,
            ),
        };
        Some(Self {
            major,
            minor,
            patch,
            prerelease,
        })
    }

    pub fn is_prerelease(&self) -> bool {
        self.prerelease.is_some()
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.prerelease, &other.prerelease) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => a.cmp(b),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn strip_v(s: &str) -> &str {
    s.strip_prefix(['v', 'V']).unwrap_or(s)
}

fn parse_ascii_u64(s: &str) -> Option<u64> {
    (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        .then(|| s.parse().ok())
        .flatten()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateCheckResult {
    pub current_version: String,
    pub latest_version: String,
    pub latest_tag: String,
    pub is_prerelease: bool,
    pub has_update: bool,
    pub release_name: String,
    pub release_notes: String,
    pub release_url: String,
    pub published_at: Option<String>,
    pub tarball_url: Option<String>,
    pub tarball_name: Option<String>,
    pub tarball_size: Option<u64>,
    pub dmg_url: Option<String>,
    pub checksums_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateProgressEvent {
    /// One of `"downloading"|"verifying"|"extracting"|"installing"|"restarting"|"completed"|"failed"`.
    pub stage: String,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub message: String,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    url: Option<String>,
    browser_download_url: String,
    size: Option<u64>,
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    name: Option<String>,
    body: Option<String>,
    html_url: Option<String>,
    published_at: Option<String>,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

fn normalize_repo(repo: &str) -> Result<String, String> {
    let ok = |s: &str| {
        !s.is_empty()
            && !matches!(s, "." | "..")
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    let (o, n) = repo
        .trim()
        .split_once('/')
        .filter(|(o, n)| ok(o) && ok(n))
        .ok_or_else(|| "更新仓库标识格式无效，应为 owner/repo。".to_string())?;
    Ok(format!("{o}/{n}"))
}

/// Allow only HTTPS GitHub release & release-asset URLs scoped to `repo`.
pub fn validate_github_release_url(url: &str, repo: &str) -> Result<(), String> {
    let repo = normalize_repo(repo)?.to_ascii_lowercase();
    let p = Url::parse(url).map_err(|_| "更新地址不是合法的 URL。".to_string())?;
    if p.scheme() != "https"
        || !p.username().is_empty()
        || p.password().is_some()
        || !matches!(p.port(), None | Some(443))
    {
        return Err("更新地址必须使用无凭据的 HTTPS 默认端口。".into());
    }
    let host = p.host_str().unwrap_or("").to_ascii_lowercase();
    let path = p.path().to_ascii_lowercase();
    let gh = format!("/{repo}/releases");
    let allowed = match host.as_str() {
        "github.com" => path == gh || path.starts_with(&format!("{gh}/")),
        "api.github.com" => path.starts_with(&format!("/repos/{repo}/releases/")),
        "objects.githubusercontent.com" | "release-assets.githubusercontent.com" => true,
        _ => false,
    };
    allowed
        .then_some(())
        .ok_or_else(|| format!("已拒绝不受信任的更新地址来源: {host}"))
}

/// Parse `shasum -a 256` output lines (`<64hex>  <filename>` or `<64hex> *<filename>`).
pub fn parse_sha256sums(content: &str, filename: &str) -> Option<String> {
    let target = filename.trim();
    (!target.is_empty()).then_some(())?;
    content.lines().find_map(|raw| {
        let line = raw.trim();
        let (hash, rest) = line.split_once(char::is_whitespace)?;
        if line.starts_with('#') || hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return None;
        }
        let name = rest.trim_start();
        let name = name.strip_prefix('*').unwrap_or(name);
        (name.strip_prefix("./").unwrap_or(name) == target).then(|| hash.to_ascii_lowercase())
    })
}

fn pick_asset<'a>(
    assets: &'a [GhAsset],
    repo: &str,
    suffix: &str,
    arm: bool,
) -> Option<&'a GhAsset> {
    assets
        .iter()
        .filter(|a| {
            let low = a.name.to_ascii_lowercase();
            low.ends_with(suffix)
                && (suffix != "sha256sums.txt" || low == suffix)
                && validate_github_release_url(&a.browser_download_url, repo).is_ok()
        })
        .max_by_key(|a| arm && a.name.to_ascii_lowercase().contains("aarch64"))
}

fn map_http_err(err: HttpError) -> String {
    match err {
        HttpError::BlockedByOfflineLock { .. } => err.to_string(),
        other => format!("检查更新网络请求失败: {other}"),
    }
}

fn github_get(
    http: &HttpClient,
    url: &str,
    ua: HeaderValue,
    timeout: Option<Duration>,
) -> Result<HttpRequest, String> {
    let mut req = http
        .request(reqwest::Method::GET, url)
        .map_err(map_http_err)?
        .header(USER_AGENT, ua);
    if let Some(t) = timeout {
        req = req.timeout(t);
    }
    if Url::parse(url).is_ok_and(|u| matches!(u.host_str(), Some("api.github.com" | "github.com")))
    {
        if let Some(tok) = std::env::var("FOLIO_GITHUB_TOKEN")
            .or_else(|_| std::env::var("GITHUB_TOKEN"))
            .ok()
            .filter(|s| !s.trim().is_empty())
        {
            req = req.bearer_auth(tok.trim());
        }
    }
    Ok(req)
}

fn ua_header(ua: &str) -> Result<HeaderValue, String> {
    HeaderValue::from_str(ua).map_err(|_| "无效的 User-Agent 请求头。".into())
}

/// Check GitHub Releases (including prereleases, excluding drafts) via [`HttpClient`].
pub async fn check_latest_github_release(
    http: &HttpClient,
    current_version: &str,
    repo: &str,
) -> Result<UpdateCheckResult, String> {
    let repo = normalize_repo(repo)?;
    let url = format!("https://api.github.com/repos/{repo}/releases?per_page={RELEASES_PER_PAGE}");
    let ua = HeaderValue::from_str(&format!("folio-mac/{}", current_version.trim()))
        .unwrap_or_else(|_| HeaderValue::from_static("folio-mac"));
    let resp = github_get(http, &url, ua, Some(CHECK_TIMEOUT))?
        .header(
            ACCEPT,
            HeaderValue::from_static("application/vnd.github+json"),
        )
        .send()
        .await
        .map_err(map_http_err)?;
    match resp.status().as_u16() {
        404 => return Err("仓库暂未公开发布或暂无 Release。".into()),
        403 | 429 => return Err("GitHub API 限流，请稍后再试。".into()),
        c if !(200..300).contains(&c) => {
            return Err(format!("检查更新失败（GitHub API HTTP {c}）。"))
        }
        _ => {}
    }
    let body = resp
        .text()
        .await
        .map_err(|e| format!("读取更新信息失败: {}", e.without_url()))?;
    let releases: Vec<GhRelease> =
        serde_json::from_str(&body).map_err(|_| "GitHub Release 响应格式无效。".to_string())?;
    select_latest_release(&releases, current_version, &repo)
}

fn select_latest_release(
    releases: &[GhRelease],
    current_version: &str,
    repo: &str,
) -> Result<UpdateCheckResult, String> {
    let chosen = releases
        .iter()
        .filter(|r| !r.draft)
        .fold(None, |best, rel| {
            let p = SemVer::parse(&rel.tag_name);
            match (&best, &p) {
                (None, _) | (Some((_, None)), Some(_)) => Some((rel, p)),
                (Some((_, Some(b))), Some(v)) if v > b => Some((rel, p)),
                _ => best,
            }
        });
    let (rel, parsed) = chosen.ok_or_else(|| "仓库暂未公开发布或暂无 Release。".to_string())?;
    let (latest_tag, current_clean) = (rel.tag_name.trim().to_string(), current_version.trim());
    let latest_version = strip_v(&latest_tag).to_string();
    let has_update = match (SemVer::parse(current_clean), parsed.as_ref()) {
        (Some(cur), Some(lat)) => lat > &cur,
        _ => !latest_version.is_empty() && latest_version != strip_v(current_clean),
    };
    let (tb, dmg, cs) = (
        pick_asset(&rel.assets, repo, ".app.tar.gz", true),
        pick_asset(&rel.assets, repo, ".dmg", true),
        pick_asset(&rel.assets, repo, "sha256sums.txt", false),
    );
    let asset_url = |asset: &GhAsset| {
        let prefix = format!("/repos/{}/releases/assets/", repo.to_ascii_lowercase());
        asset
            .url
            .as_ref()
            .filter(|url| {
                validate_github_release_url(url, repo).is_ok()
                    && Url::parse(url).is_ok_and(|parsed| {
                        parsed.host_str() == Some("api.github.com")
                            && parsed
                                .path()
                                .to_ascii_lowercase()
                                .strip_prefix(&prefix)
                                .and_then(parse_ascii_u64)
                                .is_some()
                    })
            })
            .unwrap_or(&asset.browser_download_url)
            .clone()
    };
    Ok(UpdateCheckResult {
        current_version: current_clean.into(),
        is_prerelease: rel.prerelease || parsed.as_ref().is_some_and(SemVer::is_prerelease),
        release_name: rel
            .name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&rel.tag_name)
            .into(),
        release_notes: rel.body.clone().unwrap_or_default(),
        release_url: rel.html_url.clone().unwrap_or_default(),
        published_at: rel.published_at.clone(),
        tarball_url: tb.map(asset_url),
        tarball_name: tb.map(|a| a.name.clone()),
        tarball_size: tb.and_then(|a| a.size),
        dmg_url: dmg.map(|a| a.browser_download_url.clone()),
        checksums_url: cs.map(asset_url),
        latest_version,
        latest_tag,
        has_update,
    })
}

fn infer_github_repo(url: &str) -> String {
    let parsed = Url::parse(url).ok();
    let from_path = parsed.as_ref().and_then(|u| {
        let segs: Vec<&str> = u.path_segments()?.collect();
        let (owner, name) = match u.host_str()?.to_ascii_lowercase().as_str() {
            "github.com" if segs.get(2) == Some(&"releases") => (segs[0], segs[1]),
            "api.github.com"
                if segs.first() == Some(&"repos") && segs.get(3) == Some(&"releases") =>
            {
                (segs[1], segs[2])
            }
            _ => return None,
        };
        normalize_repo(&format!("{owner}/{name}")).ok()
    });
    from_path.unwrap_or_else(|| DEFAULT_GITHUB_REPO.to_string())
}

async fn send_validated_github_get(
    http: &HttpClient,
    url: &str,
    user_agent: &str,
    timeout: Option<Duration>,
) -> Result<reqwest::Response, String> {
    let repo = infer_github_repo(url);
    validate_github_release_url(url, &repo)?;
    let resp = github_get(http, url, ua_header(user_agent)?, timeout)?
        .header(ACCEPT, HeaderValue::from_static("application/octet-stream"))
        .send()
        .await
        .map_err(map_http_err)?;
    validate_github_release_url(resp.url().as_str(), &repo)?;
    Ok(resp)
}

/// Fetch UTF-8 text from a validated GitHub release asset URL (e.g., `SHA256SUMS.txt`).
pub async fn fetch_github_release_text(
    http: &HttpClient,
    url: &str,
    user_agent: &str,
) -> Result<String, String> {
    let mut resp =
        send_validated_github_get(http, url, user_agent, Some(Duration::from_secs(20))).await?;
    if !resp.status().is_success() {
        return Err(format!("下载校验文件失败（HTTP {}）。", resp.status()));
    }
    let mut body = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("读取校验文件失败：{}", e.without_url()))?
    {
        if chunk.len() > MAX_CHECKSUM_BYTES - body.len() {
            return Err("更新校验文件超过大小限制。".into());
        }
        body.extend_from_slice(&chunk);
    }
    String::from_utf8(body).map_err(|_| "更新校验文件不是 UTF-8 文本。".into())
}

/// Stream a validated GitHub release asset to `dest`, reporting `(downloaded, total)` progress.
pub async fn download_github_release_asset<F: FnMut(u64, Option<u64>)>(
    http: &HttpClient,
    url: &str,
    user_agent: &str,
    dest: &Path,
    expected_size: Option<u64>,
    mut on_progress: F,
) -> Result<u64, String> {
    let mut resp = send_validated_github_get(http, url, user_agent, Some(ASSET_TIMEOUT)).await?;
    if !resp.status().is_success() {
        return Err(format!("下载更新包失败（HTTP {}）。", resp.status()));
    }
    let total = resp.content_length().or(expected_size);
    let max = expected_size.unwrap_or(MAX_UNKNOWN_ASSET_BYTES);
    if total.is_some_and(|size| size > max) {
        return Err("更新包响应长度超过发布的大小。".into());
    }
    let mut file = tokio::fs::File::create(dest)
        .await
        .map_err(|e| format!("创建更新包缓存文件失败：{e}"))?;
    let (mut downloaded, mut last_bytes, mut last_emit) = (0_u64, 0_u64, Instant::now());
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("读取更新包数据流失败：{}", e.without_url()))?
    {
        downloaded += chunk.len() as u64;
        if downloaded > max {
            return Err("更新包数据超过发布的大小。".into());
        }
        file.write_all(&chunk)
            .await
            .map_err(|e| format!("写入更新包失败：{e}"))?;
        if downloaded - last_bytes >= 128 * 1024
            || last_emit.elapsed() >= Duration::from_millis(150)
        {
            on_progress(downloaded, total);
            last_bytes = downloaded;
            last_emit = Instant::now();
        }
    }
    if expected_size.is_some_and(|size| downloaded != size) {
        return Err("更新包未完整下载。".into());
    }
    file.flush()
        .await
        .map_err(|e| format!("刷新更新包写入失败：{e}"))?;
    on_progress(downloaded, total);
    Ok(downloaded)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    #[test]
    fn semver_ordering_handles_prerelease_and_numeric_ids() {
        let versions = [
            "0.1.0",
            "v0.1.1-alpha.1",
            "v0.1.1-alpha.2",
            "0.1.1-alpha.10",
            "0.1.1-beta.1",
            "0.1.1-rc.1",
            "0.1.1",
            "V0.2.0",
        ];
        let parsed: Vec<SemVer> = versions
            .iter()
            .map(|v| SemVer::parse(v).unwrap_or_else(|| panic!("failed to parse {v}")))
            .collect();
        for pair in parsed.windows(2) {
            assert!(pair[0] < pair[1], "expected {:?} < {:?}", pair[0], pair[1]);
        }
        assert!(SemVer::parse("0.1.1-alpha.99").unwrap() < SemVer::parse("0.1.1").unwrap());
        assert_eq!(
            SemVer::parse("0.1.1-alpha.2+build.1"),
            SemVer::parse("v0.1.1-alpha.2")
        );
        for bad in ["", "v", "1.2", "1.2.3.4", "1.2.3-", "1.2.3-alpha..1"] {
            assert!(SemVer::parse(bad).is_none(), "expected None for {bad:?}");
        }
    }

    #[test]
    fn select_latest_release_skips_drafts_picks_highest_and_prefers_aarch64_assets() {
        let releases: Vec<GhRelease> = serde_json::from_value(json!([
            {
                "tag_name": "v9.0.0",
                "draft": true,
                "prerelease": false,
                "assets": []
            },
            {
                "tag_name": "v0.1.1-alpha.2",
                "draft": false,
                "prerelease": true,
                "name": "Alpha 2",
                "assets": []
            },
            {
                "tag_name": "v0.1.1-alpha.10",
                "draft": false,
                "prerelease": true,
                "name": "Alpha 10",
                "body": "notes",
                "html_url": "https://github.com/windowsxd7/folio-mac/releases/tag/v0.1.1-alpha.10",
                "published_at": "2026-12-29T00:00:00Z",
                "assets": [
                    {
                        "name": "Folio_x86_64.app.tar.gz",
                        "browser_download_url": "https://github.com/windowsxd7/folio-mac/releases/download/v0.1.1-alpha.10/Folio_x86_64.app.tar.gz",
                        "size": 100
                    },
                    {
                        "name": "Folio_aarch64.app.tar.gz",
                        "url": "https://api.github.com/repos/windowsxd7/folio-mac/releases/assets/2",
                        "browser_download_url": "https://github.com/windowsxd7/folio-mac/releases/download/v0.1.1-alpha.10/Folio_aarch64.app.tar.gz",
                        "size": 200
                    },
                    {
                        "name": "Folio_aarch64.dmg",
                        "browser_download_url": "https://github.com/windowsxd7/folio-mac/releases/download/v0.1.1-alpha.10/Folio_aarch64.dmg",
                        "size": 300
                    },
                    {
                        "name": "SHA256SUMS.txt",
                        "url": "https://api.github.com/repos/windowsxd7/folio-mac/releases/assets/4",
                        "browser_download_url": "https://github.com/windowsxd7/folio-mac/releases/download/v0.1.1-alpha.10/SHA256SUMS.txt",
                        "size": 64
                    }
                ]
            },
            {
                "tag_name": "v0.1.0",
                "draft": false,
                "prerelease": false,
                "assets": []
            }
        ]))
        .unwrap();

        let res = select_latest_release(&releases, "0.1.1-alpha.2", DEFAULT_GITHUB_REPO).unwrap();
        assert_eq!(res.latest_tag, "v0.1.1-alpha.10");
        assert_eq!(res.latest_version, "0.1.1-alpha.10");
        assert!(res.is_prerelease);
        assert!(res.has_update);
        assert_eq!(
            res.tarball_name.as_deref(),
            Some("Folio_aarch64.app.tar.gz")
        );
        assert_eq!(res.tarball_size, Some(200));
        assert!(res
            .dmg_url
            .as_deref()
            .unwrap()
            .ends_with("Folio_aarch64.dmg"));
        assert_eq!(
            res.tarball_url.as_deref(),
            Some("https://api.github.com/repos/windowsxd7/folio-mac/releases/assets/2")
        );
        assert_eq!(
            res.checksums_url.as_deref(),
            Some("https://api.github.com/repos/windowsxd7/folio-mac/releases/assets/4")
        );

        let same = select_latest_release(&releases, "0.1.1-alpha.10", DEFAULT_GITHUB_REPO).unwrap();
        assert!(!same.has_update);

        let unparseable: Vec<GhRelease> = serde_json::from_value(json!([
            { "tag_name": "draft-tag", "draft": true, "assets": [] },
            { "tag_name": "nightly", "draft": false, "prerelease": true, "assets": [] }
        ]))
        .unwrap();
        let fb = select_latest_release(&unparseable, "0.1.0", DEFAULT_GITHUB_REPO).unwrap();
        assert_eq!(fb.latest_tag, "nightly");
        assert!(fb.has_update);
    }

    #[test]
    fn parse_sha256sums_supports_text_and_binary_modes() {
        let h1 = "a".repeat(64);
        let h2 = "B".repeat(64);
        let text = format!(
            "# comment\n{h1}  Folio_aarch64.app.tar.gz\n{h2} *Folio_aarch64.dmg\nbad  other.dmg\n"
        );
        assert_eq!(
            parse_sha256sums(&text, "Folio_aarch64.app.tar.gz"),
            Some(h1)
        );
        assert_eq!(
            parse_sha256sums(&text, "Folio_aarch64.dmg"),
            Some("b".repeat(64))
        );
        assert_eq!(parse_sha256sums(&text, "other.dmg"), None);
        assert_eq!(parse_sha256sums(&text, "missing.dmg"), None);
    }

    #[test]
    fn validate_github_release_url_enforces_trusted_hosts_and_repo() {
        let repo = DEFAULT_GITHUB_REPO;
        for ok in [
            "https://github.com/windowsxd7/folio-mac/releases/download/v0.1.1/Folio.app.tar.gz",
            "https://github.com/windowsxd7/folio-mac/releases/tag/v0.1.1",
            "https://objects.githubusercontent.com/github-production-release-asset/123",
            "https://release-assets.githubusercontent.com/assets/abc",
            "https://api.github.com/repos/windowsxd7/folio-mac/releases/assets/99",
        ] {
            assert!(
                validate_github_release_url(ok, repo).is_ok(),
                "expected allowed: {ok}"
            );
        }
        for bad in [
            "http://github.com/windowsxd7/folio-mac/releases/download/v0.1.1/a.tar.gz",
            "https://github.com/evil/folio-mac/releases/download/v0.1.1/a.tar.gz",
            "https://github.com/windowsxd7/folio-mac/blob/main/a.tar.gz",
            "https://api.github.com/repos/evil/folio-mac/releases/assets/1",
            "https://evil.example.com/objects.githubusercontent.com/a",
            "https://user:pass@github.com/windowsxd7/folio-mac/releases/tag/v1",
            "https://github.com:8443/windowsxd7/folio-mac/releases/tag/v1",
        ] {
            assert!(
                validate_github_release_url(bad, repo).is_err(),
                "expected rejected: {bad}"
            );
        }
    }

    #[tokio::test]
    async fn check_latest_github_release_honors_offline_lock() {
        let http = HttpClient::new(Arc::new(AtomicBool::new(true))).unwrap();
        let err = check_latest_github_release(&http, "0.1.1-alpha.3", DEFAULT_GITHUB_REPO)
            .await
            .unwrap_err();
        assert_eq!(err, "严格离线锁已开启，已阻止请求 api.github.com。");
    }
}

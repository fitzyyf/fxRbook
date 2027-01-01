//! 升级联网与代理层：自动识别环境变量代理或 macOS 系统代理（scutil --proxy），访问 GitHub API / 下载包。
//! localhost / 127.0.0.1 地址自动直连，避免本地测试或内网地址被代理拦截。

use std::io::{Read, Write};
use std::process::Command;
use std::time::{Duration, Instant};

use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize};

pub const DEFAULT_REPO: &str = "fitzyyf/fxRbook";

#[derive(Debug, Clone)]
pub struct GithubAsset {
    pub name: String,
    pub download_url: String,
    pub size: u64,
}

#[derive(Debug, Clone)]
pub struct GithubRelease {
    pub tag_name: String,
    pub version: String,
    pub html_url: String,
    pub assets: Vec<GithubAsset>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeltaAssetSpec {
    pub from: String,
    pub asset: String,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateManifest {
    pub version: String,
    pub asset_full: String,
    pub full_sha256: String,
    #[serde(default)]
    pub deltas: Vec<DeltaAssetSpec>,
}

/// 解析 macOS 系统 HTTP/HTTPS 代理设置（Clash/Mihomo 等常见本机代理会自动生效）。
pub fn system_proxy_url() -> Option<String> {
    if std::env::var("FXR_DISABLE_PROXY").ok().as_deref() == Some("1") {
        return None;
    }
    for k in ["https_proxy", "HTTPS_PROXY", "all_proxy", "ALL_PROXY"] {
        if let Ok(v) = std::env::var(k) {
            if !v.trim().is_empty() {
                return Some(normalize_proxy_url(v.trim()));
            }
        }
    }
    let out = Command::new("/usr/sbin/scutil").arg("--proxy").output().ok()?;
    let txt = String::from_utf8_lossy(&out.stdout);
    let field = |name: &str| -> Option<String> {
        for line in txt.lines() {
            let mut kv = line.splitn(2, ':');
            let k = kv.next()?.trim();
            if k == name {
                return kv.next().map(|v| v.trim().to_string());
            }
        }
        None
    };
    let enabled = field("HTTPSEnable").map(|s| s == "1").unwrap_or(false);
    if enabled {
        if let (Some(host), Some(port)) = (field("HTTPSProxy"), field("HTTPSPort")) {
            if !host.is_empty() && host != "0.0.0.0" {
                return Some(format!("http://{host}:{port}"));
            }
        }
    }
    None
}

fn normalize_proxy_url(raw: &str) -> String {
    if raw.starts_with("http://") || raw.starts_with("https://") || raw.starts_with("socks5") {
        raw.to_string()
    } else {
        format!("http://{raw}")
    }
}

fn is_local_url(url: &str) -> bool {
    url.starts_with("http://127.0.0.1") || url.starts_with("http://localhost") || url.starts_with("https://127.0.0.1")
}

fn agent_for_url(url: &str, read_timeout_secs: u64) -> ureq::Agent {
    let mut b = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout(Duration::from_secs(read_timeout_secs))
        .redirects(8)
        .user_agent("FxRbook-Updater/0.1");
    if !is_local_url(url) {
        if let Some(px) = system_proxy_url() {
            if let Ok(p) = ureq::Proxy::new(&px) {
                b = b.proxy(p);
            }
        }
    }
    b.build()
}

pub fn latest_release_api_url() -> String {
    if let Ok(u) = std::env::var("FXR_UPDATE_API_URL") {
        if !u.trim().is_empty() {
            return u;
        }
    }
    format!("https://api.github.com/repos/{DEFAULT_REPO}/releases/latest")
}

pub fn fetch_latest_release() -> Result<GithubRelease, String> {
    fetch_latest_release_from(&latest_release_api_url())
}

pub fn fetch_latest_release_from(url: &str) -> Result<GithubRelease, String> {
    let agent = agent_for_url(&url, 20);
    let resp = agent
        .get(&url)
        .set("Accept", "application/vnd.github+json")
        .set("Cache-Control", "no-cache")
        .call()
        .map_err(|e| format!("检查更新网络请求失败：{e}"))?;
    let v: serde_json::Value = resp.into_json().map_err(|e| format!("解析 Release 信息失败：{e}"))?;
    let tag = v.get("tag_name").and_then(|x| x.as_str()).unwrap_or("").to_string();
    if tag.is_empty() {
        return Err("最新 Release 缺少 tag_name".to_string());
    }
    let html_url = v.get("html_url").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let mut assets = Vec::new();
    if let Some(arr) = v.get("assets").and_then(|x| x.as_array()) {
        for a in arr {
            let name = a.get("name").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let download_url = a.get("browser_download_url").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let size = a.get("size").and_then(|x| x.as_u64()).unwrap_or(0);
            if !name.is_empty() && !download_url.is_empty() {
                assets.push(GithubAsset { name, download_url, size });
            }
        }
    }
    Ok(GithubRelease { version: tag.trim_start_matches('v').to_string(), tag_name: tag, html_url, assets })
}

fn release_from_json(v: &serde_json::Value) -> Result<GithubRelease, String> {
    let tag = v.get("tag_name").and_then(|x| x.as_str()).unwrap_or("").to_string();
    if tag.is_empty() { return Err("Release 缺少 tag_name".to_string()); }
    let html_url = v.get("html_url").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let mut assets = Vec::new();
    if let Some(arr) = v.get("assets").and_then(|x| x.as_array()) {
        for a in arr {
            let name = a.get("name").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let download_url = a.get("browser_download_url").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let size = a.get("size").and_then(|x| x.as_u64()).unwrap_or(0);
            if !name.is_empty() && !download_url.is_empty() {
                assets.push(GithubAsset { name, download_url, size });
            }
        }
    }
    Ok(GithubRelease { version: tag.trim_start_matches('v').to_string(), tag_name: tag, html_url, assets })
}

pub fn channel_releases_api_url(include_preview: bool) -> String {
    if let Ok(u) = std::env::var("FXR_UPDATE_API_URL") {
        if !u.trim().is_empty() { return u; }
    }
    let _ = include_preview;
    format!("https://api.github.com/repos/{DEFAULT_REPO}/releases?per_page=30")
}

pub fn fetch_release_for_channel(include_preview: bool) -> Result<GithubRelease, String> {
    let url = channel_releases_api_url(include_preview);
    fetch_release_from_channel(&url, include_preview)
}

/// 支持 GitHub /releases 列表或单个 Release 对象：
/// - 稳定通道（include_preview=false）：只在非 draft、非 prerelease 中按 SemVer 选最高版本；
/// - 含预览通道：在非 draft 中按 SemVer 选最高版本（同版本号正式版大于预览版，自动升级回正式稳定版）。
pub fn fetch_release_from_channel(url: &str, include_preview: bool) -> Result<GithubRelease, String> {
    let agent = agent_for_url(url, 20);
    let resp = agent
        .get(url)
        .set("Accept", "application/vnd.github+json")
        .set("Cache-Control", "no-cache")
        .call()
        .map_err(|e| format!("检查更新网络请求失败：{e}"))?;
    let v: serde_json::Value = resp.into_json().map_err(|e| format!("解析 Release 信息失败：{e}"))?;
    if v.is_object() {
        if v.get("draft").and_then(|x| x.as_bool()).unwrap_or(false) {
            return Err("该 Release 仍为草稿".to_string());
        }
        if !include_preview && v.get("prerelease").and_then(|x| x.as_bool()).unwrap_or(false) {
            return Err("该版本为预览版，当前为稳定版更新通道".to_string());
        }
        return release_from_json(&v);
    }
    if let Some(arr) = v.as_array() {
        let mut best: Option<GithubRelease> = None;
        for item in arr {
            if item.get("draft").and_then(|x| x.as_bool()).unwrap_or(false) { continue; }
            if !include_preview && item.get("prerelease").and_then(|x| x.as_bool()).unwrap_or(false) { continue; }
            if let Ok(rel) = release_from_json(item) {
                let replace = match &best {
                    None => true,
                    Some(b) => crate::updater::version_is_newer(&b.version, &rel.version),
                };
                if replace { best = Some(rel); }
            }
        }
        return best.ok_or_else(|| {
            if include_preview { "Release 列表中暂无可用版本".to_string() } else { "Release 列表中暂无正式稳定版".to_string() }
        });
    }
    Err("Release 接口返回格式异常".to_string())
}

pub fn fetch_update_manifest(rel: &GithubRelease) -> Option<UpdateManifest> {
    let asset = rel.assets.iter().find(|a| a.name == "update-manifest.json")?;
    let agent = agent_for_url(&asset.download_url, 15);
    let resp = agent.get(&asset.download_url).call().ok()?;
    let bytes = read_all_capped(resp.into_reader(), 2 * 1024 * 1024).ok()?;
    serde_json::from_slice::<UpdateManifest>(&bytes).ok()
}

fn read_all_capped<R: Read>(mut r: R, cap: u64) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = r.read(&mut buf).map_err(|e| format!("读取网络数据失败：{e}"))?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
        if out.len() as u64 > cap {
            return Err("响应超出大小上限".to_string());
        }
    }
    Ok(out)
}

/// 流式下载到 .part 临时文件，边下边算 SHA-256；完成后校验 sha256（若有提供）再原子 rename 到目标路径。
pub fn download_file(
    url: &str,
    dest: &std::path::Path,
    expected_sha256: Option<&str>,
    max_bytes: u64,
    mut on_progress: impl FnMut(u64, u64),
) -> Result<u64, String> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建下载目录失败：{e}"))?;
    }
    let part = dest.with_extension("part");
    let _ = std::fs::remove_file(&part);

    let agent = agent_for_url(url, 180);
    let resp = agent.get(url).call().map_err(|e| format!("下载失败：{e}"))?;
    let total = resp
        .header("Content-Length")
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0);

    let mut f = std::fs::File::create(&part).map_err(|e| format!("创建下载临时文件失败：{e}"))?;
    let mut r = resp.into_reader();
    let mut buf = [0u8; 65536];
    let mut received = 0u64;
    let mut ctx = ring::digest::Context::new(&SHA256);
    let mut last_report = Instant::now();

    loop {
        let n = r.read(&mut buf).map_err(|e| format!("下载中断：{e}"))?;
        if n == 0 {
            break;
        }
        f.write_all(&buf[..n]).map_err(|e| format!("写入下载文件失败：{e}"))?;
        ctx.update(&buf[..n]);
        received += n as u64;
        if received > max_bytes {
            let _ = std::fs::remove_file(&part);
            return Err("下载包超出预期大小上限，已中止".to_string());
        }
        if last_report.elapsed().as_millis() >= 120 || total > 0 && received == total {
            on_progress(received, total);
            last_report = Instant::now();
        }
    }
    f.flush().ok();
    drop(f);
    on_progress(received, total);

    let out_sha = ctx.finish();
    let mut hex = String::with_capacity(64);
    for b in out_sha.as_ref() {
        hex.push_str(&format!("{b:02x}"));
    }
    if let Some(want) = expected_sha256 {
        if !want.trim().is_empty() && !hex.eq_ignore_ascii_case(want.trim()) {
            let _ = std::fs::remove_file(&part);
            return Err(format!("下载文件 SHA-256 校验不符（期望 {want}，实际 {hex}）"));
        }
    }

    std::fs::rename(&part, dest).map_err(|e| format!("保存下载文件失败：{e}"))?;
    Ok(received)
}

pub fn bytes_of_sha256(sha_hex: &str) -> [u8; 32] {
    let mut out = [0u8; 32];
    if sha_hex.len() == 64 {
        for i in 0..32 {
            if let Ok(v) = u8::from_str_radix(&sha_hex[i * 2..i * 2 + 2], 16) {
                out[i] = v;
            }
        }
    } else {
        let d = digest(&SHA256, sha_hex.as_bytes());
        out.copy_from_slice(d.as_ref());
    }
    out
}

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

/// 下载流专用超时：按「空闲无数据时间」判定卡死，慢速 CDN（如 100KB/s）持续下载几百秒也不会被误杀。
pub(crate) fn download_read_timeout_secs_for(url: &str) -> u64 {
    if is_local_url(url) { 2 } else { 45 }
}

fn agent_for_download(url: &str) -> ureq::Agent {
    let read_idle = Duration::from_secs(download_read_timeout_secs_for(url));
    let mut b = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(read_idle)
        .timeout_write(Duration::from_secs(30))
        .redirects(8)
        .user_agent("FxRbook-Updater/0.2");
    if !is_local_url(url) {
        if let Some(px) = system_proxy_url() {
            if let Ok(p) = ureq::Proxy::new(&px) {
                b = b.proxy(p);
            }
        }
    }
    b.build()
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

/// 可重试错误：网络请求失败、超时中断、连接提前结束、临时写盘失败。
/// SHA-256 不符或超大小上限属于明确完整性/安全错误，不重试直接返回（交由上层增量回退全量或报错），避免白下三次坏包。
pub(crate) fn is_retryable_download_error(msg: &str) -> bool {
    !msg.contains("SHA-256 校验不符") && !msg.contains("超出预期大小上限") && !msg.contains("创建下载")
}

/// 流式下载（网络/断流最多自动尝试 3 次，每次重新建连并清理 .part），完成后校验 sha256 再原子 rename。
pub fn download_file(
    url: &str,
    dest: &std::path::Path,
    expected_sha256: Option<&str>,
    max_bytes: u64,
    mut on_progress: impl FnMut(u64, u64),
) -> Result<u64, String> {
    let mut last_err = String::new();
    for attempt in 1..=3u32 {
        on_progress(0, 0);
        match download_file_once(url, dest, expected_sha256, max_bytes, &mut on_progress) {
            Ok(n) => return Ok(n),
            Err(e) => {
                let retryable = is_retryable_download_error(&e);
                last_err = e;
                if !retryable || attempt >= 3 {
                    break;
                }
                std::thread::sleep(Duration::from_millis(200 * attempt as u64));
            }
        }
    }
    if last_err.is_empty() {
        Err("下载失败：未知错误".to_string())
    } else {
        Err(last_err)
    }
}

fn download_file_once(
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

    let agent = agent_for_download(url);
    let resp = agent.get(url).call().map_err(|e| format!("下载失败：{e}"))?;
    let total = resp
        .header("Content-Length")
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0);

    if total > max_bytes {
        return Err("下载包超出预期大小上限，已中止".to_string());
    }

    let mut f = std::fs::File::create(&part).map_err(|e| format!("写入下载文件失败：{e}"))?;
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
    if let Err(e) = f.flush() {
        let _ = std::fs::remove_file(&part);
        return Err(format!("写入下载文件失败：{e}"));
    }
    drop(f);
    if total > 0 && received < total {
        let _ = std::fs::remove_file(&part);
        return Err(format!("下载中断：连接提前结束（收到 {received}/{total} 字节）"));
    }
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


#[cfg(test)]
mod download_retry_tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn sha_hex_of(b: &[u8]) -> String {
        digest(&SHA256, b).as_ref().iter().map(|x| format!("{x:02x}")).collect()
    }

    fn http_headers(len: usize) -> String {
        format!("HTTP/1.1 200 OK\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n")
    }

    #[test]
    fn download_read_timeout_policy_distinguishes_local_and_remote() {
        assert_eq!(download_read_timeout_secs_for("http://127.0.0.1:8080/a.zip"), 2);
        assert_eq!(download_read_timeout_secs_for("http://localhost:8080/a.zip"), 2);
        assert_eq!(download_read_timeout_secs_for("https://github.com/x/y.zip"), 45);
        assert!(is_retryable_download_error("下载中断：timed out reading response"));
        assert!(is_retryable_download_error("下载中断：连接提前结束（收到 10/100 字节）"));
        assert!(!is_retryable_download_error("下载文件 SHA-256 校验不符（期望 a，实际 b）"));
        assert!(!is_retryable_download_error("下载包超出预期大小上限，已中止"));
    }

    #[test]
    fn truncated_first_connection_auto_retries_and_succeeds_on_second() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let payload: Vec<u8> = (0..8192u32).map(|i| (i % 251) as u8).collect();
        let expected = sha_hex_of(&payload);
        let served = Arc::new(AtomicUsize::new(0));
        let served_bg = served.clone();
        let pl_bg = payload.clone();

        let handle = std::thread::spawn(move || {
            for _ in 0..2 {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut req = [0u8; 1024];
                    let _ = stream.read(&mut req);
                    let idx = served_bg.fetch_add(1, Ordering::SeqCst);
                    let head = http_headers(pl_bg.len());
                    let _ = stream.write_all(head.as_bytes());
                    if idx == 0 {
                        // 第一次故意只发 1/4 字节就关闭连接（模拟中途断流）
                        let _ = stream.write_all(&pl_bg[..pl_bg.len() / 4]);
                    } else {
                        let _ = stream.write_all(&pl_bg);
                    }
                    let _ = stream.flush();
                }
            }
        });

        let dir = std::env::temp_dir().join(format!("fxr_dl_retry_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let dest = dir.join("ok.zip");
        let url = format!("http://127.0.0.1:{}/file.zip", addr.port());
        let res = download_file(&url, &dest, Some(&expected), 1024 * 1024, |_a, _b| {});
        handle.join().unwrap();
        let n = res.expect("断流后自动重试第二次应下载成功");
        assert_eq!(n as usize, payload.len());
        assert_eq!(served.load(Ordering::SeqCst), 2, "应恰好请求两次：首次断流 + 重试成功");
        assert_eq!(std::fs::read(&dest).unwrap(), payload);
        let _ = std::fs::remove_dir_all(&dir);
    }

    }

//! Z-Library 原生纯 Rust 客户端：可用地址池与探测 + 搜索免登录 + 登录后自动下载导入。
//! - 内置实测可用地址 + `/access-info` 官方 TXT 最新域名拉取（严格过滤非书库域名防钓鱼）；
//! - 自动走系统代理、手动 Cookie 罐与重定向（跨域 CDN 不携带站点 Cookie）；
//! - 503 SHA1 PoW 用 ring SHA1 本地几十毫秒解题通过；
//! - 流式下载到 .part 并严格校验 %PDF / PK ZIP 魔数，限额或登录 HTML 绝不入库当书。

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::updater_net::system_proxy_url;

const UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

/// 本机 2027-01-01 实测可通（含 PoW 过墙）的内置优先池
pub const BUILTIN_SITES: &[&str] = &["libb.la", "z-lib.by", "z-lib.ms", "z-lib.sk", "z-library.sk", "z-library.qa"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ZlibBookItem {
    pub id: String,
    pub title: String,
    pub author: String,
    pub year: String,
    pub language: String,
    pub extension: String,
    pub filesize: String,
    pub publisher: String,
    pub href: String,
    pub download_path: String,
}

#[derive(Debug, Clone)]
pub struct SiteProbe {
    pub site: String,
    pub ok: bool,
    pub latency_ms: u64,
    pub note: String,
}

#[derive(Debug, Clone)]
pub struct ZlibLoginState {
    pub logged_in: bool,
    pub email_hint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedSession {
    pub site: String,
    pub cookies: BTreeMap<String, String>,
    #[serde(default)]
    pub email_hint: String,
}

pub struct ZlibClient {
    pub site: String,
    pub cookies: BTreeMap<String, String>,
    pub email_hint: String,
}

fn normalize_site(raw: &str) -> String {
    let mut s = raw.trim().trim_end_matches('/').to_string();
    if s.is_empty() { return "https://libb.la".to_string(); }
    if !s.starts_with("http://") && !s.starts_with("https://") {
        s = format!("https://{s}");
    }
    s
}

fn host_of(url: &str) -> String {
    let after_scheme = url.split("://").nth(1).unwrap_or(url);
    after_scheme.split('/').next().unwrap_or("").split(':').next().unwrap_or("").to_lowercase()
}

/// 语言标签统一规范化显示（避免 english 小写/English 大写混杂，中文界面统一友好名称）
pub fn friendly_lang_label(raw: &str) -> String {
    let t = raw.trim();
    if t.is_empty() { return "未知语言".into(); }
    let low = t.to_ascii_lowercase();
    match low.as_str() {
        "chinese" | "zh" | "zh-cn" | "中文" => "中文".into(),
        "english" | "en" | "en-us" | "英文" | "英语" => "English".into(),
        "japanese" | "ja" | "日文" | "日语" => "日文".into(),
        "korean" | "ko" | "韩文" | "韩语" => "韩文".into(),
        "french" | "fr" | "法文" | "法语" => "法文".into(),
        "german" | "de" | "德文" | "德语" => "德文".into(),
        "spanish" | "es" | "西班牙文" | "西班牙语" => "西班牙文".into(),
        "russian" | "ru" | "俄文" | "俄语" => "俄文".into(),
        "italian" | "it" | "意大利文" | "意大利语" => "意大利文".into(),
        "portuguese" | "pt" | "葡萄牙文" | "葡萄牙语" => "葡萄牙文".into(),
        _ => {
            let mut chars = t.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + &chars.as_str().to_lowercase(),
                None => "未知语言".into(),
            }
        }
    }
}

pub fn urlencode(s: &str) -> String {
    let mut out = String::new();
    for b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(*b, b'-' | b'_' | b'.' | b'~') {
            out.push(*b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn decode_entities(s: &str) -> String {
    let mut out = s
        .replace("&amp;", "&").replace("&quot;", "\"").replace("&#39;", "'")
        .replace("&apos;", "'").replace("&lt;", "<").replace("&gt;", ">").replace("&nbsp;", " ");
    let mut guard = 0;
    while let Some(i) = out.find("&#") {
        guard += 1;
        if guard > 50 { break; }
        if let Some(rel_end) = out[i + 2..].find(';') {
            let code_str = &out[i + 2..i + 2 + rel_end];
            let num = code_str.strip_prefix('x').or_else(|| code_str.strip_prefix('X'))
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .or_else(|| code_str.parse::<u32>().ok());
            if let Some(n) = num.and_then(char::from_u32) {
                out.replace_range(i..i + 2 + rel_end + 1, &n.to_string());
                continue;
            }
        }
        break;
    }
    out
}

fn strip_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        if c == '<' { in_tag = true; } else if c == '>' { in_tag = false; } else if !in_tag { out.push(c); }
    }
    decode_entities(out.trim())
}

fn get_attr(tag: &str, name: &str) -> String {
    let padded = format!(" {tag}");
    let needle = format!(" {name}=\"");
    if let Some(i) = padded.find(&needle) {
        let tail = &padded[i + needle.len()..];
        if let Some(end) = tail.find('"') {
            return decode_entities(&tail[..end]);
        }
    }
    String::new()
}

fn extract_slot(block: &str, slot: &str) -> String {
    let needle = format!("slot=\"{slot}\"");
    if let Some(i) = block.find(&needle) {
        let after = &block[i + needle.len()..];
        if let Some(gt) = after.find('>') {
            let inner = &after[gt + 1..];
            if let Some(end) = inner.find("</div>") {
                return strip_tags(&inner[..end]);
            }
        }
    }
    String::new()
}

pub fn is_real_zlib_page(html: &str) -> bool {
    let has_brand = html.contains("Z-Library") || html.contains("Libb");
    let has_app = html.contains("searchResultBox") || html.contains("z-bookcard") || html.contains("CurrentUser") || html.contains("rpc.php") || html.contains("z-access");
    let bad = html.contains("Zlibrary Reddit") || html.contains("Domain Seized") || html.contains("DiamWall") || html.contains("Checking your browser");
    has_brand && has_app && !bad
}

pub fn extract_search_books(html: &str) -> Vec<ZlibBookItem> {
    let Some(box_idx) = html.find("searchResultBox") else { return Vec::new() };
    // 从包含 searchResultBox 的那个 <div 起始位置起，按 <div 与 </div> 深度精确匹配它自己的闭合标签
    let div_start = html[..box_idx].rfind("<div").unwrap_or(box_idx);
    let mut depth = 0i32;
    let mut cursor = div_start;
    let mut region_end = html.len();
    while cursor < html.len() {
        let next_open = html[cursor..].find("<div").map(|i| cursor + i);
        let next_close = html[cursor..].find("</div>").map(|i| cursor + i);
        match (next_open, next_close) {
            (Some(o), Some(c)) if o < c => {
                depth += 1;
                cursor = o + 4;
            }
            (_, Some(c)) => {
                depth -= 1;
                cursor = c + 6;
                if depth == 0 {
                    region_end = cursor;
                    break;
                }
            }
            (Some(o), None) => {
                depth += 1;
                cursor = o + 4;
            }
            (None, None) => break,
        }
    }
    let region = &html[div_start..region_end];

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut pos = 0usize;
    while let Some(rel) = region[pos..].find("<z-bookcard") {
        let s = pos + rel;
        let Some(rel_end) = region[s..].find("</z-bookcard>") else { break };
        let block = &region[s..s + rel_end];
        pos = s + rel_end + 13;
        let tag_open = block.find('>').map(|g| &block[..g]).unwrap_or(block);
        let href = get_attr(tag_open, "href");
        let title = extract_slot(block, "title");
        if href.is_empty() || title.is_empty() || !seen.insert(href.clone()) { continue; }
        out.push(ZlibBookItem {
            id: get_attr(tag_open, "id"),
            title,
            author: extract_slot(block, "author"),
            year: get_attr(tag_open, "year"),
            language: get_attr(tag_open, "language"),
            extension: get_attr(tag_open, "extension").to_lowercase(),
            filesize: get_attr(tag_open, "filesize"),
            publisher: get_attr(tag_open, "publisher"),
            href,
            download_path: get_attr(tag_open, "download"),
        });
    }
    out
}

pub fn page_is_logged_in(html: &str) -> bool {
    if html.contains("new User(null)") || html.contains("new User( null )") { return false; }
    html.contains("CurrentUser") || html.contains("My Library")
}

/// 从官方 /access-info TXT 中解析 Main domains 与 Stable user mirrors 小节域名（白名单过滤防钓鱼）。
pub fn parse_access_info_domains(txt: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut in_section = false;
    for line in txt.lines() {
        let l = line.trim();
        if l.starts_with("Main domains") || l.starts_with("Stable user mirrors") {
            in_section = true;
            continue;
        }
        if !l.is_empty() && !l.starts_with("http") {
            in_section = false;
        }
        if in_section && (l.starts_with("http://") || l.starts_with("https://")) {
            let site = normalize_site(l);
            let h = host_of(&site);
            if (h.contains("z-lib") || h.contains("1lib") || h == "libb.la") && !out.contains(&site) {
                out.push(site);
            }
        }
    }
    out
}

pub fn solve_pow_challenge(html: &str) -> Option<(String, String)> {
    if !html.contains("c_token") { return None; }
    let sc_start = html.find("<script>")?;
    let sc_end = html[sc_start..].find("</script>")? + sc_start;
    let sc = &html[sc_start..sc_end];

    let mut seed = String::new();
    let bytes = sc.as_bytes();
    for i in 0..bytes.len().saturating_sub(42) {
        if bytes[i] == b'\'' && bytes[i + 41] == b'\'' {
            let cand = &sc[i + 1..i + 41];
            if cand.chars().all(|c| c.is_ascii_hexdigit()) {
                seed = cand.to_string();
                break;
            }
        }
    }
    if seed.is_empty() { return None; }
    let n1 = usize::from_str_radix(&seed[..1], 16).unwrap_or(5);

    let parse_hex_after = |needle: &str| -> Option<u8> {
        let i = sc.find(needle)? + needle.len();
        let tail = &sc[i..(i + 14).min(sc.len())];
        let hexs: String = tail.chars().take_while(|c| c.is_ascii_hexdigit()).collect();
        u8::from_str_radix(&hexs, 16).ok()
    };
    let b1 = parse_hex_after("s[n1]===0x").unwrap_or(0xb0);
    let b2 = parse_hex_after("s[n1+0x1]===0x").unwrap_or(0x0b);

    let mut buf = Vec::with_capacity(seed.len() + 12);
    buf.extend_from_slice(seed.as_bytes());
    let prefix_len = buf.len();
    let mut tmp = [0u8; 12];

    for i in 0u32..2_000_000u32 {
        let mut n = i;
        let mut p = tmp.len();
        loop {
            p -= 1;
            tmp[p] = b'0' + (n % 10) as u8;
            n /= 10;
            if n == 0 { break; }
        }
        buf.truncate(prefix_len);
        buf.extend_from_slice(&tmp[p..]);
        let d = ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, &buf);
        let r = d.as_ref();
        if r[n1] == b1 && r[n1 + 1] == b2 {
            let sec = format!("{:.3}", (i as f64) * 0.000025 + 0.02);
            return Some((format!("{seed}{i}"), sec));
        }
    }
    None
}

fn resolve_url(base: &str, loc: &str) -> String {
    let l = loc.trim();
    if l.starts_with("http://") || l.starts_with("https://") { return l.to_string(); }
    if l.starts_with("//") {
        let scheme = base.split("://").next().unwrap_or("https");
        return format!("{scheme}:{l}");
    }
    let scheme_end = base.find("://").map(|i| i + 3).unwrap_or(0);
    let origin_end = base[scheme_end..].find('/').map(|i| scheme_end + i).unwrap_or(base.len());
    let origin = &base[..origin_end];
    if l.starts_with('/') { return format!("{origin}{l}"); }
    match base.rfind('/') {
        Some(i) if i >= scheme_end => format!("{}{}", &base[..i + 1], l),
        _ => format!("{origin}/{l}"),
    }
}

fn build_agent(read_timeout: u64) -> ureq::Agent {
    let mut b = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(12))
        .timeout(Duration::from_secs(read_timeout))
        .redirects(0)
        .user_agent(UA);
    if let Some(px) = system_proxy_url() {
        if let Ok(p) = ureq::Proxy::new(&px) { b = b.proxy(p); }
    }
    b.build()
}

fn cookie_header(jar: &BTreeMap<String, String>) -> String {
    jar.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("; ")
}

fn harvest_cookies_into(resp: &ureq::Response, jar: &mut BTreeMap<String, String>) {
    for sc in resp.all("set-cookie") {
        if let Some(pair) = sc.split(';').next() {
            if let Some((k, v)) = pair.split_once('=') {
                let k = k.trim();
                let v = v.trim();
                if k.is_empty() { continue; }
                if v.is_empty() || v == "deleted" { jar.remove(k); } else { jar.insert(k.to_string(), v.to_string()); }
            }
        }
    }
}

fn safe_filename(title: &str) -> String {
    let cleaned: String = title.chars().map(|c| match c {
        '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => ' ',
        c if c.is_control() => ' ',
        c => c,
    }).collect();
    let compact = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let t: String = compact.chars().take(60).collect();
    if t.trim().is_empty() { "zlib_book".into() } else { t.trim().to_string() }
}

/// 确定性的不互相覆盖文件名：书名 + 书籍唯一 id（或链接散列），同名不同书不会静默互覆
pub fn book_dest_filename(title: &str, id: &str, href: &str, ext: &str) -> String {
    let tag: String = if !id.trim().is_empty() {
        id.trim().chars().filter(|c| c.is_ascii_alphanumeric()).take(10).collect()
    } else {
        format!("{:x}", fnv_hash(href)).chars().take(8).collect()
    };
    let base = safe_filename(title);
    let short: String = base.chars().take(44).collect();
    format!("{short} [{tag}].{ext}")
}

fn fnv_hash(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() { h ^= *b as u64; h = h.wrapping_mul(0x100000001b3); }
    h
}

fn extract_secondary_download_url(html: &str, current_url: &str) -> Option<String> {
    let mut pos = 0usize;
    while let Some(rel) = html[pos..].find("href=\"") {
        let s = pos + rel + 6;
        let Some(end) = html[s..].find('"') else { break };
        let h = &html[s..s + end];
        pos = s + end;
        let hl = h.to_lowercase();
        // 排除语言切换链接（路径仍是 /dl/xxx 本身，由各语言子域名包裹）
        let host_diff = h.starts_with("http") && host_of(h) != host_of(current_url);
        if (hl.contains("cdn") || hl.contains("storage") || hl.contains("download")) && !host_diff && !hl.contains("login") {
            let r = resolve_url(current_url, h);
            if r != current_url { return Some(r); }
        }
    }
    None
}

impl ZlibClient {
    pub fn new(site: &str) -> Self {
        Self { site: normalize_site(site), cookies: BTreeMap::new(), email_hint: String::new() }
    }

    fn session_path(data_dir: &Path) -> PathBuf { data_dir.join("zlib_session.json") }

    pub fn load_session(data_dir: &Path) -> Self {
        if let Ok(s) = fs::read_to_string(Self::session_path(data_dir)) {
            if let Ok(ps) = serde_json::from_str::<PersistedSession>(&s) {
                if !ps.site.is_empty() {
                    return Self { site: normalize_site(&ps.site), cookies: ps.cookies, email_hint: ps.email_hint };
                }
            }
        }
        Self::new(BUILTIN_SITES[0])
    }

    pub fn save_session(&self, data_dir: &Path) -> Result<(), String> {
        let tmp = data_dir.join("zlib_session.json.tmp");
        let ps = PersistedSession { site: self.site.clone(), cookies: self.cookies.clone(), email_hint: self.email_hint.clone() };
        fs::write(&tmp, serde_json::to_string_pretty(&ps).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        fs::rename(&tmp, Self::session_path(data_dir)).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(Self::session_path(data_dir), fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }

    pub fn clear_login(&mut self, data_dir: &Path) {
        self.cookies.retain(|k, _| k != "remix_userkey" && k != "remix_userid");
        self.email_hint.clear();
        let _ = self.save_session(data_dir);
    }

    fn should_send_cookies(&self, url: &str) -> bool {
        let h = host_of(url);
        let d = host_of(&self.site);
        h == d || h.ends_with(&format!(".{d}"))
    }

    pub fn request_text(&mut self, method: &str, url_or_path: &str, extra_headers: &[(&str, &str)], body: Option<Vec<u8>>) -> Result<(u16, String, String), String> {
        let agent = build_agent(35);
        let mut url = resolve_url(&self.site, url_or_path);
        let mut cur_method = method.to_uppercase();
        let mut cur_body = body;
        let mut pow_rounds = 0u32;
        let mut redirects = 0u32;

        loop {
            let mut req = if cur_method == "POST" { agent.post(&url) } else { agent.get(&url) };
            req = req.set("Accept", "text/html,application/xhtml+xml,application/json;q=0.9,*/*;q=0.8")
                .set("Accept-Language", "zh-CN,zh;q=0.9,en;q=0.8");
            if self.should_send_cookies(&url) {
                let ck = cookie_header(&self.cookies);
                if !ck.is_empty() { req = req.set("Cookie", &ck); }
            }
            if self.should_send_cookies(&url) || cur_method == "POST" {
                for (k, v) in extra_headers { req = req.set(k, v); }
            }

            let res = match (&cur_body, cur_method.as_str()) {
                (Some(b), "POST") => req.send_bytes(b),
                _ => req.call(),
            };
            let resp = match res {
                Ok(r) => r,
                Err(ureq::Error::Status(_, r)) => r,
                Err(e) => return Err(format!("网络请求失败：{e}")),
            };

            let status = resp.status();
            let mut loc_hdr: Option<String> = None;
            if let Some(l) = resp.header("location") { loc_hdr = Some(l.to_string()); }
            if self.should_send_cookies(&url) {
                harvest_cookies_into(&resp, &mut self.cookies);
            }

            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                if let Some(loc) = loc_hdr {
                    let next = resolve_url(&url, &loc);
                    if redirects >= 6 || next == url { return Err("重定向次数过多".to_string()); }
                    redirects += 1;
                    if status == 303 || (status == 302 && cur_method == "POST") {
                        cur_method = "GET".into();
                        cur_body = None;
                    }
                    url = next;
                    continue;
                }
            }

            let mut buf = Vec::new();
            resp.into_reader().take(10 * 1024 * 1024).read_to_end(&mut buf).map_err(|e| format!("读取响应失败：{e}"))?;
            let text = String::from_utf8_lossy(&buf).to_string();

            if status == 503 && text.contains("c_token") && pow_rounds < 4 {
                if let Some((token, ctime)) = solve_pow_challenge(&text) {
                    self.cookies.insert("c_token".into(), token);
                    self.cookies.insert("c_time".into(), ctime);
                    pow_rounds += 1;
                    continue;
                }
            }

            let final_url = url.clone();
            return Ok((status, final_url, text));
        }
    }

    pub fn probe_site(site: &str) -> SiteProbe {
        let t0 = Instant::now();
        let mut c = ZlibClient::new(site);
        match c.request_text("GET", "/", &[], None) {
            Ok((200, _, body)) if is_real_zlib_page(&body) => {
                SiteProbe { site: normalize_site(site), ok: true, latency_ms: t0.elapsed().as_millis() as u64, note: "可用".into() }
            }
            Ok((code, _, _)) => {
                let note = match code {
                    403 | 513 | 517 => "站点防护拦截".to_string(),
                    502 | 503 | 504 => "源站暂不可用".to_string(),
                    404 => "地址不存在".to_string(),
                    _ => "暂不可用".to_string(),
                };
                SiteProbe { site: normalize_site(site), ok: false, latency_ms: t0.elapsed().as_millis() as u64, note }
            }
            Err(e) => {
                let el = e.to_string();
                let note = if el.contains("timed out") || el.contains("timeout") { "连接超时".to_string() } else { "连不上".to_string() };
                SiteProbe { site: normalize_site(site), ok: false, latency_ms: t0.elapsed().as_millis() as u64, note }
            },
        }
    }

    /// 并发探测候选地址，返回可用优先排序的结果
    pub fn probe_sites_parallel(candidates: Vec<String>) -> Vec<SiteProbe> {
        let mut uniq: Vec<String> = Vec::new();
        for c in candidates {
            let n = normalize_site(&c);
            if !uniq.contains(&n) && !n.is_empty() { uniq.push(n); }
        }
        uniq.truncate(12);
        let mut results: Vec<SiteProbe> = std::thread::scope(|s| {
            let handles: Vec<_> = uniq.into_iter().map(|u| s.spawn(move || ZlibClient::probe_site(&u))).collect();
            handles.into_iter().map(|h| h.join().unwrap_or(SiteProbe { site: String::new(), ok: false, latency_ms: 0, note: "线程异常".into() })).collect()
        });
        results.sort_by(|a, b| b.ok.cmp(&a.ok).then_with(|| a.latency_ms.cmp(&b.latency_ms)));
        results
    }

    /// 从当前可用站点拉取官方 /access-info 的最新域名清单，并合并进候选列表
    pub fn fetch_official_sites(&mut self) -> Result<Vec<String>, String> {
        let (code, _, txt) = self.request_text("GET", "/access-info", &[], None)?;
        if code != 200 || !txt.contains("Main domains") {
            return Err("当前站点未能返回官方域名说明文件".to_string());
        }
        let list = parse_access_info_domains(&txt);
        if list.is_empty() { return Err("官方访问文件里未解析到可用域名".to_string()); }
        Ok(list)
    }

    pub fn login_password(&mut self, email: &str, password: &str, data_dir: &Path) -> Result<String, String> {
        let email = email.trim();
        if email.is_empty() || password.is_empty() { return Err("请填写邮箱和密码".to_string()); }
        let form = format!(
            "isModal=true&email={}&password={}&site_mode=books&action=login&isSingleLogin=1&redirectUrl=&gg_json_mode=1",
            urlencode(email), urlencode(password)
        );
        let origin = self.site.clone();
        let referer = format!("{}/", self.site);
        let hdrs = [
            ("Content-Type", "application/x-www-form-urlencoded"),
            ("X-Requested-With", "XMLHttpRequest"),
            ("Origin", origin.as_str()),
            ("Referer", referer.as_str()),
        ];
        let (code, _, body) = self.request_text("POST", "/rpc.php", &hdrs, Some(form.into_bytes()))?;
        if code != 200 { return Err(format!("登录接口 HTTP {code}（可换可用地址或 Cookie 登录）")); }
        let v: Value = serde_json::from_str(&body).map_err(|_| "登录接口未返回 JSON（可能被浏览器验证拦截，可用 Cookie 登录）".to_string())?;
        if let Some(resp) = v.get("response") {
            if resp.get("validationError").and_then(|b| b.as_bool()).unwrap_or(false) {
                let msg = resp.get("message").and_then(|m| m.as_str()).unwrap_or("邮箱或密码错误");
                return Err(format!("登录失败：{msg}"));
            }
        }
        let (hcode, _, home) = self.request_text("GET", "/", &[], None)?;
        if !page_is_logged_in(&home) && !(hcode == 200 && self.cookies.contains_key("remix_userkey")) {
            return Err("未获得登录会话，请检查账号或改用 Cookie 登录".to_string());
        }
        self.email_hint = email.to_string();
        self.save_session(data_dir)?;
        Ok(format!("已登录（{email}）"))
    }

    pub fn login_cookie(&mut self, raw_cookie: &str, data_dir: &Path) -> Result<String, String> {
        for part in raw_cookie.split(';') {
            if let Some((k, v)) = part.trim().split_once('=') {
                if !k.trim().is_empty() { self.cookies.insert(k.trim().to_string(), v.trim().to_string()); }
            }
        }
        let (code, _, home) = self.request_text("GET", "/", &[], None)?;
        if code != 200 || !page_is_logged_in(&home) {
            return Err("Cookie 未验证为已登录（可能过期或缺少 remix_userkey）".to_string());
        }
        if self.email_hint.is_empty() { self.email_hint = "浏览器 Cookie 登录".into(); }
        self.save_session(data_dir)?;
        Ok("Cookie 验证通过，已登录".into())
    }

    pub fn check_logged_in(&mut self) -> ZlibLoginState {
        if self.cookies.get("remix_userkey").map(|v| !v.is_empty() && v != "0").unwrap_or(false) {
            return ZlibLoginState { logged_in: true, email_hint: self.email_hint.clone() };
        }
        match self.request_text("GET", "/", &[], None) {
            Ok((200, _, body)) if page_is_logged_in(&body) => {
                ZlibLoginState { logged_in: true, email_hint: self.email_hint.clone() }
            }
            _ => ZlibLoginState { logged_in: false, email_hint: String::new() },
        }
    }

    pub fn search(&mut self, query: &str, ext: &str, lang: &str, page: u32) -> Result<Vec<ZlibBookItem>, String> {
        let q = query.trim();
        if q.is_empty() { return Err("请输入搜索关键词".to_string()); }
        let mut u = format!("/s/{}?", urlencode(q));
        match lang {
            "chinese" => u.push_str("languages%5B%5D=chinese&"),
            "english" => u.push_str("languages%5B%5D=english&"),
            _ => {}
        }
        match ext {
            "pdf" => u.push_str("extensions%5B%5D=pdf&"),
            "epub" => u.push_str("extensions%5B%5D=epub&"),
            _ => {}
        }
        if page > 1 { u.push_str(&format!("page={page}&")); }
        let (code, _, body) = self.request_text("GET", &u, &[], None)?;
        if code != 200 { return Err(format!("搜索失败 HTTP {code}")); }
        if body.contains("Access Denied") || body.contains("Verifying your browser") {
            return Err("当前地址触发 DiamWall 浏览器验证，请到「可用地址」换一个地址".to_string());
        }
        let mut items = extract_search_books(&body);
        // 客户端二次过滤：z-lib 会在结果中间插入「精确同名推荐卡」无视扩展名筛选，这里保证用户选的格式纯净
        if ext == "pdf" || ext == "epub" {
            items.retain(|i| i.extension == ext);
        }
        Ok(items)
    }

    pub fn page_url(&self, path: &str) -> String { resolve_url(&self.site, path) }

    pub fn download_book(
        &mut self,
        book: &ZlibBookItem,
        dest_dir: &Path,
        cancel: &AtomicBool,
        on_progress: &dyn Fn(u64, u64),
    ) -> Result<PathBuf, String> {
        fs::create_dir_all(dest_dir).map_err(|e| format!("创建下载目录失败：{e}"))?;
        let agent = build_agent(300);
        let start = if !book.download_path.is_empty() {
            resolve_url(&self.site, &book.download_path)
        } else {
            resolve_url(&self.site, &book.href)
        };

        let mut url = start;
        let mut visited: HashSet<String> = HashSet::new();
        let mut pow_rounds = 0u32;
        let mut hops = 0u32;

        loop {
            if cancel.load(Ordering::Relaxed) { return Err("已取消下载".to_string()); }
            if hops > 10 || !visited.insert(url.clone()) {
                return Err("下载跳转过多或未找到真实文件".to_string());
            }
            hops += 1;

            let mut req = agent.get(&url).set("Accept", "*/*").set("Referer", &format!("{}/", self.site));
            if self.should_send_cookies(&url) {
                let ck = cookie_header(&self.cookies);
                if !ck.is_empty() { req = req.set("Cookie", &ck); }
            }
            let resp = match req.call() {
                Ok(r) => r,
                Err(ureq::Error::Status(code, _)) => return Err(format!("下载请求 HTTP {code}")),
                Err(e) => return Err(format!("下载网络中断：{e}")),
            };

            let status = resp.status();
            if self.should_send_cookies(&url) {
                harvest_cookies_into(&resp, &mut self.cookies);
            }
            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                if let Some(loc) = resp.header("location") {
                    url = resolve_url(&url, loc);
                    continue;
                }
            }

            if status == 503 {
                let mut buf = Vec::new();
                resp.into_reader().take(512 * 1024).read_to_end(&mut buf).ok();
                let txt = String::from_utf8_lossy(&buf);
                if pow_rounds < 3 {
                    if let Some((token, ctime)) = solve_pow_challenge(&txt) {
                        self.cookies.insert("c_token".into(), token);
                        self.cookies.insert("c_time".into(), ctime);
                        pow_rounds += 1;
                        hops = hops.saturating_sub(1);
                        visited.remove(&url);
                        continue;
                    }
                }
                return Err("下载被反爬验证拦截，请换可用地址".to_string());
            }
            if status != 200 && status != 206 { return Err(format!("下载失败 HTTP {status}")); }

            let _content_type = resp.header("content-type").unwrap_or("").to_string();
            let total = resp.header("content-length").and_then(|s| s.trim().parse::<u64>().ok()).unwrap_or(0);
            let mut reader = resp.into_reader();

            let mut head = vec![0u8; 8192];
            let mut head_len = 0usize;
            while head_len < head.len() {
                match reader.read(&mut head[head_len..]) {
                    Ok(0) => break,
                    Ok(n) => head_len += n,
                    Err(e) => return Err(format!("读取下载流失败：{e}")),
                }
            }
            let first = &head[..head_len];
            let is_pdf = first.starts_with(b"%PDF");
            let is_zip = first.starts_with(b"PK\x03\x04");
            if is_pdf || is_zip {
                let ext = if is_pdf { "pdf" } else { "epub" };
                let final_path = dest_dir.join(book_dest_filename(&book.title, &book.id, &book.href, ext));
                let part_path = dest_dir.join(format!(".{}.part", final_path.file_name().unwrap_or_default().to_string_lossy()));
                let _ = fs::remove_file(&part_path);
                let mut f = fs::File::create(&part_path).map_err(|e| format!("创建下载文件失败：{e}"))?;
                let mut received = 0u64;
                f.write_all(first).map_err(|e| e.to_string())?;
                received += head_len as u64;
                let mut last_report = Instant::now();

                let mut buf = [0u8; 65536];
                loop {
                    if cancel.load(Ordering::Relaxed) {
                        drop(f);
                        let _ = fs::remove_file(&part_path);
                        return Err("已取消下载".to_string());
                    }
                    let n = reader.read(&mut buf).map_err(|e| format!("下载读取中断：{e}"))?;
                    if n == 0 { break; }
                    f.write_all(&buf[..n]).map_err(|e| format!("写入下载文件失败：{e}"))?;
                    received += n as u64;
                    if last_report.elapsed().as_millis() >= 200 {
                        on_progress(received, total);
                        last_report = Instant::now();
                    }
                }
                f.flush().ok();
                drop(f);
                if received < 1024 {
                    let _ = fs::remove_file(&part_path);
                    return Err("下载文件过小，疑似损坏".to_string());
                }
                on_progress(received, total.max(received));
                fs::rename(&part_path, &final_path).map_err(|e| format!("保存下载文件失败：{e}"))?;
                return Ok(final_path);
            }

            let mut rest = Vec::new();
            reader.take(4 * 1024 * 1024).read_to_end(&mut rest).ok();
            let mut full = head;
            full.truncate(head_len);
            full.extend_from_slice(&rest);
            let html = String::from_utf8_lossy(&full).to_string();
            let low = html.to_lowercase();
            if low.contains("daily limit reached") || low.contains("downloads from your ip") {
                return Err("今日下载额度已达上限（游客共享 IP 5 次/天、登录基础账号 10 次/天），请登录账号或明天再试".to_string());
            }
            if let Some(next) = extract_secondary_download_url(&html, &url) {
                url = next;
                continue;
            }
            return Err("未直接拿到电子书文件（可能需登录或触发浏览器下载确认）；可点「浏览器打开」手动下，或登录账号后重试".to_string());
        }
    }
}

pub fn candidate_sites_for_data(data_dir: &Path, custom_extra: &[String]) -> Vec<String> {
    let mut list: Vec<String> = Vec::new();
    let mut push = |s: String| {
        let n = normalize_site(&s);
        if !n.is_empty() && !list.contains(&n) { list.push(n); }
    };
    for c in custom_extra { push(c.clone()); }
    let cur = ZlibClient::load_session(data_dir);
    push(cur.site);
    if let Ok(txt) = fs::read_to_string(data_dir.join("zlib_learned_sites.json")) {
        if let Ok(arr) = serde_json::from_str::<Vec<String>>(&txt) {
            for s in arr { push(s); }
        }
    }
    for b in BUILTIN_SITES { push(b.to_string()); }
    list
}

pub fn save_learned_sites(data_dir: &Path, sites: &[String]) {
    let arr: Vec<String> = sites.iter().map(|s| normalize_site(s)).collect();
    let _ = fs::write(data_dir.join("zlib_learned_sites.json"), serde_json::to_string_pretty(&arr).unwrap_or_default());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pow_solver_valid_sha1_condition() {
        let full_seed = "A63C3D13877B1311E829FEFA5B0488AFB90B6C9D12123456";
        let seed = &full_seed[..40];
        let html = format!(r#"<script>const a=['{seed}','c_token=','array'];if((s[n1]===0xb0)&&(s[n1+0x1]===0xb)){{}}</script>"#);
        let t0 = Instant::now();
        let (tok, _) = solve_pow_challenge(&html).expect("PoW 应有解");
        assert!(t0.elapsed().as_millis() < 3000);
        let i: u32 = tok[seed.len()..].parse().unwrap();
        let d = ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, format!("{seed}{i}").as_bytes());
        let n1 = usize::from_str_radix(&seed[..1], 16).unwrap();
        assert_eq!(d.as_ref()[n1], 0xb0);
        assert_eq!(d.as_ref()[n1 + 1], 0x0b);
    }

    #[test]
    fn parse_access_info_filters_only_library_domains() {
        let txt = "Main domains\n    https://z-lib.sk\n    https://z-library.im\n\nStable user mirrors\n    https://libb.la\n\nDesktop APP\n    MacOS: https://cdn-zlib.sk/a.dmg\n\nSocial\n    https://x.com/Z_Lib_official\n    https://reddit.com/r/zlibrary\n";
        let list = parse_access_info_domains(txt);
        assert_eq!(list, vec!["https://z-lib.sk".to_string(), "https://z-library.im".to_string(), "https://libb.la".to_string()]);
        assert!(!list.iter().any(|u| u.contains("x.com") || u.contains("reddit")));
    }

    #[test]
    fn extract_books_exact_fixture() {
        let html = r#"<div id="searchResultBox">
          <z-bookcard id="1" href="/book/a/x.html" download="/dl/d1" language="Chinese" year="2022" extension="EPUB" filesize="1.2 MB"><div slot="title">深入理解 &amp; 实践</div><div slot="author">张三</div></z-bookcard>
          <z-bookcard id="2" href="/book/b/y.html" download="/dl/d2" language="English" year="2020" extension="pdf" filesize="5.8 MB"><div slot="title">Python Basics</div><div slot="author">Real Python</div></z-bookcard>
        </div><div><z-bookcard id="9" href="/rec" download="/dl/r"><div slot="title">边栏推荐排除</div></z-bookcard></div>"#;
        let v = extract_search_books(html);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].title, "深入理解 & 实践");
        assert_eq!(v[0].extension, "epub");
        assert_eq!(v[1].download_path, "/dl/d2");
        assert_eq!(friendly_lang_label("english"), "English");
        assert_eq!(friendly_lang_label("Chinese"), "中文");
        assert_eq!(friendly_lang_label("japanese"), "日文");
        assert_eq!(friendly_lang_label("dutch"), "Dutch");
        assert_eq!(friendly_lang_label(""), "未知语言");
    }
}

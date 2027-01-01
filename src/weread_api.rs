//! 微信读书在线同步：官方网页扫码登录（open.weixin.qq.com qrconnect + 长轮询 + weread `/api/login/wxCode`）拉取 Cookie，
//! 再经网页/移动端接口拉取书架进度、划线和批注想法。Cookie 只写本地 0600 文件，不打印、不上传非微信域名。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::external_sync::{now_unix_ts, ts_to_date_string, ExternalBook, ExternalNote, ExternalSyncStore, SyncSource};

const APP_ID: &str = "wxd80042f4d6cfc9a6";
const UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36";

#[derive(Debug, Clone)]
pub struct QrSession {
    pub token: String,
    pub png_path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QrPollState {
    Waiting,
    Scanned,
    Confirmed(String),
    Expired,
}

pub fn extract_qr_token(html: &str) -> Option<String> {
    let needle = "/connect/qrcode/";
    let mut from = 0usize;
    while let Some(idx) = html[from..].find(needle) {
        let start = from + idx + needle.len();
        let tail = &html[start..];
        let end = tail.find(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-').unwrap_or(tail.len());
        if end >= 8 {
            return Some(tail[..end].to_string());
        }
        from = start;
    }
    None
}

pub fn parse_qr_poll_text(txt: &str) -> QrPollState {
    let err_code = txt
        .split("window.wx_errcode=")
        .nth(1)
        .and_then(|s| s.split(';').next())
        .and_then(|s| s.trim().parse::<i32>().ok())
        .unwrap_or(408);
    match err_code {
        402 => QrPollState::Scanned,
        405 => {
            let code = txt
                .split("window.wx_code='")
                .nth(1)
                .and_then(|s| s.split('\'').next())
                .unwrap_or("")
                .to_string();
            if code.is_empty() { QrPollState::Expired } else { QrPollState::Confirmed(code) }
        }
        408 => QrPollState::Waiting,
        _ => QrPollState::Expired,
    }
}

fn base_agent(redirects: u32, timeout_secs: u64) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(12))
        .timeout(Duration::from_secs(timeout_secs))
        .redirects(redirects)
        .user_agent(UA)
        .build()
}

pub fn start_qr_session(data_dir: &Path) -> Result<QrSession, String> {
    let redir = "https%3A%2F%2Fweread.qq.com%2F";
    let url = format!(
        "https://open.weixin.qq.com/connect/qrconnect?appid={APP_ID}&redirect_uri={redir}&response_type=code&scope=snsapi_login&state="
    );
    let html = base_agent(5, 20)
        .get(&url)
        .call()
        .map_err(|e| format!("获取微信登录二维码页面失败：{e}"))?
        .into_string()
        .map_err(|e| format!("读取二维码页面失败：{e}"))?;
    let token = extract_qr_token(&html).ok_or_else(|| "未能在微信页面找到二维码标识".to_string())?;

    let img_resp = base_agent(5, 20)
        .get(&format!("https://open.weixin.qq.com/connect/qrcode/{token}"))
        .call()
        .map_err(|e| format!("下载二维码图片失败：{e}"))?;
    let mut bytes = Vec::new();
    img_resp
        .into_reader()
        .take(2 * 1024 * 1024)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("保存二维码图片失败：{e}"))?;
    if bytes.len() < 500 {
        return Err("下载到的二维码图片异常过小".to_string());
    }

    fs::create_dir_all(data_dir).map_err(|e| format!("创建数据目录失败：{e}"))?;
    let png_path = data_dir.join("weread_login_qr.png");
    if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        fs::write(&png_path, &bytes).map_err(|e| format!("写入二维码 PNG 失败：{e}"))?;
    } else {
        let raw_path = data_dir.join("weread_login_qr.raw");
        fs::write(&raw_path, &bytes).map_err(|e| format!("写入二维码临时文件失败：{e}"))?;
        let out = Command::new("sips")
            .args(["-s", "format", "png"])
            .arg(&raw_path)
            .arg("--out")
            .arg(&png_path)
            .output()
            .map_err(|e| format!("调用 sips 转换二维码失败：{e}"))?;
        let _ = fs::remove_file(&raw_path);
        if !out.status.success() || !png_path.exists() {
            return Err(format!("二维码格式转换失败：{}", String::from_utf8_lossy(&out.stderr)));
        }
    }

    Ok(QrSession { token, png_path })
}

use std::io::Read;

pub fn poll_qr_until_login(
    qr: &QrSession,
    cancel: &AtomicBool,
    max_secs: u64,
    on_status: &dyn Fn(&str),
) -> Result<String, String> {
    let start = Instant::now();
    let mut last = "404";
    on_status("请用微信扫码，并在手机上确认登录");
    while start.elapsed().as_secs() < max_secs {
        if cancel.load(Ordering::Relaxed) {
            return Err("已取消扫码登录".to_string());
        }
        let url = format!("https://lp.open.weixin.qq.com/connect/l/qrconnect?uuid={}&last={last}", qr.token);
        // 单次轮询最多等 4 秒：超时后回到循环头立即检查 cancel，保证「取消扫码」在 4 秒左右响应
        let resp = base_agent(2, 4).get(&url).call();
        let txt = match resp {
            Ok(r) => r.into_string().unwrap_or_default(),
            Err(e) => {
                // 长轮询超时/网络瞬断不算失败，继续轮询直到总超时或取消
                let msg = e.to_string();
                if msg.contains("timed out") || msg.contains("timeout") {
                    continue;
                }
                thread_sleep_ms(400);
                continue;
            }
        };
        match parse_qr_poll_text(&txt) {
            QrPollState::Waiting => {
                last = "404";
            }
            QrPollState::Scanned => {
                last = "402";
                on_status("已扫码，请在手机上点「确认登录」…");
            }
            QrPollState::Confirmed(code) => {
                on_status("已确认，正在登录微信读书…");
                return exchange_code_for_cookie(&code);
            }
            QrPollState::Expired => {
                return Err("二维码已过期或被取消，请重新点击「扫码同步」".to_string());
            }
        }
        thread_sleep_ms(300);
    }
    Err("扫码等待超时（3 分钟），请重新点击「扫码同步」".to_string())
}

fn thread_sleep_ms(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

fn harvest_cookies(resp: &ureq::Response, jar: &mut HashMap<String, String>) {
    for line in resp.all("set-cookie") {
        if let Some(pair) = line.split(';').next() {
            if let Some((k, v)) = pair.split_once('=') {
                let k = k.trim();
                if !k.is_empty() {
                    jar.insert(k.to_string(), v.trim().to_string());
                }
            }
        }
    }
}

fn jar_header(jar: &HashMap<String, String>) -> String {
    let mut keys: Vec<&String> = jar.keys().collect();
    keys.sort();
    keys.into_iter().map(|k| format!("{k}={}", jar[k])).collect::<Vec<_>>().join("; ")
}

fn exchange_code_for_cookie(code: &str) -> Result<String, String> {
    let agent = base_agent(0, 20);
    let body = json!({
        "webCode": code,
        "isAutoLogout": false,
        "isFromweb": true,
        "state": "",
    });
    let mut jar: HashMap<String, String> = HashMap::new();
    let res = agent
        .post("https://weread.qq.com/api/login/wxCode")
        .set("Content-Type", "application/json")
        .set("Origin", "https://weread.qq.com")
        .set("Referer", "https://weread.qq.com/")
        .send_json(body);

    let body_txt = match res {
        Ok(r) => {
            harvest_cookies(&r, &mut jar);
            r.into_string().unwrap_or_default()
        }
        Err(ureq::Error::Status(_, r)) => {
            harvest_cookies(&r, &mut jar);
            r.into_string().unwrap_or_default()
        }
        Err(e) => return Err(format!("登录请求网络失败：{e}")),
    };

    let ok_by_cookie = jar.contains_key("wr_skey");
    let ok_by_json = serde_json::from_str::<Value>(&body_txt)
        .ok()
        .and_then(|v| v.get("succeed").and_then(|s| s.as_bool()).or_else(|| v.get("data").and_then(|d| d.get("succeed")).and_then(|s| s.as_bool())))
        .unwrap_or(false);

    if (ok_by_cookie || ok_by_json) && jar.contains_key("wr_vid") {
        let c = jar_header(&jar);
        // 用一个只读接口立即验证 Cookie 是否可用
        let check = get_json_cookie("https://weread.qq.com/web/shelf/sync", &c)?;
        if has_err_code(&check) {
            return Err(format!("登录接口返回成功但 Cookie 验证未通过：{}", short_err_msg(&check)));
        }
        return Ok(c);
    }

    let short: String = body_txt.chars().take(140).collect();
    Err(format!("微信读书登录换取 Cookie 失败：{short}"))
}

fn has_err_code(v: &Value) -> bool {
    for k in ["errCode", "errcode"] {
        if let Some(n) = v.get(k).and_then(|x| x.as_i64()) {
            if n != 0 {
                return true;
            }
        }
    }
    false
}

fn short_err_msg(v: &Value) -> String {
    v.get("errMsg").or_else(|| v.get("errmsg")).and_then(|s| s.as_str()).unwrap_or("接口返回错误").to_string()
}

fn get_json_cookie(url: &str, cookie: &str) -> Result<Value, String> {
    let r = base_agent(5, 20)
        .get(url)
        .set("Cookie", cookie)
        .set("Accept", "application/json, text/plain, */*")
        .set("Referer", "https://weread.qq.com/")
        .call();
    read_json_res(r)
}

fn post_json_cookie(url: &str, cookie: &str, body: Value) -> Result<Value, String> {
    let r = base_agent(5, 20)
        .post(url)
        .set("Cookie", cookie)
        .set("Content-Type", "application/json")
        .set("Origin", "https://weread.qq.com")
        .set("Referer", "https://weread.qq.com/")
        .send_json(body);
    read_json_res(r)
}

fn read_json_res(r: Result<ureq::Response, ureq::Error>) -> Result<Value, String> {
    match r {
        Ok(resp) => {
            let txt = resp.into_string().map_err(|e| format!("读取响应失败：{e}"))?;
            serde_json::from_str(&txt).map_err(|_| "接口返回非 JSON（可能需要重新登录）".to_string())
        }
        Err(ureq::Error::Status(code, resp)) => {
            let txt = resp.into_string().unwrap_or_default();
            if let Ok(v) = serde_json::from_str::<Value>(&txt) {
                return Ok(v);
            }
            Err(format!("接口 HTTP {code}"))
        }
        Err(e) => Err(format!("网络请求失败：{e}")),
    }
}

pub fn save_cookie(data_dir: &Path, cookie: &str) -> Result<(), String> {
    let p = crate::icloud_store::session_file_path(data_dir);
    let s = serde_json::to_string(&json!({ "cookie": cookie })).map_err(|e| e.to_string())?;
    fs::write(&p, s).map_err(|e| format!("保存登录态失败：{e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&p, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

pub fn load_cookie(data_dir: &Path) -> String {
    let p = crate::icloud_store::session_file_path(data_dir);
    fs::read_to_string(p)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.get("cookie").and_then(|c| c.as_str()).map(str::to_string))
        .unwrap_or_default()
}

pub fn clear_cookie(data_dir: &Path) {
    let _ = fs::remove_file(crate::icloud_store::session_file_path(data_dir));
}

fn norm_progress(raw: Option<&Value>) -> Option<f32> {
    let n = raw.and_then(|v| v.as_f64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))?;
    if !(0.0..=1000.0).contains(&n) {
        return None;
    }
    Some(if n <= 1.0 { (n * 100.0) as f32 } else { n as f32 }.clamp(0.0, 100.0))
}

pub fn parse_shelf_books(v: &Value) -> Vec<ExternalBook> {
    let mut out = Vec::new();
    let arr = v.get("books").and_then(|a| a.as_array()).cloned().unwrap_or_default();
    let prog_map = v.get("bookProgress").and_then(|m| m.as_object());
    for b in arr {
        let bid = b.get("bookId").and_then(|x| x.as_str().map(str::to_string).or_else(|| x.as_i64().map(|n| n.to_string()))).unwrap_or_default();
        let title = b.get("title").and_then(|x| x.as_str()).unwrap_or("未命名").to_string();
        if bid.is_empty() || title.is_empty() {
            continue;
        }
        let author = b.get("author").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let finish = b.get("finishReading").and_then(|x| x.as_i64()).unwrap_or(0) == 1;
        let mut pct = norm_progress(b.get("progress")).unwrap_or(0.0);
        if let Some(pm) = prog_map {
            if let Some(pv) = pm.get(&bid).and_then(|x| norm_progress(x.get("progress"))) {
                pct = pv;
            }
        }
        if finish {
            pct = 100.0;
        }
        out.push(ExternalBook {
            source: SyncSource::WeRead,
            external_id: bid,
            title,
            author,
            progress_pct: pct,
            progress_known: true,
            local_path: None,
            packed_epub_path: None,
            has_drm: false,
            highlight_count: 0,
            note_count: 0,
            last_active: b.get("updateTime").and_then(|x| x.as_i64()).map(ts_to_date_string).unwrap_or_default(),
        });
    }
    out
}

pub fn parse_bookmark_items(book_id: &str, book_title: &str, v: &Value) -> Vec<ExternalNote> {
    let arr = v
        .get("updated")
        .or_else(|| v.get("bookmarks"))
        .or_else(|| v.get("items"))
        .and_then(|a| a.as_array())
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::new();
    for (i, b) in arr.into_iter().enumerate() {
        let text = b.get("markText").or_else(|| b.get("mark_text")).and_then(|s| s.as_str()).unwrap_or("").trim().to_string();
        if text.is_empty() {
            continue;
        }
        let id = b.get("bookmarkId").and_then(|x| x.as_str().map(str::to_string).or_else(|| x.as_i64().map(|n| n.to_string())))
            .unwrap_or_else(|| format!("bm_{}_{}", book_id, i));
        let ts = b.get("createTime").and_then(|x| x.as_i64()).unwrap_or(0);
        let chapter = b.get("chapterTitle").and_then(|s| s.as_str()).unwrap_or("").to_string();
        out.push(ExternalNote {
            id: format!("wr_bm_{id}"),
            source: SyncSource::WeRead,
            external_book_id: book_id.to_string(),
            book_title: book_title.to_string(),
            chapter,
            text,
            note: String::new(),
            color_idx: b.get("style").and_then(|s| s.as_u64()).unwrap_or(1) as u8,
            kind_label: "划线".into(),
            date_str: if ts > 0 { ts_to_date_string(ts) } else { String::new() },
            sort_ts: ts,
        });
    }
    out
}

pub fn parse_review_items(book_id: &str, book_title: &str, v: &Value) -> Vec<ExternalNote> {
    let arr = v.get("reviews").and_then(|a| a.as_array()).cloned().unwrap_or_default();
    let mut out = Vec::new();
    for (i, item) in arr.into_iter().enumerate() {
        let r = item.get("review").filter(|x| x.is_object()).cloned().unwrap_or_else(|| item.clone());
        let content = r.get("content").and_then(|s| s.as_str()).unwrap_or("").trim().to_string();
        let abs = r.get("abstract").and_then(|s| s.as_str()).unwrap_or("").trim().to_string();
        if content.is_empty() && abs.is_empty() {
            continue;
        }
        // 纯公开转发无内容批注的跳过，保留有想法或有关联划线且个人创建的内容
        let id = r.get("reviewId").and_then(|x| x.as_str().map(str::to_string).or_else(|| x.as_i64().map(|n| n.to_string())))
            .unwrap_or_else(|| format!("rv_{}_{}", book_id, i));
        let ts = r.get("createTime").and_then(|x| x.as_i64()).unwrap_or(0);
        let chapter = r.get("chapterTitle").and_then(|s| s.as_str()).unwrap_or("").to_string();
        let is_note = !content.is_empty();
        out.push(ExternalNote {
            id: format!("wr_rv_{id}"),
            source: SyncSource::WeRead,
            external_book_id: book_id.to_string(),
            book_title: book_title.to_string(),
            chapter,
            text: abs,
            note: content,
            color_idx: 0,
            kind_label: if is_note { "批注" } else { "想法".into() }.to_string(),
            date_str: if ts > 0 { ts_to_date_string(ts) } else { String::new() },
            sort_ts: ts,
        });
    }
    out
}

pub struct WeReadSyncReport {
    pub books: usize,
    pub bookmarks: usize,
    pub notes: usize,
}

pub fn sync_weread_online(
    cookie: &str,
    store: &mut ExternalSyncStore,
    on_progress: &dyn Fn(&str),
) -> Result<WeReadSyncReport, String> {
    if cookie.trim().is_empty() {
        return Err("尚未登录微信读书，请先扫码或粘贴 Cookie".to_string());
    }
    on_progress("正在拉取微信读书书架…");
    let shelf = get_json_cookie("https://weread.qq.com/web/shelf/sync", cookie)?;
    if has_err_code(&shelf) {
        return Err(format!("微信读书登录态无效或已过期（{}），请重新扫码", short_err_msg(&shelf)));
    }
    let mut books = parse_shelf_books(&shelf);
    let mut all_notes: Vec<ExternalNote> = Vec::new();
    let mut seen_note_ids: HashSet<String> = HashSet::new();

    let total = books.len();
    for (idx, bk) in books.iter_mut().enumerate().take(80) {
        on_progress(&format!("正在同步微信读书划线与笔记 ({}/{})…", idx + 1, total.min(80)));
        let bid = bk.external_id.clone();

        // 划线
        for url in ["https://i.weread.qq.com/book/bookmarklist", "https://weread.qq.com/web/book/bookmarklist"] {
            if let Ok(v) = post_json_cookie(url, cookie, json!({ "bookId": bid })) {
                if !has_err_code(&v) {
                    let items = parse_bookmark_items(&bid, &bk.title, &v);
                    for n in items {
                        if seen_note_ids.insert(n.id.clone()) {
                            all_notes.push(n);
                        }
                    }
                    break;
                }
            }
        }

        // 想法与批注
        for url in ["https://i.weread.qq.com/review/list", "https://weread.qq.com/web/review/list"] {
            if let Ok(v) = post_json_cookie(url, cookie, json!({ "bookId": bid, "listType": 11, "mine": 1 })) {
                if !has_err_code(&v) {
                    let items = parse_review_items(&bid, &bk.title, &v);
                    for n in items {
                        if seen_note_ids.insert(n.id.clone()) {
                            all_notes.push(n);
                        }
                    }
                    break;
                }
            }
        }

        // 进度补充（书架未带时）
        if bk.progress_pct <= 0.0 {
            for url in ["https://i.weread.qq.com/book/progress", "https://weread.qq.com/web/book/progress"] {
                if let Ok(v) = post_json_cookie(url, cookie, json!({ "bookId": bid })) {
                    if !has_err_code(&v) {
                        if let Some(p) = norm_progress(v.get("progress")) {
                            bk.progress_pct = p;
                            break;
                        }
                    }
                }
            }
        }
        thread_sleep_ms(80);
    }

    // 统计每本书的划线和批注数
    for bk in &mut books {
        let mut hl = 0usize;
        let mut nt = 0usize;
        for n in &all_notes {
            if n.external_book_id == bk.external_id {
                if n.note.is_empty() { hl += 1; } else { nt += 1; }
            }
        }
        bk.highlight_count = hl;
        bk.note_count = nt;
    }

    // 合并到 store（保留本地文件导入的 local-* 项与苹果图书）
    store.books.retain(|b| b.source != SyncSource::WeRead || b.external_id.starts_with("local-"));
    store.notes.retain(|n| n.source != SyncSource::WeRead || n.id.starts_with("local-"));
    let nb = all_notes.iter().filter(|n| n.note.is_empty()).count();
    let nt = all_notes.iter().filter(|n| !n.note.is_empty()).count();
    let book_count = books.len();
    store.books.extend(books);
    store.notes.extend(all_notes);
    store.updated_weread_ts = now_unix_ts();
    store.notes.sort_by(|a, b| b.sort_ts.cmp(&a.sort_ts));

    Ok(WeReadSyncReport { books: book_count, bookmarks: nb, notes: nt })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qr_token_and_poll_state_parsing() {
        let html = r#"<div><img src="https://open.weixin.qq.com/connect/qrcode/051ILi5C1QC9ll2v"/></div>"#;
        assert_eq!(extract_qr_token(html), Some("051ILi5C1QC9ll2v".to_string()));
        assert_eq!(parse_qr_poll_text("window.wx_errcode=408;window.wx_code='';"), QrPollState::Waiting);
        assert_eq!(parse_qr_poll_text("window.wx_errcode=402;window.wx_code='';"), QrPollState::Scanned);
        assert_eq!(parse_qr_poll_text("window.wx_errcode=405;window.wx_code='abc123CODE';"), QrPollState::Confirmed("abc123CODE".into()));
        assert_eq!(parse_qr_poll_text("window.wx_errcode=403;window.wx_code='';"), QrPollState::Expired);
    }

    #[test]
    fn parse_shelf_bookmarks_and_reviews_shapes() {
        let shelf = json!({
            "books": [
                {"bookId": "b1", "title": "置身事内", "author": "兰小欢", "finishReading": 0, "updateTime": 1700000000},
                {"bookId": "b2", "title": "纳瓦尔宝典", "author": "埃里克", "finishReading": 1}
            ],
            "bookProgress": {"b1": {"progress": 37.5}}
        });
        let books = parse_shelf_books(&shelf);
        assert_eq!(books.len(), 2);
        assert!((books[0].progress_pct - 37.5).abs() < 0.01);
        assert!((books[1].progress_pct - 100.0).abs() < 0.01);

        let bm = json!({"updated": [{"bookmarkId": "bm1", "markText": "理解政府行为", "chapterTitle": "第一章", "createTime": 1700000100}]});
        let notes = parse_bookmark_items("b1", "置身事内", &bm);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].text, "理解政府行为");

        let rv = json!({"reviews": [{"review": {"reviewId": "r9", "abstract": "地方政府", "content": "土地财政是关键", "chapterTitle": "第二章", "createTime": 1700000200}}]});
        let notes2 = parse_review_items("b1", "置身事内", &rv);
        assert_eq!(notes2.len(), 1);
        assert_eq!(notes2[0].note, "土地财政是关键");
        assert_eq!(notes2[0].text, "地方政府");
        assert_eq!(notes2[0].kind_label, "批注");
    }
}

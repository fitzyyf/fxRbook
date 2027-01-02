//! 苹果「图书」与「微信读书」外部阅读数据统一同步模型与本地适配器：
//! - 统一对象：ExternalBook（书架/书目与进度、可打开缓存文件）与 ExternalNote（划线、批注）；
//! - 苹果图书：通过系统 `/usr/bin/sqlite3` 只读读取 BKLibrary 与 AEAnnotation（绝不写苹果数据库），
//!   无 DRM 的目录型解压 EPUB 打包缓存到本应用目录供阅伴直接打开；未下载到本机的云端划线也一并汇总；
//! - 微信读书：在线（Cookie/扫码）与离线导出的 TXT/Markdown 笔记文件导入两条路径，统一入库幂等去重。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use zip::write::SimpleFileOptions;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyncSource {
    AppleBooks,
    WeRead,
}

impl SyncSource {
    pub fn label(&self) -> &'static str {
        match self {
            SyncSource::AppleBooks => "苹果图书",
            SyncSource::WeRead => "微信读书",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExternalBook {
    pub source: SyncSource,
    pub external_id: String,
    pub title: String,
    pub author: String,
    pub progress_pct: f32,
    /// 已知进度时才为 true（纯笔记书目不虚报 0% 进度）
    #[serde(default = "default_true")]
    pub progress_known: bool,
    pub local_path: Option<String>,
    pub packed_epub_path: Option<String>,
    pub has_drm: bool,
    pub highlight_count: usize,
    pub note_count: usize,
    pub last_active: String,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExternalNote {
    pub id: String,
    pub source: SyncSource,
    pub external_book_id: String,
    pub book_title: String,
    pub chapter: String,
    pub text: String,
    pub note: String,
    pub color_idx: u8,
    pub kind_label: String,
    pub date_str: String,
    pub sort_ts: i64,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct ExternalSyncStore {
    #[serde(default)]
    pub updated_apple_ts: i64,
    #[serde(default)]
    pub updated_weread_ts: i64,
    #[serde(default)]
    pub books: Vec<ExternalBook>,
    #[serde(default)]
    pub notes: Vec<ExternalNote>,
}

pub fn now_unix_ts() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Howard Hinnant civil_from_days 纯算法（UTC 日期串）
pub fn ts_to_date_string(unix_secs: i64) -> String {
    if unix_secs <= 0 {
        return String::new();
    }
    let days = unix_secs.div_euclid(86_400);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}")
}

fn store_path(data_dir: &Path) -> PathBuf {
    crate::icloud_store::state_file_path(data_dir, "external_sync.json")
}

pub fn load_store(data_dir: &Path) -> ExternalSyncStore {
    let mut store: ExternalSyncStore = fs::read_to_string(store_path(data_dir))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let t = crate::tombstones::load(data_dir);
    crate::tombstones::filter_external_notes(&mut store, &t);
    store
}

pub fn save_store(data_dir: &Path, store: &ExternalSyncStore) -> Result<(), String> {
    fs::create_dir_all(data_dir).map_err(|e| format!("创建数据目录失败：{e}"))?;
    let p = store_path(data_dir);
    let tmp = p.with_extension("json.tmp");
    let mut filtered = store.clone();
    let t = crate::tombstones::load(data_dir);
    crate::tombstones::filter_external_notes(&mut filtered, &t);
    let txt = serde_json::to_string_pretty(&filtered).map_err(|e| e.to_string())?;
    fs::write(&tmp, txt).map_err(|e| format!("写入同步缓存失败：{e}"))?;
    fs::rename(&tmp, &p).map_err(|e| format!("保存同步缓存失败：{e}"))
}

fn sqlite_json_query(db: &Path, sql: &str) -> Result<Vec<Value>, String> {
    let uri = format!(
        "file:{}?mode=ro",
        db.to_string_lossy().replace('%', "%25").replace('?', "%3F").replace('#', "%23")
    );
    let full_sql = format!("PRAGMA query_only=ON; {sql}");
    let out = Command::new("/usr/bin/sqlite3")
        .arg("-json")
        .arg(&uri)
        .arg(&full_sql)
        .output()
        .map_err(|e| format!("调用系统 sqlite3 失败：{e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("读取苹果图书数据库失败：{}", err.chars().take(160).collect::<String>()));
    }
    let txt = String::from_utf8_lossy(&out.stdout);
    if txt.trim().is_empty() {
        return Ok(Vec::new());
    }
    serde_json::from_str(&txt).map_err(|e| format!("解析 sqlite3 JSON 失败：{e}"))
}

fn ibooks_documents_dir() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_default();
    let container = PathBuf::from(&home).join("Library/Containers/com.apple.iBooksX/Data/Documents");
    if container.exists() {
        container
    } else {
        PathBuf::from(home).join("Library/Application Support/iBooksX")
    }
}

fn find_sqlite_file(dir: &Path, prefix: &str) -> Option<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .ok()?
        .filter_map(|e| {
            let p = e.ok()?.path();
            let name = p.file_name()?.to_string_lossy().to_string();
            if name.starts_with(prefix) && name.ends_with(".sqlite") {
                Some(p)
            } else {
                None
            }
        })
        .collect();
    files.sort();
    files.into_iter().next()
}

fn dir_max_mtime(p: &Path) -> i64 {
    fn walk(dir: &Path, best: &mut SystemTime) {
        if let Ok(rd) = fs::read_dir(dir) {
            for e in rd.filter_map(|e| e.ok()) {
                if let Ok(md) = e.metadata() {
                    if md.is_dir() {
                        walk(&e.path(), best);
                    } else if let Ok(m) = md.modified() {
                        if m > *best {
                            *best = m;
                        }
                    }
                }
            }
        }
    }
    let mut best = fs::metadata(p).and_then(|m| m.modified()).unwrap_or(UNIX_EPOCH);
    if p.is_dir() {
        walk(p, &mut best);
    }
    best.duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn list_rel_paths(root: &Path) -> Vec<String> {
    fn walk(base: &Path, cur: &Path, out: &mut Vec<String>) {
        if let Ok(rd) = fs::read_dir(cur) {
            let mut items: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|x| x.path())).collect();
            items.sort();
            for p in items {
                if p.is_dir() {
                    walk(base, &p, out);
                } else if p.is_file() {
                    if let Ok(rel) = p.strip_prefix(base) {
                        out.push(rel.to_string_lossy().replace('\\', "/"));
                    }
                }
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort();
    out
}

/// 把苹果图书解压存放的 .epub 目录打包成缓存 zip（带缓存复用）；遇到 FairPlay DRM 返回 Ok(None)。
pub fn pack_epub_source(src: &Path, cache_dir: &Path, asset_id: &str) -> Result<Option<String>, String> {
    if src.is_file() {
        let ext_ok = src.extension().map(|s| {
            let e = s.to_string_lossy().to_lowercase();
            e == "epub" || e == "pdf"
        }).unwrap_or(false);
        if ext_ok {
            return Ok(Some(src.to_string_lossy().to_string()));
        }
        return Ok(None);
    }
    if !src.is_dir() {
        return Ok(None);
    }
    let enc_file = src.join("META-INF/encryption.xml");
    if enc_file.exists() {
        if let Ok(t) = fs::read_to_string(&enc_file) {
            if t.contains("<EncryptedData") {
                return Ok(None); // 苹果商店 DRM 加密，不解密，只同步进度与划线
            }
        }
    }

    fs::create_dir_all(cache_dir).map_err(|e| format!("创建 EPUB 缓存目录失败：{e}"))?;
    let safe_id: String = asset_id.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    let out_epub = cache_dir.join(format!("{safe_id}.epub"));
    let newest_src = dir_max_mtime(src);
    let cache_mtime = fs::metadata(&out_epub).and_then(|m| m.modified()).ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(0);

    if out_epub.exists() && cache_mtime >= newest_src && newest_src > 0 {
        return Ok(Some(out_epub.to_string_lossy().to_string()));
    }

    let tmp = cache_dir.join(format!("{safe_id}.packing.tmp"));
    let _ = fs::remove_file(&tmp);
    let file = fs::File::create(&tmp).map_err(|e| format!("创建打包缓存失败：{e}"))?;
    let mut zw = zip::ZipWriter::new(file);
    let rels = list_rel_paths(src);

    let stored = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let deflated = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);

    // mimetype 必须第一个写入
    if rels.iter().any(|r| r == "mimetype") {
        zw.start_file("mimetype", stored).map_err(|e| e.to_string())?;
        zw.write_all(&fs::read(src.join("mimetype")).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    }
    for rel in rels {
        if rel == "mimetype" {
            continue;
        }
        zw.start_file(&rel, deflated).map_err(|e| format!("写入条目 {rel} 失败：{e}"))?;
        zw.write_all(&fs::read(src.join(&rel)).map_err(|e| format!("读取 {rel} 失败：{e}"))?).map_err(|e| e.to_string())?;
    }
    let mut fin = zw.finish().map_err(|e| format!("完成 EPUB 压缩失败：{e}"))?;
    fin.flush().ok();
    drop(fin);
    fs::rename(&tmp, &out_epub).map_err(|e| format!("缓存文件替换失败：{e}"))?;
    Ok(Some(out_epub.to_string_lossy().to_string()))
}

pub struct AppleSyncReport {
    pub shelf_books: usize,
    pub readable_books: usize,
    pub highlights: usize,
    pub notes: usize,
}

fn apple_cocoa_to_unix(cocoa_secs: f64) -> i64 {
    (cocoa_secs + 978_307_200.0) as i64
}

pub fn sync_apple_books(data_dir: &Path) -> Result<AppleSyncReport, String> {
    let docs = ibooks_documents_dir();
    let lib_db = find_sqlite_file(&docs.join("BKLibrary"), "BKLibrary")
        .ok_or_else(|| "未找到苹果图书书架数据库（请先打开一次系统「图书」App）".to_string())?;
    let ann_db = find_sqlite_file(&docs.join("AEAnnotation"), "AEAnnotation");

    let rows = sqlite_json_query(
        &lib_db,
        "SELECT ZASSETID AS id, ZTITLE AS title, ZAUTHOR AS author, ZREADINGPROGRESS AS prog, \
         ZBOOKHIGHWATERMARKPROGRESS AS highw, ZPATH AS path, ZLASTOPENDATE AS lastopen, ZISFINISHED AS finished \
         FROM ZBKLIBRARYASSET WHERE ZTITLE IS NOT NULL AND COALESCE(ZISHIDDEN,0)=0",
    )?;

    let cache_dir = data_dir.join("external_epub_cache");
    let mut books: Vec<ExternalBook> = Vec::new();
    let mut title_map: HashMap<String, String> = HashMap::new();
    let mut shelf_order: HashSet<String> = HashSet::new();

    for r in &rows {
        let id = r.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let title = r.get("title").and_then(|v| v.as_str()).unwrap_or("未命名").to_string();
        if id.is_empty() {
            continue;
        }
        shelf_order.insert(id.clone());
        title_map.insert(id.clone(), title.clone());
        let author = r.get("author").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let p1 = r.get("prog").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let p2 = r.get("highw").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let finished = r.get("finished").and_then(|v| v.as_i64()).unwrap_or(0) == 1;
        let pct = if finished { 100.0 } else { (p1.max(p2).clamp(0.0, 1.0) * 100.0) as f32 };
        let path_str = r.get("path").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let last_ts = r.get("lastopen").and_then(|v| v.as_f64()).map(apple_cocoa_to_unix).unwrap_or(0);

        let (packed, has_drm) = if !path_str.is_empty() {
            let sp = PathBuf::from(&path_str);
            match pack_epub_source(&sp, &cache_dir, &id) {
                Ok(Some(p)) => (Some(p), false),
                Ok(None) => (None, true),
                Err(_) => (None, false), // 打包临时异常不阻塞笔记与进度同步
            }
        } else {
            (None, false)
        };

        books.push(ExternalBook {
            source: SyncSource::AppleBooks,
            external_id: id,
            title,
            author,
            progress_pct: pct,
            progress_known: true,
            local_path: if path_str.is_empty() { None } else { Some(path_str) },
            packed_epub_path: packed,
            has_drm,
            highlight_count: 0,
            note_count: 0,
            last_active: ts_to_date_string(last_ts),
        });
    }

    let mut notes: Vec<ExternalNote> = Vec::new();
    if let Some(ann_path) = ann_db {
        let arows = sqlite_json_query(
            &ann_path,
            "SELECT ZANNOTATIONUUID AS uuid, ZANNOTATIONASSETID AS asset, ZANNOTATIONSELECTEDTEXT AS txt, \
             ZANNOTATIONNOTE AS note, ZANNOTATIONSTYLE AS style, ZANNOTATIONCREATIONDATE AS cdate \
             FROM ZAEANNOTATION WHERE COALESCE(ZANNOTATIONDELETED,0)=0 AND ZANNOTATIONTYPE=2 \
             ORDER BY ZANNOTATIONCREATIONDATE DESC",
        )?;
        for r in arows {
            let asset = r.get("asset").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let text = r.get("txt").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            let note = r.get("note").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            if text.is_empty() && note.is_empty() {
                continue;
            }
            let uuid = r.get("uuid").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let ts = r.get("cdate").and_then(|v| v.as_f64()).map(apple_cocoa_to_unix).unwrap_or(0);
            let book_title = match title_map.get(&asset) {
                Some(t) => t.clone(),
                None => {
                    let short_id: String = asset.chars().take(6).collect();
                    let synth_title = format!("未下载书目 · {short_id}");
                    title_map.insert(asset.clone(), synth_title.clone());
                    if !shelf_order.contains(&asset) {
                        shelf_order.insert(asset.clone());
                        books.push(ExternalBook {
                            source: SyncSource::AppleBooks,
                            external_id: asset.clone(),
                            title: synth_title.clone(),
                            author: "云端同步笔记（未下载到本机）".into(),
                            progress_pct: 0.0,
                            progress_known: false,
                            local_path: None,
                            packed_epub_path: None,
                            has_drm: false,
                            highlight_count: 0,
                            note_count: 0,
                            last_active: String::new(),
                        });
                    }
                    synth_title
                }
            };
            let kind = if note.is_empty() { "划线" } else { "批注" };
            notes.push(ExternalNote {
                id: format!("ab_{uuid}"),
                source: SyncSource::AppleBooks,
                external_book_id: asset,
                book_title,
                chapter: String::new(),
                text,
                note,
                color_idx: r.get("style").and_then(|v| v.as_u64()).unwrap_or(1) as u8,
                kind_label: kind.into(),
                date_str: ts_to_date_string(ts),
                sort_ts: ts,
            });
        }
    }

    // 统计本机书架书目的划线和批注
    for bk in books.iter_mut().filter(|b| b.progress_known) {
        let mut hl = 0usize;
        let mut nt = 0usize;
        for n in &notes {
            if n.external_book_id == bk.external_id {
                if n.note.is_empty() { hl += 1; } else { nt += 1; }
            }
        }
        bk.highlight_count = hl;
        bk.note_count = nt;
    }
    for bk in books.iter_mut().filter(|b| !b.progress_known) {
        let cnt = notes.iter().filter(|n| n.external_book_id == bk.external_id).count();
        bk.highlight_count = cnt;
        bk.note_count = 0;
    }

    let shelf_books = books.iter().filter(|b| b.progress_known).count();
    let readable_books = books.iter().filter(|b| b.packed_epub_path.is_some()).count();
    let hl_count = notes.iter().filter(|n| n.note.is_empty()).count();
    let note_cnt = notes.iter().filter(|n| !n.note.is_empty()).count();

    let mut store = load_store(data_dir);
    store.books.retain(|b| b.source != SyncSource::AppleBooks);
    store.notes.retain(|n| n.source != SyncSource::AppleBooks);
    store.books.extend(books);
    store.notes.extend(notes);
    store.updated_apple_ts = now_unix_ts();
    store.notes.sort_by(|a, b| b.sort_ts.cmp(&a.sort_ts));
    sort_store_books(&mut store);
    save_store(data_dir, &store)?;

    Ok(AppleSyncReport { shelf_books, readable_books, highlights: hl_count, notes: note_cnt })
}

fn sort_store_books(store: &mut ExternalSyncStore) {
    store.books.sort_by(|a, b| {
        // 可在本机打开的真书排最前，其次按进度已知/最后活跃排序
        let ar = a.packed_epub_path.is_some();
        let br = b.packed_epub_path.is_some();
        br.cmp(&ar)
            .then_with(|| b.progress_known.cmp(&a.progress_known))
            .then_with(|| b.last_active.cmp(&a.last_active))
            .then_with(|| b.highlight_count.cmp(&a.highlight_count))
    });
}

fn fnv1a_hex(s: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

pub fn normalize_title(t: &str) -> String {
    t.to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}

/// 解析微信读书 App「导出/复制笔记」常见文本格式；按内容哈希幂等去重，重复导入不会重复入库。
pub fn import_weread_text_notes(text: &str, store: &mut ExternalSyncStore) -> usize {
    struct Entry {
        chapter: String,
        text: String,
        note: String,
    }
    struct Block {
        title: String,
        author: String,
        entries: Vec<Entry>,
    }

    let mut blocks: Vec<Block> = Vec::new();
    let mut cur_title = String::new();
    let mut cur_author = String::new();
    let mut cur_entries: Vec<Entry> = Vec::new();
    let mut chapter = String::new();

    let flush_block = |blocks: &mut Vec<Block>, title: &mut String, author: &mut String, entries: &mut Vec<Entry>| {
        if !entries.is_empty() {
            blocks.push(Block {
                title: if title.is_empty() { "微信读书导入笔记".into() } else { title.clone() },
                author: std::mem::take(author),
                entries: std::mem::take(entries),
            });
        } else {
            *entries = Vec::new();
        }
        title.clear();
    };

    let mut last_was_quote = false;
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            last_was_quote = false;
            continue;
        }
        if let Some(t) = line.strip_prefix("书名：").or_else(|| line.strip_prefix("书名:")) {
            if !cur_entries.is_empty() {
                flush_block(&mut blocks, &mut cur_title, &mut cur_author, &mut cur_entries);
            }
            cur_title = t.trim().to_string();
            chapter.clear();
            last_was_quote = false;
            continue;
        }
        if let Some(a) = line.strip_prefix("作者：").or_else(|| line.strip_prefix("作者:")) {
            cur_author = a.trim().to_string();
            last_was_quote = false;
            continue;
        }
        if line.starts_with('◆') || line.starts_with("## ") || (line.starts_with('【') && line.ends_with('】')) {
            chapter = line.trim_start_matches('◆').trim_start_matches("## ").trim_matches(|c| c == '【' || c == '】').trim().to_string();
            last_was_quote = false;
            continue;
        }
        if let Some(q) = line.strip_prefix('>').map(str::trim) {
            if !q.is_empty() {
                cur_entries.push(Entry { chapter: chapter.clone(), text: q.to_string(), note: String::new() });
                last_was_quote = true;
            }
            continue;
        }
        if let Some(n) = line.strip_prefix("想法：").or_else(|| line.strip_prefix("想法:")).or_else(|| line.strip_prefix("批注：")) {
            let n = n.trim().to_string();
            if let Some(last) = cur_entries.last_mut() {
                last.note = n;
            } else {
                cur_entries.push(Entry { chapter: chapter.clone(), text: String::new(), note: n });
            }
            last_was_quote = false;
            continue;
        }
        // 微信读书 App 直接复制的纯文本：紧跟 > 引用行之后的不带前缀行作为该划线的批注
        if last_was_quote {
            if let Some(last) = cur_entries.last_mut() {
                last.note = line.to_string();
            }
            last_was_quote = false;
        } else {
            // 非结构行也可能是书名的《》头
            if cur_title.is_empty() && line.starts_with('《') && line.contains('》') {
                if let (Some(s), Some(e)) = (line.find('《'), line.find('》')) {
                    if e > s {
                        cur_title = line[s + 1..e].to_string();
                    }
                }
            }
        }
    }
    flush_block(&mut blocks, &mut cur_title, &mut cur_author, &mut cur_entries);

    let existing_ids: HashSet<String> = store.notes.iter().map(|n| n.id.clone()).collect();
    let mut existing_note_ids = existing_ids;
    let mut added = 0usize;

    for blk in blocks {
        let ext_id = format!("local-{}", fnv1a_hex(&blk.title));
        let mut block_added = 0usize;
        let mut block_notes: Vec<ExternalNote> = Vec::new();
        for (idx, e) in blk.entries.into_iter().enumerate() {
            let key = format!("{}|{}|{}|{}", blk.title, e.chapter, e.text, e.note);
            let id = format!("local_wr_{}", fnv1a_hex(&key));
            if existing_note_ids.contains(&id) {
                continue;
            }
            existing_note_ids.insert(id.clone());
            block_added += 1;
            let has_note = !e.note.is_empty();
            block_notes.push(ExternalNote {
                id,
                source: SyncSource::WeRead,
                external_book_id: ext_id.clone(),
                book_title: blk.title.clone(),
                chapter: e.chapter,
                text: e.text,
                note: e.note,
                color_idx: 2,
                kind_label: if has_note { "批注".into() } else { "划线".into() },
                date_str: ts_to_date_string(now_unix_ts() - idx as i64),
                sort_ts: now_unix_ts(),
            });
        }
        if block_added > 0 {
            added += block_added;
            store.notes.extend(block_notes);
        }
        // 统计该书总笔记数
        let total_for_book = store.notes.iter().filter(|n| n.external_book_id == ext_id).count();
        if let Some(b) = store.books.iter_mut().find(|b| b.external_id == ext_id && b.source == SyncSource::WeRead) {
            b.highlight_count = total_for_book;
        } else if block_added > 0 {
            store.books.push(ExternalBook {
                source: SyncSource::WeRead,
                external_id: ext_id,
                title: blk.title,
                author: if blk.author.is_empty() { "微信读书笔记导入".into() } else { blk.author },
                progress_pct: 0.0,
                progress_known: false,
                local_path: None,
                packed_epub_path: None,
                has_drm: false,
                highlight_count: total_for_book,
                note_count: 0,
                last_active: ts_to_date_string(now_unix_ts()),
            });
        }
    }

    sort_store_books(store);
    store.notes.sort_by(|a, b| b.sort_ts.cmp(&a.sort_ts));
    added
}

#[derive(Debug, Clone)]
pub struct MergedBookGroup {
    pub key: String, // 归一化书名
    pub title: String,
    pub author: String,
    pub sources: Vec<ExternalBook>,
    pub note_count: usize,
    pub has_readable: bool,
}

/// 按归一化书名把苹果图书与微信读书的同名书合并成一组（一边进度 + 两边划线放一起看）。
pub fn build_merged_groups(store: &ExternalSyncStore, source_filter: Option<SyncSource>, query: &str) -> Vec<MergedBookGroup> {
    let q = query.trim().to_lowercase();
    let mut map: BTreeMap<String, MergedBookGroup> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();

    for b in &store.books {
        if let Some(sf) = source_filter {
            if b.source != sf {
                continue;
            }
        }
        let key = normalize_title(&b.title);
        if key.is_empty() {
            continue;
        }
        let title_match = q.is_empty() || b.title.to_lowercase().contains(&q) || b.author.to_lowercase().contains(&q);
        if !map.contains_key(&key) {
            order.push(key.clone());
            map.insert(key.clone(), MergedBookGroup {
                key: key.clone(),
                title: b.title.clone(),
                author: b.author.clone(),
                sources: Vec::new(),
                note_count: 0,
                has_readable: false,
            });
        }
        let g = map.get_mut(&key).unwrap();
        g.sources.push(b.clone());
        g.has_readable = g.has_readable || b.packed_epub_path.is_some();
        if g.author.is_empty() && !b.author.is_empty() {
            g.author = b.author.clone();
        }
        let _ = title_match;
    }

    // 关联笔记计数与搜索命中
    let mut group_note_matches: HashMap<String, usize> = HashMap::new();
    for n in &store.notes {
        if let Some(sf) = source_filter {
            if n.source != sf {
                continue;
            }
        }
        let k = normalize_title(&n.book_title);
        let hit = q.is_empty() || n.text.to_lowercase().contains(&q) || n.note.to_lowercase().contains(&q) || n.book_title.to_lowercase().contains(&q);
        if !hit {
            continue;
        }
        *group_note_matches.entry(k).or_insert(0) += 1;
    }

    let mut out: Vec<(usize, MergedBookGroup)> = Vec::new();
    for k in order {
        if let Some(mut g) = map.remove(&k) {
            let notes_hit = group_note_matches.get(&k).copied().unwrap_or(0);
            let title_hit = q.is_empty() || g.title.to_lowercase().contains(&q) || g.author.to_lowercase().contains(&q);
            if q.is_empty() || title_hit || notes_hit > 0 {
                g.note_count = notes_hit.max(if title_hit {
                    g.sources.iter().map(|s| s.highlight_count + s.note_count).max().unwrap_or(0)
                } else {
                    0
                });
                if q.is_empty() {
                    g.note_count = g.sources.iter().map(|s| s.highlight_count + s.note_count).max().unwrap_or(notes_hit).max(notes_hit);
                }
                out.push((notes_hit, g));
            }
        }
    }

    out.sort_by(|(na, a), (nb, b)| {
        b.has_readable.cmp(&a.has_readable)
            .then_with(|| nb.cmp(na))
            .then_with(|| b.note_count.cmp(&a.note_count))
    });
    out.into_iter().map(|(_, g)| g).collect()
}

pub fn notes_for_group(store: &ExternalSyncStore, group_key: &str, source_filter: Option<SyncSource>, query: &str) -> Vec<ExternalNote> {
    let q = query.trim().to_lowercase();
    let mut out: Vec<ExternalNote> = store
        .notes
        .iter()
        .filter(|n| {
            if let Some(sf) = source_filter {
                if n.source != sf {
                    return false;
                }
            }
            if normalize_title(&n.book_title) != group_key {
                return false;
            }
            if !q.is_empty() {
                return n.text.to_lowercase().contains(&q) || n.note.to_lowercase().contains(&q) || n.book_title.to_lowercase().contains(&q);
            }
            true
        })
        .cloned()
        .collect();
    out.sort_by(|a, b| b.sort_ts.cmp(&a.sort_ts));
    out
}

pub fn export_markdown(store: &ExternalSyncStore, source_filter: Option<SyncSource>, query: &str) -> String {
    let groups = build_merged_groups(store, source_filter, query);
    let mut s = String::from("# 苹果图书 × 微信读书 读书笔记汇总\n\n");
    for g in &groups {
        s.push_str(&format!("## {}\n\n", g.title));
        if !g.author.is_empty() {
            s.push_str(&format!("作者：{}\n\n", g.author));
        }
        for src in &g.sources {
            if src.progress_known {
                s.push_str(&format!("- {}：阅读进度 {:.0}%\n", src.source.label(), src.progress_pct));
            } else {
                s.push_str(&format!("- {}：同步笔记书目\n", src.source.label()));
            }
        }
        s.push('\n');
        let notes = notes_for_group(store, &g.key, source_filter, query);
        for n in &notes {
            s.push_str(&format!("> [{}] {}\n", n.kind_label, n.text.replace('\n', " ")));
            if !n.note.is_empty() {
                s.push_str(&format!("- 批注：{}\n", n.note.replace('\n', " ")));
            }
            if !n.chapter.is_empty() || !n.date_str.is_empty() {
                s.push_str(&format!("- 来源：{} {} {}\n", n.source.label(), n.chapter, n.date_str));
            }
            s.push('\n');
        }
        s.push_str("---\n\n");
    }
    s
}

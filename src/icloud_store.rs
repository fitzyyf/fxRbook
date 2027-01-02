//! iCloud 云盘存储路由与跨设备合并层：
//! - 在启用了 iCloud 同步后，settings.json / library.json / external_sync.json（及可选 Cookie）的读写路径
//!   统一解析到 `~/Library/Mobile Documents/com~apple~CloudDocs/FxRbook`（访达「iCloud 云盘/FxRbook」），由 macOS 自动上传；
//! - 大缓存（语音 MP3、翻译缓存、临时 EPUB 包）留在本地 `data_dir`，不占云盘；
//! - 开启时合并两边数据（配置云端优先、书架书签并集进度取新、笔记按稳定 ID 去重并集），关闭时回迁本机，零丢失；
//! - 记录本进程刚写入的文件签名，供 3 秒外部变更轮询跳过自写回声。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

use crate::external_sync::ExternalSyncStore;
use crate::persist::{LibraryEntry, Settings};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CloudConfig {
    pub enabled: bool,
    #[serde(default)]
    pub sync_cookie: bool,
    #[serde(default)]
    pub cloud_dir: PathBuf,
}

impl Default for CloudConfig {
    fn default() -> Self {
        Self { enabled: false, sync_cookie: false, cloud_dir: default_icloud_root() }
    }
}

pub fn default_icloud_root() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_default();
    PathBuf::from(home).join("Library/Mobile Documents/com~apple~CloudDocs/FxRbook")
}

pub fn local_config_path(data_dir: &Path) -> PathBuf {
    data_dir.join("cloud_storage.json")
}

pub fn load_cloud_config(data_dir: &Path) -> CloudConfig {
    fs::read_to_string(local_config_path(data_dir))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save_cloud_config(data_dir: &Path, cfg: &CloudConfig) -> Result<(), String> {
    fs::create_dir_all(data_dir).map_err(|e| format!("创建本地数据目录失败：{e}"))?;
    let p = local_config_path(data_dir);
    let tmp = p.with_extension("json.tmp");
    let txt = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    fs::write(&tmp, txt).map_err(|e| format!("写入云配置失败：{e}"))?;
    fs::rename(&tmp, &p).map_err(|e| format!("保存云配置失败：{e}"))
}

fn sig_registry() -> &'static Mutex<HashMap<PathBuf, (i64, u64)>> {
    static REG: OnceLock<Mutex<HashMap<PathBuf, (i64, u64)>>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn file_sig(p: &Path) -> Option<(i64, u64)> {
    let md = fs::metadata(p).ok()?;
    let ms = md.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_millis() as i64;
    Some((ms, md.len()))
}

pub fn record_self_write(p: &Path) {
    if let Some(sig) = file_sig(p) {
        if let Ok(mut m) = sig_registry().lock() {
            m.insert(p.to_path_buf(), sig);
        }
    }
}

pub fn is_self_write_sig(p: &Path, sig: (i64, u64)) -> bool {
    sig_registry().lock().ok().and_then(|m| m.get(p).copied()).map(|s| s == sig).unwrap_or(false)
}

fn cloud_dir_from_cfg(data_dir: &Path) -> Option<PathBuf> {
    let cfg = load_cloud_config(data_dir);
    if cfg.enabled && !cfg.cloud_dir.as_os_str().is_empty() {
        if cfg.cloud_dir.is_dir() || fs::create_dir_all(&cfg.cloud_dir).is_ok() {
            return Some(cfg.cloud_dir);
        }
    }
    None
}

/// 核心路径路由：开启 iCloud 时返回云目录，否则返回本地目录（iCloud 目录暂不可用时安全回落本地，绝不崩）。
pub fn resolve_state_dir(data_dir: &Path) -> PathBuf {
    cloud_dir_from_cfg(data_dir).unwrap_or_else(|| data_dir.to_path_buf())
}

pub fn state_file_path(data_dir: &Path, name: &str) -> PathBuf {
    resolve_state_dir(data_dir).join(name)
}

pub fn session_file_path(data_dir: &Path) -> PathBuf {
    let cfg = load_cloud_config(data_dir);
    if cfg.enabled && cfg.sync_cookie {
        if let Some(dir) = cloud_dir_from_cfg(data_dir) {
            return dir.join("weread_session.json");
        }
    }
    data_dir.join("weread_session.json")
}

fn read_json_at<T: for<'de> Deserialize<'de>>(p: &Path) -> Option<T> {
    fs::read_to_string(p).ok().and_then(|s| serde_json::from_str(&s).ok())
}

fn atomic_json<T: Serialize>(p: &Path, v: &T) -> Result<(), String> {
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建目录失败：{e}"))?;
    }
    let tmp = p.with_extension(format!("json.tmp-{}", std::process::id()));
    let data = serde_json::to_vec_pretty(v).map_err(|e| e.to_string())?;
    fs::write(&tmp, data).map_err(|e| format!("写入临时文件失败：{e}"))?;
    fs::rename(&tmp, p).map_err(|e| format!("替换文件失败：{e}"))?;
    record_self_write(p);
    Ok(())
}

pub fn merge_libraries(local: &[LibraryEntry], cloud: &[LibraryEntry]) -> Vec<LibraryEntry> {
    let mut out: Vec<LibraryEntry> = Vec::new();
    for e in local.iter().chain(cloud.iter()) {
        let found = out.iter().position(|x| {
            x.id == e.id || (x.title == e.title && x.format == e.format)
        });
        if let Some(idx) = found {
            let cur = &mut out[idx];
            let mut bm: HashSet<(usize, String)> = cur.bookmarks.iter().map(|b| (b.page, b.label.clone())).collect();
            for b in &e.bookmarks {
                if bm.insert((b.page, b.label.clone())) {
                    cur.bookmarks.push(b.clone());
                }
            }
            cur.bookmarks.sort_by_key(|b| b.page);
            if e.last_opened > cur.last_opened {
                cur.last_opened = e.last_opened;
                cur.last_page = e.last_page;
                cur.last_chapter = e.last_chapter;
                cur.last_block_index = e.last_block_index;
                cur.last_block_offset = e.last_block_offset;
            }
            if cur.total_pages == 0 {
                cur.total_pages = e.total_pages;
            }
            if cur.cover_png.as_ref().map(|p| !p.exists()).unwrap_or(true) && e.cover_png.is_some() {
                cur.cover_png = e.cover_png.clone();
            }
            // 优先保留本机真实存在的文件路径
            if !cur.path.exists() && e.path.exists() {
                cur.path = e.path.clone();
            }
            if cur.added_at == 0 || (e.added_at > 0 && e.added_at < cur.added_at) {
                cur.added_at = e.added_at;
            }
        } else {
            out.push(e.clone());
        }
    }
    out.sort_by(|a, b| b.last_opened.cmp(&a.last_opened));
    out
}

pub fn merge_external_stores(local: &ExternalSyncStore, cloud: &ExternalSyncStore) -> ExternalSyncStore {
    let mut out = ExternalSyncStore {
        updated_apple_ts: local.updated_apple_ts.max(cloud.updated_apple_ts),
        updated_weread_ts: local.updated_weread_ts.max(cloud.updated_weread_ts),
        books: Vec::new(),
        notes: Vec::new(),
    };
    let mut book_keys: HashSet<(u8, String)> = HashSet::new();
    let src_num = |s: crate::external_sync::SyncSource| match s {
        crate::external_sync::SyncSource::AppleBooks => 0u8,
        crate::external_sync::SyncSource::WeRead => 1u8,
    };
    // 本地可读优先，云端补缺
    for b in local.books.iter().chain(cloud.books.iter()) {
        let k = (src_num(b.source), b.external_id.clone());
        if book_keys.contains(&k) {
            if let Some(existing) = out.books.iter_mut().find(|x| (src_num(x.source), x.external_id.clone()) == k) {
                if existing.packed_epub_path.as_ref().map(|p| !Path::new(p).exists()).unwrap_or(true)
                    && b.packed_epub_path.as_ref().map(|p| Path::new(p).exists()).unwrap_or(false)
                {
                    existing.packed_epub_path = b.packed_epub_path.clone();
                    existing.local_path = b.local_path.clone();
                }
            }
            continue;
        }
        book_keys.insert(k);
        out.books.push(b.clone());
    }

    let mut note_ids: HashSet<String> = HashSet::new();
    for n in local.notes.iter().chain(cloud.notes.iter()) {
        if note_ids.insert(n.id.clone()) {
            out.notes.push(n.clone());
        }
    }
    out.notes.sort_by(|a, b| b.sort_ts.cmp(&a.sort_ts));
    out
}

/// 核心开启逻辑（cloud_root 参数化便于测试模拟两台 Mac 共享云目录）
pub fn enable_icloud_sync_with_root(data_dir: &Path, cloud_root: &Path, sync_cookie: bool) -> Result<String, String> {
    if cloud_root.as_os_str().is_empty() {
        return Err("未配置 iCloud 云盘目录".to_string());
    }
    fs::create_dir_all(cloud_root).map_err(|e| format!("无法创建 iCloud 云盘目录（请确认已开启 iCloud Drive）：{e}"))?;
    // 探测可写
    let probe = cloud_root.join(format!(".write_probe_{}", std::process::id()));
    fs::write(&probe, b"ok").and_then(|_| fs::remove_file(&probe)).map_err(|e| format!("iCloud 云盘目录不可写：{e}"))?;

    // 读取本地当前文件（尚未启用，直接读 data_dir）
    let local_s: Settings = read_json_at(&data_dir.join("settings.json")).unwrap_or_default();
    let local_lib: Vec<LibraryEntry> = read_json_at(&data_dir.join("library.json")).unwrap_or_default();
    let local_ext: ExternalSyncStore = read_json_at(&data_dir.join("external_sync.json")).unwrap_or_default();

    // 读取云端已有
    let cloud_s_exist = cloud_root.join("settings.json").is_file();
    let cloud_s: Option<Settings> = read_json_at(&cloud_root.join("settings.json"));
    let cloud_lib: Vec<LibraryEntry> = read_json_at(&cloud_root.join("library.json")).unwrap_or_default();
    let cloud_ext: ExternalSyncStore = read_json_at(&cloud_root.join("external_sync.json")).unwrap_or_default();

    // 规则：配置若云端已有以云端为准；书架与笔记并集合并
    let local_key_for_cred = {
        let k = crate::credentials::load_api_key(data_dir);
        if !k.is_empty() { k } else { local_s.translate.api_key.clone() }
    };
    let settings_out = if cloud_s_exist { cloud_s.unwrap_or(local_s) } else { local_s };
    let mut lib_out = merge_libraries(&local_lib, &cloud_lib);
    crate::tombstones::filter_library_entries(&mut lib_out, &crate::tombstones::load(data_dir));
    let ext_out = merge_external_stores(&local_ext, &cloud_ext);

    let mut cloud_s_clean = settings_out.clone();
    if !local_key_for_cred.trim().is_empty() {
        let _ = crate::credentials::save_api_key(data_dir, &local_key_for_cred);
    }
    cloud_s_clean.translate.api_key.clear();
    atomic_json(&cloud_root.join("settings.json"), &cloud_s_clean)?;
    atomic_json(&cloud_root.join("library.json"), &lib_out)?;
    atomic_json(&cloud_root.join("external_sync.json"), &ext_out)?;

    if sync_cookie {
        let local_cookie = fs::read_to_string(data_dir.join("weread_session.json")).unwrap_or_default();
        let cloud_cookie = fs::read_to_string(cloud_root.join("weread_session.json")).unwrap_or_default();
        let chosen = if !local_cookie.is_empty() { local_cookie } else { cloud_cookie };
        if !chosen.is_empty() {
            let p = cloud_root.join("weread_session.json");
            fs::write(&p, chosen).map_err(|e| format!("同步 Cookie 到 iCloud 失败：{e}"))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&p, fs::Permissions::from_mode(0o600));
            }
            record_self_write(&p);
        }
    }

    save_cloud_config(data_dir, &CloudConfig { enabled: true, sync_cookie, cloud_dir: cloud_root.to_path_buf() })?;
    Ok(format!("已开启 iCloud 云盘同步（{}），配置、书架进度与笔记将在你的 Mac 间自动同步", cloud_root.display()))
}

pub fn enable_icloud_sync(data_dir: &Path, cloud_root_override: Option<&Path>, sync_cookie: bool) -> Result<String, String> {
    let root = cloud_root_override.map(Path::to_path_buf).unwrap_or_else(default_icloud_root);
    enable_icloud_sync_with_root(data_dir, &root, sync_cookie)
}

/// 关闭并把云端最新内容回迁到本地目录，保证配置和笔记不丢
pub fn disable_icloud_sync(data_dir: &Path) -> Result<(), String> {
    let cfg = load_cloud_config(data_dir);
    if !cfg.enabled {
        return Ok(());
    }
    let cur_dir = resolve_state_dir(data_dir);
    for name in ["settings.json", "library.json", "external_sync.json"] {
        let src = cur_dir.join(name);
        if src.exists() {
            fs::create_dir_all(data_dir).map_err(|e| e.to_string())?;
            fs::copy(&src, data_dir.join(name)).map_err(|e| format!("回迁 {name} 到本地失败：{e}"))?;
            record_self_write(&data_dir.join(name));
        }
    }
    if cfg.sync_cookie {
        let s = cur_dir.join("weread_session.json");
        if s.exists() {
            let _ = fs::copy(&s, data_dir.join("weread_session.json"));
            record_self_write(&data_dir.join("weread_session.json"));
        }
    }
    save_cloud_config(data_dir, &CloudConfig { enabled: false, sync_cookie: cfg.sync_cookie, cloud_dir: cfg.cloud_dir })?;
    Ok(())
}

/// 跨设备路径兜底：另一台 Mac 同步来的 path 本机不存在时，按文件名在本机常见位置查找同名文件/EPUB 包。
pub fn resolve_local_book_path(p: &Path, data_dir: &Path) -> PathBuf {
    if p.exists() {
        return p.to_path_buf();
    }
    let Some(fname) = p.file_name() else { return p.to_path_buf() };
    let home = std::env::var("HOME").unwrap_or_default();
    let mut candidates = vec![
        PathBuf::from(&home).join("Library/Mobile Documents/iCloud~com~apple~iBooks/Documents").join(fname),
        PathBuf::from(&home).join("Downloads").join(fname),
        data_dir.join(fname),
        data_dir.join("external_epub_cache").join(fname),
        resolve_state_dir(data_dir).join(fname),
    ];
    // 同目录 cache 下同名 epub
    for c in candidates.drain(..) {
        if c.is_file() {
            return c;
        }
        if c.is_dir() && c.extension().map(|s| s == "epub").unwrap_or(false) {
            if let Ok(Some(packed)) = crate::external_sync::pack_epub_source(&c, &data_dir.join("external_epub_cache"), "cloud_fallback") {
                let pp = PathBuf::from(packed);
                if pp.exists() {
                    return pp;
                }
            }
        }
    }
    p.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_dir(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("fxr_icloud_{name}_{}_{}", std::process::id(), crate::persist::now_secs()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    fn make_entry(title: &str, path: &str, page: usize, opened: u64, bm: &str) -> LibraryEntry {
        LibraryEntry {
            id: format!("id_{title}_{path}"),
            path: PathBuf::from(path),
            title: title.into(),
            author: String::new(),
            format: crate::model::BookFormat::Pdf,
            last_page: page,
            last_chapter: 0,
            last_block_index: 0,
            last_block_offset: 0,
            total_pages: 100,
            bookmarks: vec![crate::persist::Bookmark { page, label: bm.into() }],
            cover_png: None,
            added_at: 100,
            last_opened: opened,
        }
    }

    #[test]
    fn two_macs_share_cloud_config_progress_and_notes_losslessly() {
        let root = tmp_dir("two_macs");
        let cloud = root.join("CloudDocs_FxRbook");
        let mac_a = root.join("mac_a");
        let mac_b = root.join("mac_b");
        fs::create_dir_all(&mac_a).unwrap();
        fs::create_dir_all(&mac_b).unwrap();

        // Mac A 本地已有配置/一本书/一条笔记
        let mut sa = Settings::default();
        sa.font_size = 21.0;
        crate::persist::save_settings(&mac_a, &sa).unwrap();
        crate::persist::save_library(&mac_a, &[make_entry("A 读的书", "/mac_a/book.epub", 5, 1000, "A 的书签")]).unwrap();
        let mut ea = ExternalSyncStore::default();
        ea.notes.push(crate::external_sync::ExternalNote {
            id: "ab_uuid_1".into(), source: crate::external_sync::SyncSource::AppleBooks,
            external_book_id: "b1".into(), book_title: "A 读的书".into(), chapter: String::new(),
            text: "苹果同步划线一".into(), note: String::new(), color_idx: 1, kind_label: "划线".into(),
            date_str: "2026-12-30".into(), sort_ts: 100,
        });
        crate::external_sync::save_store(&mac_a, &ea).unwrap();

        // Mac A 开启 iCloud -> 文件落到云目录，本地路由随之指向云目录
        let msg = enable_icloud_sync_with_root(&mac_a, &cloud, false).unwrap();
        assert!(msg.contains("已开启"));
        assert!(cloud.join("settings.json").exists());
        assert!(cloud.join("library.json").exists());
        assert_eq!(resolve_state_dir(&mac_a), cloud, "开启后状态目录应指向云目录");

        // Mac B 本地也有自己的书和笔记（甚至默认配置不同）
        let mut sb = Settings::default();
        sb.font_size = 16.0;
        crate::persist::save_settings(&mac_b, &sb).unwrap();
        crate::persist::save_library(&mac_b, &[
            make_entry("A 读的书", "/mac_b/另一路径.epub", 20, 2000, "B 的书签"),
            make_entry("B 独有的书", "/mac_b/other.pdf", 3, 1500, "B 独有书签"),
        ]).unwrap();
        let mut eb = ExternalSyncStore::default();
        eb.notes.push(crate::external_sync::ExternalNote {
            id: "ab_uuid_2".into(), source: crate::external_sync::SyncSource::AppleBooks,
            external_book_id: "b2".into(), book_title: "B 书".into(), chapter: String::new(),
            text: "B 电脑上的笔记".into(), note: String::new(), color_idx: 1, kind_label: "划线".into(),
            date_str: "2026-12-31".into(), sort_ts: 200,
        });
        crate::external_sync::save_store(&mac_b, &eb).unwrap();

        // Mac B 开启同一 iCloud 目录
        enable_icloud_sync_with_root(&mac_b, &cloud, false).unwrap();

        // 配置以云端为准（Mac A 的 21.0）
        let got_b_s = crate::persist::load_settings(&mac_b);
        assert!((got_b_s.font_size - 21.0).abs() < 0.01, "Mac B 应拉到云端配置 21.0 而非本地 16.0");

        // 书架合并：同书不重复、书签并集、进度取最新 20 页、B 独有书保留
        let lib = crate::persist::load_library(&mac_b);
        assert_eq!(lib.len(), 2, "同名书跨路径应合并为一本，且保留 B 独有的另一本书：{lib:?}");
        let same_book = lib.iter().find(|e| e.title == "A 读的书").unwrap();
        assert_eq!(same_book.last_page, 20);
        assert_eq!(same_book.bookmarks.len(), 2, "两台 Mac 的书签应取并集不丢");

        // 笔记并集：两台 Mac 的笔记都在且不重复
        let st = crate::external_sync::load_store(&mac_b);
        assert_eq!(st.notes.len(), 2, "两台 Mac 的苹果划线 UUID 不同应并存为两条");

        // 关闭后回迁本地：断开后改本地文件不影响云目录，但回迁数据完整
        disable_icloud_sync(&mac_b).unwrap();
        assert_eq!(resolve_state_dir(&mac_b), mac_b);
        let local_after = crate::persist::load_library(&mac_b);
        assert_eq!(local_after.len(), 2);
        assert_eq!(crate::external_sync::load_store(&mac_b).notes.len(), 2);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn self_write_signature_skips_echo() {
        let root = tmp_dir("self_sig");
        let p = root.join("settings.json");
        crate::persist::atomic_write_json(&p, &serde_json::json!({"a": 1})).unwrap();
        let s1 = file_sig(&p).unwrap();
        assert!(is_self_write_sig(&p, s1), "atomic_write_json 应记录自写签名");
        std::thread::sleep(std::time::Duration::from_millis(5));
        fs::write(&p, b"{\"a\":2}").unwrap();
        let s2 = file_sig(&p).unwrap();
        assert!(!is_self_write_sig(&p, s2), "外部改写后签名变化不应再被判为自写");
        let _ = fs::remove_dir_all(&root);
    }
}

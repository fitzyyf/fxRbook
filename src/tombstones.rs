//! 跨设备删除墓碑（tombstones）：记录已删除的外部笔记与书签，合并时过滤防止删除后又「复活」。
//! 存于 state_file_path(data_dir, "sync_tombstones.json")：未开 iCloud 时在本机，开启 iCloud 后随云盘同步；
//! 保存前与盘上已有记录求并集再原子写，避免两个进程互相覆盖掉对方的删除记录。重新添加书签会清除对应墓碑。

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::external_sync::ExternalSyncStore;
use crate::persist::LibraryEntry;

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncTombstones {
    #[serde(default)]
    pub removed_notes: Vec<String>,
    #[serde(default)]
    pub removed_bookmarks: Vec<String>,
    #[serde(default)]
    pub removed_library: Vec<String>,
}

fn tomb_path(data_dir: &Path) -> PathBuf {
    crate::icloud_store::state_file_path(data_dir, "sync_tombstones.json")
}

pub fn load(data_dir: &Path) -> SyncTombstones {
    std::fs::read_to_string(tomb_path(data_dir))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save(data_dir: &Path, t: &SyncTombstones) -> Result<(), String> {
    let existing = load(data_dir);
    let mut merged = t.clone();
    for id in existing.removed_notes {
        if !merged.removed_notes.contains(&id) {
            merged.removed_notes.push(id);
        }
    }
    for id in existing.removed_bookmarks {
        if !merged.removed_bookmarks.contains(&id) {
            merged.removed_bookmarks.push(id);
        }
    }
    for id in existing.removed_library {
        if !merged.removed_library.contains(&id) {
            merged.removed_library.push(id);
        }
    }
    cap_vec(&mut merged.removed_library);
    // 显式清除的书签墓碑不被并集复活：save 只用于新增墓碑；清除走 clear_bookmark_deleted 直接写
    cap_vec(&mut merged.removed_notes);
    cap_vec(&mut merged.removed_bookmarks);
    write_atomic(data_dir, &merged)
}

fn write_atomic(data_dir: &Path, t: &SyncTombstones) -> Result<(), String> {
    let p = tomb_path(data_dir);
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建墓碑目录失败：{e}"))?;
    }
    let body = serde_json::to_vec_pretty(t).map_err(|e| format!("序列化墓碑失败：{e}"))?;
    let tmp = data_dir.join(format!(".sync_tombstones.tmp.{}", std::process::id()));
    std::fs::write(&tmp, &body).map_err(|e| format!("写墓碑临时文件失败：{e}"))?;
    std::fs::rename(&tmp, &p).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("替换墓碑文件失败：{e}")
    })?;
    crate::icloud_store::record_self_write(&p);
    Ok(())
}

fn cap_vec(v: &mut Vec<String>) {
    let mut seen = HashSet::new();
    v.retain(|x| !x.is_empty() && seen.insert(x.clone()));
    if v.len() > 5000 {
        let keep_from = v.len() - 5000;
        v.drain(0..keep_from);
    }
}

fn bm_key(entry_id: &str, page: usize) -> String {
    format!("{entry_id}:{page}")
}

pub fn record_note_deleted(data_dir: &Path, note_id: &str) -> Result<(), String> {
    if note_id.is_empty() { return Ok(()); }
    let mut t = load(data_dir);
    if !t.removed_notes.contains(&note_id.to_string()) {
        t.removed_notes.push(note_id.to_string());
    }
    cap_vec(&mut t.removed_notes);
    save(data_dir, &t)
}

pub fn record_bookmark_deleted(data_dir: &Path, entry_id: &str, page: usize) -> Result<(), String> {
    let key = bm_key(entry_id, page);
    let mut t = load(data_dir);
    if !t.removed_bookmarks.contains(&key) {
        t.removed_bookmarks.push(key);
    }
    cap_vec(&mut t.removed_bookmarks);
    save(data_dir, &t)
}

/// 用户重新添加书签：从墓碑移除（不走并集，保证用户明确恢复生效）
pub fn clear_bookmark_deleted(data_dir: &Path, entry_id: &str, page: usize) -> Result<(), String> {
    let key = bm_key(entry_id, page);
    let mut t = load(data_dir);
    t.removed_bookmarks.retain(|x| x != &key);
    write_atomic(data_dir, &t)
}

pub fn record_library_deleted(data_dir: &Path, entry_id: &str) -> Result<(), String> {
    if entry_id.is_empty() { return Ok(()); }
    let mut t = load(data_dir);
    if !t.removed_library.contains(&entry_id.to_string()) {
        t.removed_library.push(entry_id.to_string());
    }
    cap_vec(&mut t.removed_library);
    save(data_dir, &t)
}

/// 用户重新导入或撤销移除同一本书：清除对应书架删除墓碑
pub fn clear_library_deleted(data_dir: &Path, entry_id: &str) -> Result<(), String> {
    let mut t = load(data_dir);
    t.removed_library.retain(|x| x != entry_id);
    write_atomic(data_dir, &t)
}

pub fn filter_library_entries(entries: &mut Vec<LibraryEntry>, t: &SyncTombstones) {
    if t.removed_library.is_empty() { return; }
    let set: HashSet<&str> = t.removed_library.iter().map(String::as_str).collect();
    entries.retain(|e| !set.contains(e.id.as_str()));
}

pub fn filter_library_bookmarks(entries: &mut [LibraryEntry], t: &SyncTombstones) {
    if t.removed_bookmarks.is_empty() { return; }
    let set: HashSet<&str> = t.removed_bookmarks.iter().map(String::as_str).collect();
    for e in entries.iter_mut() {
        e.bookmarks.retain(|b| !set.contains(bm_key(&e.id, b.page).as_str()));
    }
}

pub fn filter_external_notes(store: &mut ExternalSyncStore, t: &SyncTombstones) {
    if t.removed_notes.is_empty() { return; }
    let set: HashSet<&str> = t.removed_notes.iter().map(String::as_str).collect();
    store.notes.retain(|n| !set.contains(n.id.as_str()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn note_tombstone_survives_union_and_prevents_resurrection() {
        let d = std::env::temp_dir().join(format!("fxr_tomb_note_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();

        record_note_deleted(&d, "n1").unwrap();
        record_note_deleted(&d, "n2").unwrap();
        let t = load(&d);
        assert!(t.removed_notes.contains(&"n1".to_string()) && t.removed_notes.contains(&"n2".to_string()));

        let mut store = ExternalSyncStore::default();
        for id in ["n1", "n2", "keep3"] {
            store.notes.push(crate::external_sync::ExternalNote {
                id: id.to_string(), source: crate::external_sync::SyncSource::AppleBooks,
                external_book_id: "b".into(), book_title: "测试书".into(), chapter: "".into(),
                text: "划线".into(), note: "".into(), color_idx: 1, kind_label: "划线".into(), date_str: "".into(), sort_ts: 1,
            });
        }
        filter_external_notes(&mut store, &t);
        assert_eq!(store.notes.len(), 1);
        assert_eq!(store.notes[0].id, "keep3");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn bookmark_tombstone_cleared_on_readd() {
        let d = std::env::temp_dir().join(format!("fxr_tomb_bm_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();

        record_bookmark_deleted(&d, "bookA", 5).unwrap();
        assert!(load(&d).removed_bookmarks.contains(&"bookA:5".to_string()));
        clear_bookmark_deleted(&d, "bookA", 5).unwrap();
        assert!(!load(&d).removed_bookmarks.contains(&"bookA:5".to_string()));
        let _ = std::fs::remove_dir_all(&d);
    }
}

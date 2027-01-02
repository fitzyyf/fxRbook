//! 书架书籍删除与恢复（仅从书架移除保留原文件 12 秒可撤销；移入废纸篓走 macOS 原生回收可还原；删除墓碑防 iCloud 复活）。

use std::path::Path;
use std::time::{Duration, Instant};

use crate::state::ReaderApp;

#[cfg(target_os = "macos")]
mod trash_ffi {
    pub type FSRefBuf = [u8; 80];
    #[link(name = "CoreServices", kind = "framework")]
    unsafe extern "C" {
        pub fn FSPathMakeRef(path: *const std::ffi::c_char, ref_out: *mut FSRefBuf, is_dir: *mut u8) -> i32;
        pub fn FSMoveObjectToTrashSync(source: *const FSRefBuf, target: *const FSRefBuf, flags: u32) -> i32;
    }
}

/// 将本机磁盘文件移入 macOS 系统废纸篓（同步返回、不弹 Finder 自动化权限框、可在系统废纸篓还原）。
#[cfg(target_os = "macos")]
pub fn move_file_to_system_trash(path: &Path) -> Result<(), String> {
    use std::ffi::CString;
    let cs = CString::new(path.to_string_lossy().as_bytes()).map_err(|_| "文件路径包含非法字符".to_string())?;
    unsafe {
        let mut fref = [0u8; 80];
        let mut is_dir = 0u8;
        let s1 = trash_ffi::FSPathMakeRef(cs.as_ptr(), &mut fref, &mut is_dir);
        if s1 != 0 {
            return Err(format!("定位原书文件失败（状态码 {s1}）"));
        }
        let s2 = trash_ffi::FSMoveObjectToTrashSync(&fref, std::ptr::null(), 0);
        if s2 != 0 {
            return Err(format!("移入废纸篓失败（系统状态码 {s2}），文件未被删除"));
        }
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
pub fn move_file_to_system_trash(path: &Path) -> Result<(), String> {
    let trash_dir = std::env::var("HOME").map(|h| Path::new(&h).join(".local/share/Trash/files")).unwrap_or_else(|_| Path::new("/tmp").to_path_buf());
    let _ = std::fs::create_dir_all(&trash_dir);
    let dst = trash_dir.join(path.file_name().unwrap_or_default());
    std::fs::rename(path, dst).map_err(|e| format!("移入回收站失败：{e}"))
}

impl ReaderApp {
    pub fn can_undo_remove_book(&self) -> bool {
        if self.last_removed_book_entry.is_none() {
            return false;
        }
        match self.last_removed_book_at {
            Some(t) => t.elapsed() < Duration::from_secs(12),
            None => false,
        }
    }

    pub fn removed_book_title_hint(&self) -> String {
        self.last_removed_book_entry.as_ref().map(|e| e.title.clone()).unwrap_or_default()
    }

    /// 仅从书架移除（绝不删除磁盘原书文件），记录删除墓碑并支持 12 秒撤销。
    pub fn remove_book_from_shelf(&mut self, entry_id: &str) -> bool {
        let Some(pos) = self.library.iter().position(|e| e.id == entry_id) else {
            return false;
        };
        let removed = self.library.remove(pos);
        let title = removed.title.clone();
        self.finish_removing_entry(entry_id, &removed.path);
        self.last_removed_book_entry = Some(removed);
        self.last_removed_book_index = pos;
        self.last_removed_book_at = Some(Instant::now());
        self.toast(&format!("已将《{title}》移出书架（原文件保留，可点撤销恢复）"));
        true
    }

    fn finish_removing_entry(&mut self, entry_id: &str, path: &Path) {
        self.library.retain(|e| e.id != entry_id);
        if self.book.as_ref().map(|b| b.path == path).unwrap_or(false) {
            self.stop_reading();
            self.book = None;
            self.current_snap = None;
        }
        let _ = crate::tombstones::record_library_deleted(&self.data_dir, entry_id);
        self.save_library_now();
        self.shelf_covers.remove(entry_id);
    }

    /// 撤销最近一次仅从书架移除：恢复条目并清除墓碑。
    pub fn undo_remove_book(&mut self) -> bool {
        if !self.can_undo_remove_book() {
            self.last_removed_book_entry = None;
            return false;
        }
        let Some(entry) = self.last_removed_book_entry.take() else {
            return false;
        };
        let _ = crate::tombstones::clear_library_deleted(&self.data_dir, &entry.id);
        if !self.library.iter().any(|e| e.id == entry.id) {
            let idx = self.last_removed_book_index.min(self.library.len());
            self.library.insert(idx, entry.clone());
            self.save_library_now();
        }
        self.last_removed_book_at = None;
        self.toast(&format!("已恢复《{}》到书架", entry.title));
        true
    }

    /// 把磁盘原书文件移入系统废纸篓（可还原），并从书架移除。若原文件不在本机（如另一台 Mac 同步来的路径），仅移出书架并明确提示。
    pub fn move_book_to_trash_and_remove(&mut self, entry_id: &str) -> Result<(), String> {
        let Some(entry) = self.library.iter().find(|e| e.id == entry_id).cloned() else {
            return Err("书架中未找到这本书".to_string());
        };
        let file_here = entry.path.exists();
        if file_here {
            move_file_to_system_trash(&entry.path)?;
        }
        self.finish_removing_entry(entry_id, &entry.path);
        if self.last_removed_book_entry.as_ref().map(|e| e.id.as_str()) == Some(entry.id.as_str()) {
            self.last_removed_book_entry = None;
            self.last_removed_book_at = None;
        }
        if file_here {
            self.toast(&format!("《{}》已移入废纸篓（可在系统废纸篓还原）", entry.title));
        } else {
            self.toast(&format!("《{}》已移出书架（原文件不在本机，未动其它文件）", entry.title));
        }
        Ok(())
    }
}

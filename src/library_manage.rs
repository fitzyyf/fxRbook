//! 书架书籍删除与恢复（防误删：默认仅移出书架保留原文件，12 秒可撤销；删除墓碑防 iCloud 同步复活）。

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::state::ReaderApp;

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

    /// 从书架移除一本书（绝不删除磁盘上的原书文件），记入 iCloud 删除墓碑防止同步复活，12 秒内可撤销。
    pub fn remove_book_from_shelf(&mut self, entry_id: &str) -> bool {
        let Some(pos) = self.library.iter().position(|e| e.id == entry_id) else {
            return false;
        };
        let removed = self.library.remove(pos);
        let title = removed.title.clone();

        // 若正打开这本书，停止朗读并关闭到书架（书架页调用时已回书架）
        if self.book.as_ref().map(|b| b.path == removed.path || b.title == removed.title && self.book_title_id() == Some(entry_id.to_string())).unwrap_or(false) {
            self.stop_reading();
            self.book = None;
            self.current_snap = None;
        }

        let _ = crate::tombstones::record_library_deleted(&self.data_dir, entry_id);
        self.save_library_now();
        self.shelf_covers.remove(entry_id);

        self.last_removed_book_entry = Some(removed);
        self.last_removed_book_index = pos;
        self.last_removed_book_at = Some(Instant::now());
        self.toast(&format!("已从书架移除《{title}》（原文件保留，可点撤销恢复）"));
        true
    }

    fn book_title_id(&self) -> Option<String> {
        let p = self.book.as_ref()?.path.clone();
        self.library.iter().find(|e| e.path == p).map(|e| e.id.clone())
    }

    /// 撤销最近一次书架移除：恢复条目并清除墓碑。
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

    /// 将磁盘原书文件移入 macOS 废纸篓（系统回收站可还原），成功后从书架移除并记录墓碑。
    pub fn move_book_to_trash_and_remove(&mut self, entry_id: &str) -> Result<(), String> {
        let Some(entry) = self.library.iter().find(|e| e.id == entry_id).cloned() else {
            return Err("书架中未找到这本书".to_string());
        };
        if entry.path.exists() {
            let escaped = entry.path.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\"");
            let script = format!("tell application \"Finder\" to delete (POSIX file \"{escaped}\")");
            run_command_with_timeout("osascript", &["-e", &script], Duration::from_secs(12))?;
        }
        if self.book.as_ref().map(|b| b.path == entry.path).unwrap_or(false) {
            self.stop_reading();
            self.book = None;
            self.current_snap = None;
        }
        self.library.retain(|e| e.id != entry_id);
        let _ = crate::tombstones::record_library_deleted(&self.data_dir, entry_id);
        self.save_library_now();
        self.shelf_covers.remove(entry_id);
        self.last_removed_book_entry = None;
        self.last_removed_book_at = None;
        self.toast(&format!("已将《{}》移入系统废纸篓（可在废纸篓还原）", entry.title));
        Ok(())
    }
}

/// 带超时的外部子进程执行（超时强杀并回收，绝不裸 wait 卡死）。
fn run_command_with_timeout(program: &str, args: &[&str], timeout: Duration) -> Result<(), String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("启动系统废纸篓操作失败：{e}"))?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(st)) => {
                if st.success() {
                    return Ok(());
                }
                return Err(format!("移入废纸篓失败（系统返回 {}），原文件未删除", st.code().unwrap_or(-1)));
            }
            Ok(None) => {
                if start.elapsed() > timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("移入废纸篓超时，已中止操作（原文件未删除）".to_string());
                }
                std::thread::sleep(Duration::from_millis(80));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("检查废纸篓操作状态失败：{e}"));
            }
        }
    }
}

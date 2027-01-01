//! iCloud 云盘同步的 UI 侧开关、状态刷新与后台外部变更热加载轮询。

use std::time::{Duration, Instant};

use crate::icloud_store;
use crate::persist::{load_library, load_settings};
use crate::state::ReaderApp;

impl ReaderApp {
    pub fn cloud_sync_root_label(&self) -> String {
        self.icloud_cfg.cloud_dir.to_string_lossy().to_string()
    }

    fn apply_loaded_settings_preserving_layout(&mut self) {
        let keep_fs = self.settings.font_size;
        let keep_lh = self.settings.line_height_ratio;
        let mut s = load_settings(&self.data_dir);
        if self.book.is_some() {
            // 阅读中不因另一台设备改了字号而重排当前书页，其他配置（主题/语音/翻译）即时生效
            s.font_size = keep_fs;
            s.line_height_ratio = keep_lh;
        }
        self.settings = s;
    }

    fn seed_icloud_watch_sigs(&mut self) {
        self.icloud_watch_sigs.clear();
        let dir = icloud_store::resolve_state_dir(&self.data_dir);
        for name in ["settings.json", "library.json", "external_sync.json"] {
            if let Some(sig) = icloud_store::file_sig(&dir.join(name)) {
                self.icloud_watch_sigs.insert(name.to_string(), sig);
            }
        }
    }

    pub fn enable_icloud_from_ui(&mut self) {
        let sync_cookie = self.icloud_cfg.sync_cookie;
        match icloud_store::enable_icloud_sync(&self.data_dir, self.icloud_root_override.as_deref(), sync_cookie) {
            Ok(_msg) => {
                self.icloud_cfg = icloud_store::load_cloud_config(&self.data_dir);
                self.apply_loaded_settings_preserving_layout();
                self.library = load_library(&self.data_dir);
                self.ext_store = crate::external_sync::load_store(&self.data_dir);
                self.weread_cookie_cached = crate::weread_api::load_cookie(&self.data_dir);
                self.seed_icloud_watch_sigs();
                self.icloud_last_poll = Instant::now();
                let m = "已开启 iCloud 云同步：配置、书架进度与笔记将在你的 Mac 间同步";
                self.ext_sync_status = m.into();
                self.toast(m);
            }
            Err(e) => {
                self.ext_sync_status = e.clone();
                self.toast(&e);
            }
        }
    }

    pub fn disable_icloud_from_ui(&mut self) {
        match icloud_store::disable_icloud_sync(&self.data_dir) {
            Ok(()) => {
                self.icloud_cfg = icloud_store::load_cloud_config(&self.data_dir);
                self.apply_loaded_settings_preserving_layout();
                self.library = load_library(&self.data_dir);
                self.ext_store = crate::external_sync::load_store(&self.data_dir);
                self.weread_cookie_cached = crate::weread_api::load_cookie(&self.data_dir);
                let m = "已关闭 iCloud 同步，云端最新数据已完整回迁到本机";
                self.ext_sync_status = m.into();
                self.toast(m);
            }
            Err(e) => {
                self.ext_sync_status = e.clone();
                self.toast(&e);
            }
        }
    }

    pub fn toggle_icloud_cookie_pref(&mut self) {
        let next = !self.icloud_cfg.sync_cookie;
        if self.icloud_cfg.enabled {
            let dir = icloud_store::resolve_state_dir(&self.data_dir);
            if next {
                // 开 Cookie 云同步：把本地 Cookie 写进云目录
                let local = crate::weread_api::load_cookie(&self.data_dir);
                self.icloud_cfg.sync_cookie = true;
                if !local.is_empty() {
                    self.icloud_cfg.cloud_dir = dir.clone();
                }
            } else {
                // 关闭 Cookie 云同步：把云上的 Cookie 取回本地保存后从云端抹除
                let cpath = dir.join("weread_session.json");
                if let Ok(txt) = std::fs::read_to_string(&cpath) {
                    let lp = self.data_dir.join("weread_session.json");
                    let _ = std::fs::write(&lp, txt);
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        let _ = std::fs::set_permissions(&lp, std::fs::Permissions::from_mode(0o600));
                    }
                    icloud_store::record_self_write(&lp);
                }
                let _ = std::fs::remove_file(&cpath);
            }
            self.icloud_cfg.sync_cookie = next;
            let _ = icloud_store::save_cloud_config(&self.data_dir, &self.icloud_cfg);
            // 让 Cookie 写入/路由立刻生效
            let cookie_now = crate::weread_api::load_cookie(&self.data_dir);
            let _ = crate::weread_api::save_cookie(&self.data_dir, &cookie_now);
            self.icloud_cfg = icloud_store::load_cloud_config(&self.data_dir);
        } else {
            self.icloud_cfg.sync_cookie = next;
            let _ = icloud_store::save_cloud_config(&self.data_dir, &self.icloud_cfg);
        }
        self.toast(if next { "已开启同步微信读书 Cookie 到个人 iCloud 目录" } else { "已关闭 Cookie 云同步，登录态仅保留在本机" });
    }

    pub fn poll_icloud_changes(&mut self) {
        if self.icloud_last_poll.elapsed() < Duration::from_secs(3) {
            return;
        }
        self.icloud_last_poll = Instant::now();
        if !self.icloud_cfg.enabled {
            return;
        }
        let dir = icloud_store::resolve_state_dir(&self.data_dir);
        for name in ["settings.json", "library.json", "external_sync.json"] {
            let p = dir.join(name);
            let Some(sig) = icloud_store::file_sig(&p) else { continue };
            if self.icloud_watch_sigs.get(name) == Some(&sig) {
                continue;
            }
            self.icloud_watch_sigs.insert(name.to_string(), sig);
            if icloud_store::is_self_write_sig(&p, sig) {
                continue;
            }
            // 外部（iCloud 或另一台 Mac）写入了新内容
            match name {
                "external_sync.json" => {
                    if !self.ext_sync_busy {
                        self.ext_store = crate::external_sync::load_store(&self.data_dir);
                        if self.sync_page_open {
                            self.toast("已从 iCloud 同步另一台设备的笔记更新");
                        }
                    }
                }
                "library.json" => {
                    if self.book.is_none() {
                        self.library = load_library(&self.data_dir);
                        if !self.sync_page_open {
                            self.toast("书架进度已从 iCloud 更新");
                        }
                    }
                }
                "settings.json" => {
                    if !self.text_input_focused {
                        self.apply_loaded_settings_preserving_layout();
                    }
                }
                _ => {}
            }
        }
    }
}

//! 同步页的后台工作线程与 ReaderApp 控制方法：
//! 所有 SQLite 读取、目录打包、微信联网/长轮询均在后台执行，通过 mpsc 把最新 store 与状态推回主线程。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};

use crate::external_sync::{
    import_weread_text_notes, load_store, save_store, sync_apple_books, ExternalSyncStore,
};
use crate::weread_api::{
    clear_cookie, load_cookie, poll_qr_until_login, save_cookie, start_qr_session, sync_weread_online,
    QrSession,
};
use crate::state::ReaderApp;

pub enum ExtCommand {
    SyncApple,
    SyncWeRead { cookie: String },
    StartQrLogin,
    ImportNotesFile { path: PathBuf },
}

#[derive(Debug)]
pub enum ExtEvent {
    StoreUpdated { store: ExternalSyncStore, message: String },
    Failed { message: String, clear_qr: bool },
    BusyText(String),
    QrReady { qr: QrSession, status: String },
    QrStatus(String),
    QrCleared,
}

fn run_worker(cmd_rx: mpsc::Receiver<ExtCommand>, ev_tx: mpsc::Sender<ExtEvent>, data_dir: PathBuf, qr_cancel: Arc<AtomicBool>) {
    while let Ok(cmd) = cmd_rx.recv() {
        match cmd {
            ExtCommand::SyncApple => {
                let _ = ev_tx.send(ExtEvent::BusyText("正在读取苹果图书书架与划线…".into()));
                match sync_apple_books(&data_dir) {
                    Ok(r) => {
                        let store = load_store(&data_dir);
                        let msg = format!("苹果同步完成：{} 本可读 · {} 条笔记", r.readable_books, r.highlights + r.notes);
                        let _ = ev_tx.send(ExtEvent::StoreUpdated { store, message: msg });
                    }
                    Err(e) => {
                        let _ = ev_tx.send(ExtEvent::Failed { message: format!("苹果图书同步失败：{e}"), clear_qr: false });
                    }
                }
            }
            ExtCommand::SyncWeRead { cookie } => {
                let cookie = cookie.trim().to_string();
                if !cookie.is_empty() {
                    let _ = save_cookie(&data_dir, &cookie);
                }
                let use_cookie = if cookie.is_empty() { load_cookie(&data_dir) } else { cookie };
                let mut store = load_store(&data_dir);
                let ev_p = ev_tx.clone();
                let r = sync_weread_online(&use_cookie, &mut store, &|s| {
                    let _ = ev_p.send(ExtEvent::BusyText(s.to_string()));
                });
                match r {
                    Ok(rep) => {
                        let _ = save_store(&data_dir, &store);
                        let msg = format!("微信读书已同步：书架 {} 本，划线 {} 条，批注/想法 {} 条", rep.books, rep.bookmarks, rep.notes);
                        let _ = ev_tx.send(ExtEvent::StoreUpdated { store, message: msg });
                    }
                    Err(e) => {
                        let _ = ev_tx.send(ExtEvent::Failed { message: e, clear_qr: false });
                    }
                }
            }
            ExtCommand::StartQrLogin => {
                qr_cancel.store(false, Ordering::Relaxed);
                let _ = ev_tx.send(ExtEvent::BusyText("正在获取微信登录二维码…".into()));
                match start_qr_session(&data_dir) {
                    Ok(qr) => {
                        let _ = ev_tx.send(ExtEvent::QrReady { qr: qr.clone(), status: "请用微信扫码并在手机上确认".into() });
                        let ev_s = ev_tx.clone();
                        let login = poll_qr_until_login(&qr, &qr_cancel, 180, &|s| {
                            let _ = ev_s.send(ExtEvent::QrStatus(s.to_string()));
                        });
                        let _ = ev_tx.send(ExtEvent::QrCleared);
                        match login {
                            Ok(cookie) => {
                                let _ = save_cookie(&data_dir, &cookie);
                                let mut store = load_store(&data_dir);
                                let ev_p = ev_tx.clone();
                                let r = sync_weread_online(&cookie, &mut store, &|s| {
                                    let _ = ev_p.send(ExtEvent::BusyText(s.to_string()));
                                });
                                match r {
                                    Ok(rep) => {
                                        let _ = save_store(&data_dir, &store);
                                        let msg = format!("微信读书扫码登录成功：书架 {} 本，划线 {} 条，批注 {} 条", rep.books, rep.bookmarks, rep.notes);
                                        let _ = ev_tx.send(ExtEvent::StoreUpdated { store, message: msg });
                                    }
                                    Err(e) => {
                                        let _ = ev_tx.send(ExtEvent::Failed { message: format!("扫码成功但拉取失败：{e}"), clear_qr: true });
                                    }
                                }
                            }
                            Err(e) => {
                                let cancelled = e.contains("取消");
                                let _ = ev_tx.send(ExtEvent::Failed { message: if cancelled { "已取消扫码".into() } else { e }, clear_qr: true });
                            }
                        }
                    }
                    Err(e) => {
                        let _ = ev_tx.send(ExtEvent::Failed { message: e, clear_qr: true });
                    }
                }
            }
            ExtCommand::ImportNotesFile { path } => {
                let _ = ev_tx.send(ExtEvent::BusyText("正在解析微信读书笔记文件…".into()));
                match std::fs::read_to_string(&path) {
                    Ok(txt) => {
                        let mut store = load_store(&data_dir);
                        let added = import_weread_text_notes(&txt, &mut store);
                        if let Err(e) = save_store(&data_dir, &store) {
                            let _ = ev_tx.send(ExtEvent::Failed { message: e, clear_qr: false });
                        } else {
                            let msg = format!("微信笔记导入完成：新增 {} 条笔记（已自动去重）", added);
                            let _ = ev_tx.send(ExtEvent::StoreUpdated { store, message: msg });
                        }
                    }
                    Err(e) => {
                        let _ = ev_tx.send(ExtEvent::Failed { message: format!("读取笔记文件失败：{e}"), clear_qr: false });
                    }
                }
            }
        }
    }
}

impl ReaderApp {
    pub fn open_sync_page(&mut self) {
        self.stop_reading();
        self.book = None;
        self.sync_page_open = true;
        self.settings_page_open = false;
        self.ext_store = load_store(&self.data_dir);
        self.icloud_cfg = crate::icloud_store::load_cloud_config(&self.data_dir);
        self.weread_cookie_cached = load_cookie(&self.data_dir);
        // 首次打开且从未同步过苹果图书时自动同步一次本机数据
        if self.ext_store.updated_apple_ts == 0 && !self.ext_sync_busy {
            self.start_apple_sync();
        }
    }

    fn ensure_ext_worker(&mut self) {
        if self.ext_cmd_tx.is_some() {
            return;
        }
        let (ctx, crx) = mpsc::channel::<ExtCommand>();
        let (etx, erx) = mpsc::channel::<ExtEvent>();
        let cancel = Arc::new(AtomicBool::new(false));
        let data_dir = self.data_dir.clone();
        let cancel_w = cancel.clone();
        let _ = std::thread::Builder::new().name("fxr-external-sync".into()).spawn(move || {
            run_worker(crx, etx, data_dir, cancel_w);
        });
        self.ext_cmd_tx = Some(ctx);
        self.ext_event_rx = Some(erx);
        self.ext_qr_cancel = Some(cancel);
    }

    pub fn start_apple_sync(&mut self) {
        self.ensure_ext_worker();
        self.ext_sync_busy = true;
        self.ext_sync_status = "正在同步苹果图书…".into();
        if let Some(tx) = &self.ext_cmd_tx {
            let _ = tx.send(ExtCommand::SyncApple);
        }
    }

    pub fn start_weread_cookie_sync(&mut self, cookie_override: Option<String>) {
        self.ensure_ext_worker();
        self.ext_sync_busy = true;
        self.ext_sync_status = "正在连接微信读书…".into();
        if let Some(tx) = &self.ext_cmd_tx {
            let _ = tx.send(ExtCommand::SyncWeRead { cookie: cookie_override.unwrap_or_default() });
        }
    }

    pub fn start_weread_qr_login(&mut self) {
        self.ensure_ext_worker();
        self.ext_qr_cancelled(false);
        self.ext_sync_busy = true;
        self.ext_sync_status = "准备微信扫码…".into();
        if let Some(tx) = &self.ext_cmd_tx {
            let _ = tx.send(ExtCommand::StartQrLogin);
        }
    }

    fn ext_qr_cancelled(&mut self, val: bool) {
        if let Some(c) = &self.ext_qr_cancel {
            c.store(val, Ordering::Relaxed);
        }
    }

    pub fn cancel_weread_qr(&mut self) {
        self.ext_qr_cancelled(true);
        self.ext_qr_status = "正在取消…".into();
    }

    pub fn clear_weread_login(&mut self) {
        clear_cookie(&self.data_dir);
        self.weread_cookie_cached.clear();
        self.ext_cookie_buf.clear();
        self.toast("已清除本机微信读书登录 Cookie（已同步的笔记保留）");
    }

    pub fn start_import_weread_notes(&mut self, path: PathBuf) {
        self.ensure_ext_worker();
        self.ext_sync_busy = true;
        self.ext_sync_status = "导入微信读书笔记中…".into();
        if let Some(tx) = &self.ext_cmd_tx {
            let _ = tx.send(ExtCommand::ImportNotesFile { path });
        }
    }

    pub fn export_combined_notes_to_path(&self, target: &std::path::Path) -> Result<(), String> {
        let sf = self.ext_source_filter_opt();
        let md = crate::external_sync::export_markdown(&self.ext_store, sf, &self.ext_query);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建导出目录失败：{e}"))?;
        }
        std::fs::write(target, md).map_err(|e| format!("写入导出文件失败：{e}"))
    }

    pub fn export_combined_notes_markdown(&mut self) {
        let home = std::env::var("HOME").unwrap_or_else(|_| self.data_dir.to_string_lossy().to_string());
        let desktop = PathBuf::from(&home).join("Desktop");
        let dir = if desktop.is_dir() { desktop } else { self.data_dir.clone() };
        let target = dir.join("阅伴-苹果图书与微信读书笔记汇总.md");
        match self.export_combined_notes_to_path(&target) {
            Ok(()) => {
                self.toast(&format!("已导出汇总 Markdown：{}", target.display()));
                let _ = std::process::Command::new("open").arg("-R").arg(&target).spawn();
            }
            Err(e) => self.toast(&format!("导出失败：{e}")),
        }
    }

    pub fn ext_source_filter_opt(&self) -> Option<crate::external_sync::SyncSource> {
        use crate::external_sync::SyncSource;
        match self.ext_source_filter {
            1 => Some(SyncSource::AppleBooks),
            2 => Some(SyncSource::WeRead),
            _ => None,
        }
    }

    pub fn poll_ext_events(&mut self) {
        let mut pending = Vec::new();
        if let Some(rx) = &self.ext_event_rx {
            for ev in rx.try_iter() {
                pending.push(ev);
            }
        }
        for ev in pending {
            match ev {
                ExtEvent::BusyText(t) => {
                    self.ext_sync_busy = true;
                    self.ext_sync_status = t;
                }
                ExtEvent::StoreUpdated { store, message } => {
                    self.ext_sync_busy = false;
                    self.ext_sync_status = message.clone();
                    self.ext_store = store;
                    self.weread_cookie_cached = load_cookie(&self.data_dir);
                    self.toast(&message);
                }
                ExtEvent::Failed { message, clear_qr } => {
                    self.ext_sync_busy = false;
                    self.ext_sync_status = message.clone();
                    if clear_qr {
                        self.ext_qr_session = None;
                        self.ext_qr_bitmap = None;
                        self.ext_qr_status.clear();
                    }
                    // 取消扫码只更新行内状态，不弹醒目 toast 打扰
                    if !message.contains("已取消扫码") {
                        self.toast(&message);
                    }
                }
                ExtEvent::QrReady { qr, status } => {
                    self.ext_qr_bitmap = std::fs::read(&qr.png_path).ok().and_then(|b| cpui::Bitmap::from_png(&b).ok());
                    self.ext_qr_session = Some(qr);
                    self.ext_qr_status = status;
                    self.ext_sync_busy = true;
                }
                ExtEvent::QrStatus(t) => {
                    self.ext_qr_status = t;
                }
                ExtEvent::QrCleared => {
                    self.ext_qr_session = None;
                    self.ext_qr_bitmap = None;
                    self.ext_qr_status.clear();
                }
            }
        }
    }

    /// 打开苹果图书里可直接读的本地/打包书，并按苹果阅读进度跳到对应页
    pub fn open_external_apple_book(&mut self, packed_path: &str, progress_pct: f32, title: &str) {
        let p = Path::new(packed_path);
        match self.open_book(p) {
            Ok(()) => {
                self.sync_page_open = false;
                let pc = self.page_count().max(1);
                let target = if pc <= 1 || progress_pct <= 0.5 {
                    0
                } else {
                    (((progress_pct / 100.0) * (pc.saturating_sub(1)) as f32).round() as usize).min(pc - 1)
                };
                self.go_to_page(target, false);
                if progress_pct > 0.5 {
                    self.toast(&format!("已在阅伴打开《{}》，按苹果图书进度 {:.0}% 定位", short_str(title, 14), progress_pct));
                } else {
                    self.toast(&format!("已在阅伴打开《{}》", short_str(title, 16)));
                }
            }
            Err(e) => {
                self.toast(&format!("打开这本书失败：{e}"));
            }
        }
    }
}

fn short_str(s: &str, n: usize) -> String {
    if s.chars().count() > n {
        format!("{}…", s.chars().take(n).collect::<String>())
    } else {
        s.to_string()
    }
}

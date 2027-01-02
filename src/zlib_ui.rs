//! Z-Library 在线找书的后台工作线程与 ReaderApp 状态控制：
//! 搜索/探测/登录/下载全部在后台执行，密码不落盘、下载结果回主线程后自动导入书架并保存到 library.json（在 iCloud 下自动进云同步）。

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};

use crate::state::ReaderApp;
use crate::zlib_client::{
    candidate_sites_for_data, save_learned_sites, ZlibBookItem, ZlibClient, BUILTIN_SITES,
};

#[derive(Debug, Clone)]
pub struct ZlibSiteProbeUi {
    pub site: String,
    pub ok: bool,
    pub latency_ms: u64,
    pub note: String,
}

pub enum ZCommand {
    Search { query: String, ext: String, lang: String, page: u32 },
    ProbeSites { extra: Vec<String> },
    FetchOfficialSites,
    LoginPassword { email: String, password: String },
    LoginCookie { cookie: String },
    Logout,
    SwitchSite { site: String },
    Download { book: ZlibBookItem },
}

pub enum ZEvent {
    SearchDone { query: String, page: u32, res: Result<Vec<ZlibBookItem>, String>, active_site: String },
    SitesProbed { probes: Vec<ZlibSiteProbeUi>, active_site: String },
    OfficialSitesDone { official_count: usize, probes: Vec<ZlibSiteProbeUi>, active_site: String, res: Result<(), String> },
    SiteSwitched { site: String },
    LoginDone { ok: bool, message: String, logged_in: bool, hint: String },
    LoggedOut,
    LoginState { logged_in: bool, hint: String },
    DlStarted { href: String },
    DlProgress { href: String, done: u64, total: u64 },
    DlFinished { href: String, path: PathBuf },
    DlFailed { href: String, message: String },
}

fn to_probe_ui(p: crate::zlib_client::SiteProbe) -> ZlibSiteProbeUi {
    ZlibSiteProbeUi { site: p.site, ok: p.ok, latency_ms: p.latency_ms, note: p.note }
}

fn switch_client_site(client: &mut ZlibClient, site: &str, data_dir: &std::path::Path) {
    let cookies = if client.site == crate::zlib_client::ZlibClient::new(site).site {
        client.cookies.clone()
    } else {
        // 换不同域名时，通用搜索 Cookie（PoW bsrv 等）不跨域乱带；登录凭据 remix_* 需要在新域名重新登录或同主域有效
        // 为简单安全：同主域保留，跨主域清空后走新域 PoW
        std::collections::BTreeMap::new()
    };
    client.site = ZlibClient::new(site).site;
    client.cookies = cookies;
    let _ = client.save_session(data_dir);
}

fn run_worker(cmd_rx: mpsc::Receiver<ZCommand>, ev_tx: mpsc::Sender<ZEvent>, data_dir: PathBuf, cancel: Arc<AtomicBool>) {
    let mut client = ZlibClient::load_session(&data_dir);
    // 启动时自动探测一次当前站点可用性（不阻塞 UI）
    while let Ok(cmd) = cmd_rx.recv() {
        match cmd {
            ZCommand::Search { query, ext, lang, page } => {
                let mut r = client.search(&query, &ext, &lang, page);
                // 自愈：若当前站点连不上/被 DiamWall 拦，自动轮询内置候选直到找到可搜的站点
                if r.is_err() {
                    for s in BUILTIN_SITES {
                        let cand_site = ZlibClient::new(s).site;
                        if cand_site == client.site { continue; }
                        let mut tmp = ZlibClient::new(&cand_site);
                        if let Ok(items) = tmp.search(&query, &ext, &lang, page) {
                            client.site = cand_site;
                            client.cookies = tmp.cookies;
                            let _ = client.save_session(&data_dir);
                            r = Ok(items);
                            break;
                        }
                    }
                }
                let active_site = client.site.clone();
                let _ = ev_tx.send(ZEvent::SearchDone { query, page, res: r, active_site });
            }
            ZCommand::ProbeSites { extra } => {
                let cands = candidate_sites_for_data(&data_dir, &extra);
                let probes = ZlibClient::probe_sites_parallel(cands);
                let ok_sites: Vec<String> = probes.iter().filter(|p| p.ok).map(|p| p.site.clone()).collect();
                if !ok_sites.is_empty() {
                    let cur_host_ok = ok_sites.iter().any(|s| s == &client.site);
                    if !cur_host_ok {
                        client.site = ok_sites[0].clone();
                        let _ = client.save_session(&data_dir);
                    }
                }
                let active_site = client.site.clone();
                let ui_probes: Vec<_> = probes.into_iter().map(to_probe_ui).collect();
                let _ = ev_tx.send(ZEvent::SitesProbed { probes: ui_probes, active_site });
            }
            ZCommand::FetchOfficialSites => {
                let off = client.fetch_official_sites();
                match off {
                    Ok(list) => {
                        let count = list.len();
                        save_learned_sites(&data_dir, &list);
                        let cands = candidate_sites_for_data(&data_dir, &list);
                        let probes = ZlibClient::probe_sites_parallel(cands);
                        let active_site = client.site.clone();
                        let ui_probes: Vec<_> = probes.into_iter().map(to_probe_ui).collect();
                        let _ = ev_tx.send(ZEvent::OfficialSitesDone { official_count: count, probes: ui_probes, active_site, res: Ok(()) });
                    }
                    Err(e) => {
                        let cands = candidate_sites_for_data(&data_dir, &[]);
                        let probes = ZlibClient::probe_sites_parallel(cands);
                        let ui_probes: Vec<_> = probes.into_iter().map(to_probe_ui).collect();
                        let active_site = client.site.clone();
                        let _ = ev_tx.send(ZEvent::OfficialSitesDone { official_count: 0, probes: ui_probes, active_site, res: Err(e) });
                    }
                }
            }
            ZCommand::LoginPassword { email, password } => {
                let r = client.login_password(&email, &password, &data_dir);
                match r {
                    Ok(msg) => {
                        let _ = ev_tx.send(ZEvent::LoginDone { ok: true, message: msg, logged_in: true, hint: email });
                    }
                    Err(e) => {
                        let _ = ev_tx.send(ZEvent::LoginDone { ok: false, message: e, logged_in: false, hint: String::new() });
                    }
                }
            }
            ZCommand::LoginCookie { cookie } => {
                match client.login_cookie(&cookie, &data_dir) {
                    Ok(msg) => {
                        let _ = ev_tx.send(ZEvent::LoginDone { ok: true, message: msg, logged_in: true, hint: "Cookie 登录".into() });
                    }
                    Err(e) => {
                        let _ = ev_tx.send(ZEvent::LoginDone { ok: false, message: e, logged_in: false, hint: String::new() });
                    }
                }
            }
            ZCommand::Logout => {
                client.clear_login(&data_dir);
                let _ = ev_tx.send(ZEvent::LoggedOut);
            }
            ZCommand::SwitchSite { site } => {
                switch_client_site(&mut client, &site, &data_dir);
                let s = client.site.clone();
                // 新站点重拉书架 Cookie 后登录状态可能变化
                let st = client.check_logged_in();
                let _ = ev_tx.send(ZEvent::SiteSwitched { site: s });
                let _ = ev_tx.send(ZEvent::LoginState { logged_in: st.logged_in, hint: st.email_hint });
            }
            ZCommand::Download { book } => {
                cancel.store(false, Ordering::Relaxed);
                let href = book.href.clone();
                let _ = ev_tx.send(ZEvent::DlStarted { href: href.clone() });
                let ev_p = ev_tx.clone();
                let href_p = href.clone();
                let dest = data_dir.join("downloads");
                let r = client.download_book(&book, &dest, &cancel, &move |done, total| {
                    let _ = ev_p.send(ZEvent::DlProgress { href: href_p.clone(), done, total });
                });
                let _ = client.save_session(&data_dir);
                match r {
                    Ok(path) => { let _ = ev_tx.send(ZEvent::DlFinished { href, path }); }
                    Err(e) => { let _ = ev_tx.send(ZEvent::DlFailed { href, message: e }); }
                }
            }
        }
    }
}

impl ReaderApp {
    fn ensure_zlib_worker(&mut self) {
        if self.zlib_cmd_tx.is_some() {
            return;
        }
        let (ctx, crx) = mpsc::channel::<ZCommand>();
        let (etx, erx) = mpsc::channel::<ZEvent>();
        let cancel = Arc::new(AtomicBool::new(false));
        self.zlib_cancel = Some(cancel.clone());
        let data_dir = self.data_dir.clone();
        let _ = std::thread::Builder::new().name("fxr-zlib-worker".into()).spawn(move || {
            run_worker(crx, etx, data_dir, cancel);
        });
        self.zlib_cmd_tx = Some(ctx);
        self.zlib_event_rx = Some(erx);
    }

    fn send_zlib_cmd(&self, cmd: ZCommand) {
        if let Some(tx) = &self.zlib_cmd_tx {
            let _ = tx.send(cmd);
        }
    }

    pub fn open_zlib_page(&mut self) {
        self.stop_reading();
        self.book = None;
        self.sync_page_open = false;
        self.zlib_page_open = true;
        self.settings_page_open = false;
        self.zlib_site = ZlibClient::load_session(&self.data_dir).site;
        self.ensure_zlib_worker();
        if !self.zlib_probed_once {
            self.zlib_probed_once = true;
            self.zlib_probing_sites = true;
            self.send_zlib_cmd(ZCommand::ProbeSites { extra: Vec::new() });
        }
    }

    pub fn start_zlib_search(&mut self, page: u32) {
        let q = self.zlib_query.trim().to_string();
        if q.is_empty() {
            self.toast("请输入书名、作者或 ISBN 关键词");
            return;
        }
        self.ensure_zlib_worker();
        self.zlib_searching = true;
        self.zlib_page_num = page.max(1);
        self.zlib_status_text = format!("正在搜索「{q}」…");
        self.send_zlib_cmd(ZCommand::Search {
            query: q,
            ext: self.zlib_ext_filter.clone(),
            lang: self.zlib_lang_filter.clone(),
            page: self.zlib_page_num,
        });
    }

    pub fn start_zlib_probe_sites(&mut self) {
        self.ensure_zlib_worker();
        self.zlib_probing_sites = true;
        self.zlib_show_sites = true;
        let extra: Vec<String> = self.zlib_sites.iter().map(|s| s.site.clone()).collect();
        self.send_zlib_cmd(ZCommand::ProbeSites { extra });
    }

    pub fn start_zlib_official_sites(&mut self) {
        self.ensure_zlib_worker();
        self.zlib_probing_sites = true;
        self.zlib_show_sites = true;
        self.send_zlib_cmd(ZCommand::FetchOfficialSites);
    }

    pub fn select_zlib_site(&mut self, site: String) {
        self.ensure_zlib_worker();
        self.zlib_site = site.clone();
        self.send_zlib_cmd(ZCommand::SwitchSite { site: site.clone() });
        self.toast(&format!("已切换站点：{site}"));
    }

    pub fn use_custom_zlib_site(&mut self) {
        let s = self.zlib_custom_site_buf.trim().to_string();
        if s.is_empty() {
            self.toast("请输入站点域名");
            return;
        }
        self.select_zlib_site(s);
    }

    pub fn start_zlib_login_password(&mut self) {
        let email = self.zlib_email_buf.trim().to_string();
        let password = std::mem::take(&mut self.zlib_password_buf); // 立即清空密码输入缓冲，不发磁盘
        if email.is_empty() || password.is_empty() {
            self.zlib_status_text = "请填写邮箱和密码".into();
            return;
        }
        self.ensure_zlib_worker();
        self.zlib_status_text = "正在登录 Z-Library…".into();
        self.send_zlib_cmd(ZCommand::LoginPassword { email, password });
    }

    pub fn start_zlib_login_cookie(&mut self) {
        let cookie = std::mem::take(&mut self.zlib_cookie_buf);
        if cookie.trim().is_empty() {
            self.zlib_status_text = "请粘贴 Cookie".into();
            return;
        }
        self.ensure_zlib_worker();
        self.zlib_status_text = "正在验证 Cookie…".into();
        self.send_zlib_cmd(ZCommand::LoginCookie { cookie });
    }

    pub fn start_zlib_logout(&mut self) {
        self.ensure_zlib_worker();
        self.send_zlib_cmd(ZCommand::Logout);
    }

    pub fn start_zlib_download(&mut self, book: ZlibBookItem) {
        if self.zlib_active_dl_href.is_some() {
            self.toast("已有一个下载任务在进行中，可等它完成或先点「取消」");
            return;
        }
        self.ensure_zlib_worker();
        self.zlib_dl_errors.remove(&book.href);
        self.zlib_dl_progress = "准备下载…".into();
        self.send_zlib_cmd(ZCommand::Download { book });
    }

    pub fn cancel_zlib_download(&mut self) {
        if let Some(c) = &self.zlib_cancel {
            c.store(true, Ordering::Relaxed);
        }
        self.zlib_dl_progress = "正在取消下载…".into();
    }

    pub fn zlib_is_busy(&self) -> bool {
        self.zlib_searching || self.zlib_probing_sites || self.zlib_active_dl_href.is_some()
    }

    pub fn poll_zlib_events(&mut self) {
        let mut pending = Vec::new();
        if let Some(rx) = &self.zlib_event_rx {
            for ev in rx.try_iter() { pending.push(ev); }
        }
        for ev in pending {
            match ev {
                ZEvent::SearchDone { query, page, res, active_site } => {
                    self.zlib_searching = false;
                    self.zlib_site = active_site;
                    self.zlib_page_num = page;
                    match res {
                        Ok(items) => {
                            let n = items.len();
                            self.zlib_results = items;
                            self.zlib_status_text = if n == 0 {
                                format!("「{query}」未找到结果，换个关键词试试")
                            } else {
                                format!("「{query}」第 {} 页 · {} 条结果", page, n)
                            };
                        }
                        Err(e) => {
                            self.zlib_status_text = e.clone();
                            self.toast(&e);
                        }
                    }
                }
                ZEvent::SitesProbed { probes, active_site } => {
                    self.zlib_probing_sites = false;
                    self.zlib_site = active_site;
                    self.zlib_sites = probes;
                }
                ZEvent::OfficialSitesDone { official_count, probes, active_site, res } => {
                    self.zlib_probing_sites = false;
                    self.zlib_site = active_site;
                    self.zlib_sites = probes;
                    let ok_n = self.zlib_sites.iter().filter(|p| p.ok).count();
                    match res {
                        Ok(()) => {
                            let m = format!("已从官方获取 {official_count} 个域名并实测，当前可用 {ok_n} 个地址");
                            self.zlib_status_text = m.clone();
                            self.toast(&m);
                        }
                        Err(e) => {
                            self.zlib_status_text = format!("官方地址拉取失败：{e}（已显示本地候选检测结果）");
                            self.toast(&self.zlib_status_text.clone());
                        }
                    }
                }
                ZEvent::SiteSwitched { site } => {
                    self.zlib_site = site;
                }
                ZEvent::LoginDone { ok, message, logged_in, hint } => {
                    self.zlib_logged_in = logged_in;
                    self.zlib_login_hint = hint;
                    self.zlib_status_text = message.clone();
                    self.toast(&message);
                    if ok {
                        self.zlib_password_buf.clear();
                        self.zlib_cookie_buf.clear();
                        self.zlib_show_settings = false;
                    }
                }
                ZEvent::LoggedOut => {
                    self.zlib_logged_in = false;
                    self.zlib_login_hint.clear();
                    self.zlib_status_text = "已退出 Z-Library 登录（仍可免登录搜索）".into();
                    self.toast("已退出登录");
                }
                ZEvent::LoginState { logged_in, hint } => {
                    self.zlib_logged_in = logged_in;
                    self.zlib_login_hint = hint;
                }
                ZEvent::DlStarted { href } => {
                    self.zlib_active_dl_href = Some(href);
                    self.zlib_dl_progress = "开始下载…".into();
                }
                ZEvent::DlProgress { href, done, total } => {
                    if self.zlib_active_dl_href.as_deref() == Some(href.as_str()) {
                        let pct = if total > 0 { format!("{:.0}%", done as f64 * 100.0 / total as f64) } else { format!("{:.1} MB", done as f64 / 1024.0 / 1024.0) };
                        self.zlib_dl_progress = format!("下载中 {pct} · {:.1} MB", done as f64 / 1024.0 / 1024.0);
                    }
                }
                ZEvent::DlFinished { href, path } => {
                    self.zlib_active_dl_href = None;
                    self.zlib_dl_progress.clear();
                    self.zlib_dl_done_paths.insert(href, path.clone());
                    // 下载完成自动上架书架（写入 library.json，iCloud 开启时自动云同步）
                    match self.import_to_library(&path) {
                        Ok(_) => {
                            self.zlib_status_text = "下载完成，已自动上架到书架".into();
                            self.toast("下载完成，已自动上架到书架，点「立即阅读」直接读");
                        }
                        Err(e) => {
                            self.zlib_status_text = format!("文件已下载，但加入书架失败：{e}");
                            self.toast(&self.zlib_status_text.clone());
                        }
                    }
                }
                ZEvent::DlFailed { href, message } => {
                    self.zlib_active_dl_href = None;
                    self.zlib_dl_progress.clear();
                    if message.contains("已取消") {
                        self.zlib_status_text = "已取消下载".into();
                    } else {
                        self.zlib_dl_errors.insert(href, message.clone());
                        self.zlib_status_text = message.clone();
                        self.toast(&message);
                    }
                }
            }
        }
    }

    pub fn open_zlib_downloaded(&mut self, path: PathBuf) {
        self.zlib_page_open = false;
        self.book = None;
        if let Err(e) = self.open_book(&path) {
            self.toast(&format!("打开下载的书失败：{e}"));
        }
    }

    pub fn open_zlib_in_browser(&self, path_or_url: &str) {
        let url = if path_or_url.starts_with("http://") || path_or_url.starts_with("https://") {
            path_or_url.to_string()
        } else {
            format!("{}{}", self.zlib_site.trim_end_matches('/'), path_or_url)
        };
        let _ = std::process::Command::new("open").arg(&url).spawn();
    }
}

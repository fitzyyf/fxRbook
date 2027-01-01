//! Z-Library 在线找书页：搜索筛选 + 可用地址面板 + 账号/站点设置 + 结果下载自动上架。

use cpui::{Color, Ui};

use crate::state::ReaderApp;
use crate::zlib_client::ZlibBookItem;

type Cols = (Color, Color, Color, Color, Color, Color); // surf, bg, muted_bg, muted_fg, accent, fg

fn trunc(s: &str, n: usize) -> String {
    if s.chars().count() > n {
        format!("{}…", s.chars().take(n.saturating_sub(1)).collect::<String>())
    } else {
        s.to_string()
    }
}

fn draw_zlib_card(
    app: &mut ReaderApp,
    ui: &mut Ui<'_>,
    item: &ZlibBookItem,
    card_w: f32,
    cols: Cols,
) {
    let (surf, _bg, muted_bg, muted_fg, accent, fg) = cols;
    let left_w = (card_w - 20.0 - 232.0).max(180.0);
    let is_active = app.zlib_active_dl_href.as_deref() == Some(item.href.as_str());
    let done_path = app.zlib_dl_done_paths.get(&item.href).filter(|p| p.exists()).cloned();
    let err_txt = app.zlib_dl_errors.get(&item.href).cloned();
    let other_dl_busy = app.zlib_active_dl_href.is_some() && !is_active;

    ui.column().w(card_w).bg(muted_bg.alpha(0.55)).rounded(8).p(10).gap(5).children(|ui| {
        ui.row().w(card_w - 20.0).gap(12.0).children(|ui| {
            ui.column().w(left_w).gap(4.0).children(|ui| {
                let tr = ui.text(trunc(&item.title, 64)).font_medium().text_size(14).text_color(fg).w(left_w).truncate().response();
                if item.title.chars().count() > 64 {
                    ui.tooltip(&tr, item.title.clone());
                }
                let author = if item.author.is_empty() { "未知作者" } else { item.author.as_str() };
                let lang_disp = match item.language.to_lowercase().as_str() {
                    "chinese" => "中文".to_string(),
                    "english" => "English".to_string(),
                    "" => "未知语言".to_string(),
                    _ => item.language.clone(),
                };
                let meta = format!("{author} · {} · {lang_disp}", if item.year.is_empty() { "年份未知" } else { &item.year });
                ui.text(trunc(&meta, 56)).text_size(12).text_color(muted_fg).w(left_w).truncate();

                ui.row().w(left_w).items_center().gap(8.0).children(|ui| {
                    let ext_label = item.extension.to_uppercase();
                    let ext_color = if item.extension == "epub" { Color::hex(0x16A34A) } else { Color::hex(0x2563EB) };
                    ui.text(ext_label).font_medium().text_size(11).text_color(ext_color);
                    ui.text(item.filesize.clone()).text_size(11).text_color(muted_fg);
                    if !item.publisher.is_empty() {
                        ui.text(trunc(&item.publisher, 28)).text_size(11).text_color(muted_fg).truncate();
                    }
                });

                if is_active {
                    ui.text(app.zlib_dl_progress.clone()).text_size(12).text_color(accent).w(left_w).truncate();
                } else if done_path.is_some() {
                    ui.text("已下载并上架书架").text_size(12).text_color(Color::hex(0x16A34A)).w(left_w).truncate();
                } else if let Some(e) = &err_txt {
                    ui.text(trunc(e, 52)).text_size(11).text_color(Color::hex(0xDC2626)).w(left_w).truncate();
                }
            });

            // 右侧操作区（固定宽）
            ui.column().w(220.0).gap(5.0).children(|ui| {
                if is_active {
                    if ui.button("取消下载").outline().small().clicked() {
                        app.cancel_zlib_download();
                    }
                } else if let Some(p) = &done_path {
                    if ui.button("立即阅读").primary().small().clicked() {
                        app.open_zlib_downloaded(p.clone());
                    }
                    if ui.button("重新下载").ghost().small().disabled(other_dl_busy).clicked() {
                        app.start_zlib_download(item.clone());
                    }
                } else {
                    if ui.button("下载并导入").primary().small().disabled(other_dl_busy).clicked() {
                        app.start_zlib_download(item.clone());
                    }
                }
                if ui.button("在浏览器打开").ghost().small().clicked() {
                    app.open_zlib_in_browser(&item.href);
                }
            });
        });
    });
    let _ = surf;
}

impl ReaderApp {
    pub(crate) fn draw_zlib_page(&mut self, ui: &mut Ui<'_>) {
        let (surf, bg, muted_bg, muted_fg, accent, fg) = {
            let t = ui.theme();
            (t.surface, t.background, t.muted, t.muted_foreground, t.accent, t.foreground)
        };
        let cols: Cols = (surf, bg, muted_bg, muted_fg, accent, fg);

        let bar = ui.title_bar_insets();
        let (ww, wh) = ui.window_size();
        let win_w = if ww > 400.0 { ww } else { 1280.0 };
        let win_h = if wh > 400.0 { wh } else { self.last_viewport.1.max(800.0) };
        let left_pad = bar.left + 16.0;
        let right_pad = bar.right + 16.0;
        let inner_w = (win_w - left_pad - right_pad - 20.0).max(680.0);

        let bar_top = bar.height.max(14.0);
        let header_h = bar_top + 42.0;
        let inner_h = (win_h - header_h - 10.0).max(480.0);

        let set_box_h = if self.zlib_show_settings { 128.0 } else { 0.0 };
        let site_box_h = if self.zlib_show_sites { 232.0 } else { 0.0 };
        let child_count = 3 + (if self.zlib_show_settings { 1 } else { 0 }) + (if self.zlib_show_sites { 1 } else { 0 });
        let used_h = 34.0 + 28.0 + set_box_h + site_box_h + (child_count as f32 - 1.0) * 8.0;
        let results_h = (inner_h - used_h - 4.0).max(150.0);

        ui.column().w(win_w).h(win_h).bg(bg).children(|ui| {
            // 顶栏（融合标题栏避让红绿灯）
            ui.row()
                .w(win_w).h(header_h).pl(left_pad).pr(right_pad).pt(bar_top)
                .items_center().justify_between().drag_window()
                .children(|ui| {
                    ui.row().items_center().gap(10.0).children(|ui| {
                        if ui.button("返回书架").ghost().small().clicked() {
                            self.zlib_page_open = false;
                        }
                        ui.text("Z-Library 在线找书").font_bold().text_size(19).text_color(fg);
                    });
                    ui.row().items_center().gap(10.0).children(|ui| {
                        let (dot, login_txt) = if self.zlib_logged_in {
                            (Color::hex(0x16A34A), format!("已登录 · {}", trunc(&self.zlib_login_hint, 16)))
                        } else {
                            (muted_fg, "未登录（可免登录搜索）".to_string())
                        };
                        ui.text("●").text_size(12).text_color(dot);
                        ui.text(login_txt).text_size(12).text_color(muted_fg);
                        let set_lbl = if self.zlib_show_settings { "收起设置" } else { "账号与站点" };
                        if ui.button(set_lbl).outline().small().clicked() {
                            self.zlib_show_settings = !self.zlib_show_settings;
                            if self.zlib_show_settings { self.zlib_custom_site_buf = self.zlib_site.clone(); }
                        }
                        let site_lbl = if self.zlib_show_sites { "收起地址" } else { "可用地址" };
                        if ui.button(site_lbl).outline().small().clicked() {
                            self.zlib_show_sites = !self.zlib_show_sites;
                            if self.zlib_show_sites && self.zlib_sites.is_empty() {
                                self.start_zlib_probe_sites();
                            }
                        }
                    });
                });

            ui.column().w(inner_w).h(inner_h).ml(left_pad).gap(8.0).children(|ui| {
                // 1. 搜索行（固定 34）
                ui.row().w(inner_w).h(34.0).items_center().gap(8.0).children(|ui| {
                    let in_w = (inner_w - 560.0).max(220.0);
                    let sr = ui.text_input(&mut self.zlib_query).placeholder("搜书名 / 作者 / ISBN，回车直接搜索…").w(in_w).small().response();
                    self.text_input_focused = self.text_input_focused || sr.focused();
                    if sr.submitted() {
                        self.start_zlib_search(1);
                    }

                    for (val, label) in [("all", "全部格式"), ("epub", "EPUB"), ("pdf", "PDF")] {
                        let b = if self.zlib_ext_filter == val { ui.button(label).primary().small() } else { ui.button(label).ghost().small() };
                        if b.clicked() {
                            self.zlib_ext_filter = val.to_string();
                            if !self.zlib_query.trim().is_empty() { self.start_zlib_search(1); }
                        }
                    }
                    for (val, label) in [("all", "不限语言"), ("chinese", "中文"), ("english", "英文")] {
                        let b = if self.zlib_lang_filter == val { ui.button(label).primary().small() } else { ui.button(label).ghost().small() };
                        if b.clicked() {
                            self.zlib_lang_filter = val.to_string();
                            if !self.zlib_query.trim().is_empty() { self.start_zlib_search(1); }
                        }
                    }
                    if ui.button("搜索").primary().small().disabled(self.zlib_searching).clicked() {
                        self.start_zlib_search(1);
                    }
                });

                // 2. 站点与翻页行（固定 28）
                ui.row().w(inner_w).h(28.0).items_center().justify_between().children(|ui| {
                    ui.row().items_center().gap(8.0).children(|ui| {
                        ui.text("当前站点").text_size(12).text_color(muted_fg);
                        ui.text(self.zlib_site.clone()).font_medium().text_size(12).text_color(accent);
                        if self.zlib_probing_sites {
                            ui.text("正在检测可用地址…").text_size(11).text_color(muted_fg);
                        }
                    });
                    ui.row().items_center().gap(8.0).children(|ui| {
                        if ui.button("检测可用地址").outline().small().disabled(self.zlib_probing_sites).clicked() {
                            self.start_zlib_probe_sites();
                        }
                        if ui.button("上一页").ghost().small().disabled(self.zlib_page_num <= 1 || self.zlib_searching).clicked() {
                            let p = self.zlib_page_num.saturating_sub(1).max(1);
                            self.start_zlib_search(p);
                        }
                        ui.text(format!("第 {} 页", self.zlib_page_num)).text_size(12).text_color(muted_fg);
                        if ui.button("下一页").ghost().small().disabled(self.zlib_results.is_empty() || self.zlib_searching).clicked() {
                            let p = self.zlib_page_num + 1;
                            self.start_zlib_search(p);
                        }
                    });
                });

                // 3. 账号与站点设置面板（固定 128）
                if self.zlib_show_settings {
                    ui.column().w(inner_w).h(set_box_h).bg(surf).rounded(10).p(10).gap(8).children(|ui| {
                        let row_w = inner_w - 20.0;
                        ui.row().w(row_w).items_center().gap(8.0).children(|ui| {
                            ui.text("站点域名").text_size(12).text_color(muted_fg);
                            ui.text_input(&mut self.zlib_custom_site_buf).placeholder("自定义域名或专属个人域名，如 https://libb.la").w(380.0).small();
                            if ui.button("设为当前站点").outline().small().clicked() {
                                self.use_custom_zlib_site();
                            }
                            if self.zlib_logged_in && ui.button("退出登录").ghost().small().clicked() {
                                self.start_zlib_logout();
                            }
                        });
                        ui.row().w(row_w).items_center().gap(8.0).children(|ui| {
                            ui.text_input(&mut self.zlib_email_buf).placeholder("Z-Library 账号邮箱").w(240.0).small();
                            let pr = ui.text_input(&mut self.zlib_password_buf).placeholder("密码（遮罩输入，不写磁盘）").password().w(240.0).small().response();
                            self.text_input_focused = self.text_input_focused || pr.focused();
                            if pr.submitted() {
                                self.start_zlib_login_password();
                            }
                            if ui.button("账号登录").primary().small().clicked() {
                                self.start_zlib_login_password();
                            }
                            ui.text("密码只用于本次登录，仅保存 Cookie 到本机").text_size(11).text_color(muted_fg);
                        });
                        ui.row().w(row_w).items_center().gap(8.0).children(|ui| {
                            ui.text_input(&mut self.zlib_cookie_buf).placeholder("或粘贴浏览器 Z-Library Cookie（含 remix_userkey=...）").password().w(500.0).small();
                            if ui.button("Cookie 登录").outline().small().clicked() {
                                self.start_zlib_login_cookie();
                            }
                        });
                    });
                }

                // 4. 可用地址面板（固定 196，内部 scroll 显式固定高）
                if self.zlib_show_sites {
                    ui.column().w(inner_w).h(site_box_h).bg(surf).rounded(10).p(10).gap(6).children(|ui| {
                        let row_w = inner_w - 20.0;
                        ui.row().w(row_w).h(26.0).items_center().justify_between().children(|ui| {
                            let ok_n = self.zlib_sites.iter().filter(|p| p.ok).count();
                            ui.text(format!("可用地址（绿点 {ok_n} 个 · 自动过验证墙，点「使用」一键切换）")).font_medium().text_size(12).text_color(fg);
                            ui.row().items_center().gap(8.0).children(|ui| {
                                if ui.button("重新检测").outline().small().disabled(self.zlib_probing_sites).clicked() {
                                    self.start_zlib_probe_sites();
                                }
                                if ui.button("拉取官方最新地址").primary().small().disabled(self.zlib_probing_sites).clicked() {
                                    self.start_zlib_official_sites();
                                }
                            });
                        });
                        let scroll_h = (site_box_h - 20.0 - 26.0 - 6.0).max(80.0); // 恰容纳 6 行 h(26)+gap(4)
                        ui.scroll().w(row_w).h(scroll_h).children(|ui| {
                            ui.column().w(row_w - 8.0).gap(4.0).children(|ui| {
                                if self.zlib_sites.is_empty() {
                                    ui.text(if self.zlib_probing_sites { "正在逐个实测域名…" } else { "暂无检测记录，点上方「重新检测」或「拉取官方最新地址」" }).text_size(12).text_color(muted_fg);
                                }
                                let sites_snapshot = self.zlib_sites.clone();
                                let cur_site_snap = self.zlib_site.clone();
                                for p in &sites_snapshot {
                                    let is_cur = cur_site_snap == p.site;
                                    let dot_c = if p.ok { Color::hex(0x16A34A) } else { Color::hex(0xDC2626) };
                                    ui.row().w(row_w - 8.0).h(26.0).items_center().gap(10.0).children(|ui| {
                                        ui.text("●").text_size(10).text_color(dot_c);
                                        ui.text(p.site.clone()).text_size(12).text_color(fg).w(240.0).truncate();
                                        let info = if p.ok { format!("可用 · {} ms", p.latency_ms) } else { trunc(&p.note, 24) };
                                        ui.text(info).text_size(11).text_color(muted_fg).w(200.0).truncate();
                                        if is_cur {
                                            ui.text("当前使用").text_size(11).text_color(accent);
                                        } else if ui.button("使用").outline().small().clicked() {
                                            self.select_zlib_site(p.site.clone());
                                        }
                                    });
                                }
                            });
                        });
                    });
                }

                // 5. 搜索结果面板（剩余精确高度，scroll 显式 Fixed 高）
                ui.column().w(inner_w).h(results_h).bg(surf).rounded(10).p(8).gap(6).children(|ui| {
                    let row_w = inner_w - 16.0;
                    ui.row().w(row_w).h(22.0).items_center().justify_between().children(|ui| {
                        let title = if self.zlib_searching { "正在搜索…".to_string() } else { format!("搜索结果（{} 条）", self.zlib_results.len()) };
                        ui.text(title).font_medium().text_size(12).text_color(fg);
                        ui.text(trunc(&self.zlib_status_text, 46)).text_size(11).text_color(muted_fg).truncate();
                    });

                    let scroll_w = (row_w - 6.0).max(300.0);
                    let scroll_h = (results_h - 16.0 - 22.0 - 6.0).max(80.0);
                    let card_w = (scroll_w - 28.0).max(260.0);
                    let results_clone = self.zlib_results.clone();
                    ui.scroll().w(scroll_w).h(scroll_h).children(|ui| {
                        ui.column().w(scroll_w).gap(8.0).children(|ui| {
                            if results_clone.is_empty() {
                                ui.column().w(card_w).p(12.0).gap(10.0).children(|ui| {
                                    ui.text(if self.zlib_searching { "正在从 Z-Library 拉取结果…" } else { "输入书名、作者或 ISBN 即可免登录搜索 Z-Library" }).font_medium().text_size(14).text_color(fg).w(card_w - 24.0);
                                    ui.text("下载到本机后会自动导入书架并同步阅读记录（iCloud 开启时）；登录 Z-Library 账号可解除游客下载限额。").text_size(12).text_color(muted_fg).w(card_w - 24.0);
                                    ui.text("试试快捷搜索（点一下立即搜索真实结果）：").text_size(12).text_color(muted_fg);
                                    ui.row().items_center().gap(8.0).children(|ui| {
                                        for kw in ["Python 入门", "置身事内", "Rust programming", "Agentic AI"] {
                                            if ui.button(kw).outline().small().disabled(self.zlib_searching).clicked() {
                                                self.zlib_query = kw.to_string();
                                                self.start_zlib_search(1);
                                            }
                                        }
                                    });
                                });
                            } else {
                                for item in &results_clone {
                                    draw_zlib_card(self, ui, item, card_w, cols);
                                }
                            }
                        });
                    });
                });
            });
        });
    }
}

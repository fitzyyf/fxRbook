//! 「笔记与阅读同步」页：苹果图书与微信读书统一书架进度 + 合并划线批注视图（普通组件、低文字密度）。

use cpui::{Color, FileDialog, IconName, Ui};

use crate::external_sync::{build_merged_groups, notes_for_group, ExternalNote, SyncSource};
use crate::state::ReaderApp;
use crate::icloud_store;
use crate::ui_kit::trigger_open_dialog;

fn trunc(s: &str, n: usize) -> String {
    if s.chars().count() > n {
        format!("{}…", s.chars().take(n.saturating_sub(1)).collect::<String>())
    } else {
        s.to_string()
    }
}

fn apple_hl_color(idx: u8) -> Color {
    match idx % 6 {
        1 => Color::hex(0x2F6B66),
        2 => Color::hex(0x3B82F6),
        3 => Color::hex(0x16A34A),
        4 => Color::hex(0xDB2777),
        5 => Color::hex(0x9333EA),
        _ => Color::hex(0xCA8A04),
    }
}


fn draw_group_card(
    app: &mut ReaderApp,
    ui: &mut Ui<'_>,
    g: &crate::external_sync::MergedBookGroup,
    left_w: f32,
    surf: Color,
    muted_bg: Color,
    fg: Color,
    muted_fg: Color,
    selected_key: &Option<String>,
) {
    let is_sel = selected_key.as_deref() == Some(g.key.as_str());
    let card_inner_w = (left_w - 50.0).max(180.0);
    let gkey = g.key.clone();
    let bgc = if is_sel { muted_bg } else { surf };
    ui.column().w(card_inner_w).bg(bgc).rounded(8).p(8).gap(5).children(|ui| {
        let tr = ui.text(trunc(&g.title, 22)).font_medium().text_size(13).text_color(fg).w(card_inner_w - 16.0).truncate().response();
        if tr.clicked() {
            app.ext_selected_group = if is_sel { None } else { Some(gkey.clone()) };
        }
        for src in &g.sources {
            let tag = src.source.label();
            let tag_color = if src.source == SyncSource::AppleBooks { Color::hex(0x3B82F6) } else { Color::hex(0x16A34A) };
            ui.row().w(card_inner_w - 16.0).items_center().gap(6.0).children(|ui| {
                ui.text(tag).text_size(11).text_color(tag_color);
                if src.progress_known {
                    ui.progress((src.progress_pct as f64) / 100.0).w(68.0);
                    ui.text(format!("{:.0}%", src.progress_pct)).text_size(11).text_color(muted_fg);
                } else {
                    ui.text(format!("笔记 {} 条", src.highlight_count + src.note_count)).text_size(11).text_color(muted_fg);
                }
            });
            if let Some(p) = &src.packed_epub_path {
                ui.row().w(card_inner_w - 16.0).items_center().gap(8.0).children(|ui| {
                    if ui.button("在阅伴读").outline().small().clicked() {
                        app.open_external_apple_book(p, src.progress_pct, &src.title);
                    }
                    if !src.author.is_empty() {
                        ui.text(trunc(&src.author, 12)).text_size(11).text_color(muted_fg).truncate();
                    }
                });
            } else if src.has_drm && src.source == SyncSource::AppleBooks && src.progress_known {
                ui.text("DRM 书仅同步进度与笔记").text_size(10).text_color(muted_fg);
            }
        }
    });
}

impl ReaderApp {
    pub(crate) fn draw_sync_page(&mut self, ui: &mut Ui<'_>) {
        let (surf, bg, muted_bg, muted_fg, accent, fg) = {
            let t = ui.theme();
            (t.surface, t.background, t.muted, t.muted_foreground, t.accent, t.foreground)
        };
        let bar = ui.title_bar_insets();
        let (ww, wh) = ui.window_size();
        let win_w = if ww > 400.0 { ww } else { 1280.0 };
        let win_h = if wh > 400.0 { wh } else { self.last_viewport.1.max(800.0) };
        let left_pad = bar.left + 16.0;
        let right_pad = bar.right + 16.0;
        let inner_w = (win_w - left_pad - right_pad - 20.0).max(640.0);

        let bar_top = bar.height.max(14.0);
        let header_h = bar_top + 42.0;
        let inner_h = (win_h - header_h - 12.0).max(480.0);

        let cookie_h = if self.ext_show_cookie_input { 44.0 + 10.0 } else { 0.0 };
        let qr_visible = self.ext_qr_session.is_some() || self.ext_qr_bitmap.is_some();
        let qr_h = if qr_visible { 174.0 + 10.0 } else { 0.0 };
        // 内列 Fixed 高度：source(80) + gap(10) + [cookie] + [qr] + filter(30) + gap(10) + main_h + 余量
        let ic_h = 62.0 + 10.0;
        let main_h = (inner_h - ic_h - 80.0 - 10.0 - cookie_h - qr_h - 30.0 - 10.0 - 8.0).max(220.0);

        ui.column().w(win_w).h(win_h).bg(bg).children(|ui| {
            // 顶部标题栏
            ui.row()
                .w(win_w)
                .h(header_h)
                .pl(left_pad)
                .pr(right_pad)
                .pt(bar_top)
                .items_center()
                .justify_between()
                .drag_window()
                .children(|ui| {
                    ui.row().items_center().gap(10.0).children(|ui| {
                        if ui.button("返回书架").ghost().small().icon(IconName::ChevronLeft).icon_only().tooltip("返回书架").clicked() {
                            self.sync_page_open = false;
                        }
                        if ui.button("书架").ghost().small().clicked() {
                            self.sync_page_open = false;
                        }
                        ui.text("笔记与阅读同步").font_bold().text_size(19).text_color(fg);
                    });
                    ui.row().items_center().gap(10.0).children(|ui| {
                        let st = if self.ext_sync_status.is_empty() { "点击左侧书目可聚焦单本笔记".to_string() } else { trunc(&self.ext_sync_status, 28) };
                        ui.text(st).text_size(12).text_color(muted_fg);
                        if ui.button("导出汇总 MD").outline().small().clicked() {
                            self.export_combined_notes_markdown();
                        }
                        if ui.button("导入图书").ghost().small().clicked() {
                            trigger_open_dialog(ui);
                        }
                    });
                });

            let card_w = ((inner_w - 12.0) / 2.0).floor();
            let apple_books_n = self.ext_store.books.iter().filter(|b| b.source == SyncSource::AppleBooks && b.progress_known).count();
            let apple_notes_n = self.ext_store.notes.iter().filter(|n| n.source == SyncSource::AppleBooks).count();
            let wr_books_n = self.ext_store.books.iter().filter(|b| b.source == SyncSource::WeRead).count();
            let wr_notes_n = self.ext_store.notes.iter().filter(|n| n.source == SyncSource::WeRead).count();
            let wr_logged = !self.weread_cookie_cached.is_empty();

            ui.column().w(inner_w).h(inner_h).ml(left_pad).gap(10.0).children(|ui| {
                // iCloud 云盘卡（固定高度 62）：配置/进度/笔记存储位置开关
                ui.row().w(inner_w).h(62.0).bg(surf).rounded(10).px(12).items_center().justify_between().gap(10.0).children(|ui| {
                    ui.row().items_center().gap(8.0).children(|ui| {
                        ui.text("●").text_size(12).text_color(if self.icloud_cfg.enabled { Color::hex(0x16A34A) } else { muted_fg });
                        ui.text("iCloud 云盘").font_medium().text_size(14).text_color(fg);
                        let sub = if self.icloud_cfg.enabled {
                            "已开启 · 配置/书架进度/笔记存到个人云盘，换 Mac 自动带上".to_string()
                        } else {
                            "未开启（目前只存本机）· 开启后写入访达「iCloud 云盘/FxRbook」".to_string()
                        };
                        ui.text(sub).text_size(12).text_color(muted_fg);
                    });
                    ui.row().items_center().gap(8.0).children(|ui| {
                        let ck_lbl = if self.icloud_cfg.sync_cookie { "Cookie同步：开" } else { "Cookie同步：关" };
                        if ui.button(ck_lbl).ghost().small().tooltip("是否把微信读书登录 Cookie 一起放进个人 iCloud 目录（默认关闭）").clicked() {
                            self.toggle_icloud_cookie_pref();
                        }
                        if self.icloud_cfg.enabled {
                            if ui.button("关闭并回迁本机").outline().small().clicked() {
                                self.disable_icloud_from_ui();
                            }
                        } else if ui.button("开启 iCloud 同步").primary().small().clicked() {
                            self.enable_icloud_from_ui();
                        }
                        if ui.button("打开云盘目录").outline().small().clicked() {
                            let target = if self.icloud_cfg.cloud_dir.as_os_str().is_empty() {
                                icloud_store::default_icloud_root()
                            } else {
                                self.icloud_cfg.cloud_dir.clone()
                            };
                            let _ = std::fs::create_dir_all(&target);
                            let _ = std::process::Command::new("open").arg(&target).spawn();
                        }
                    });
                });

                // 两个来源卡（固定高度 80）
                ui.row().w(inner_w).h(80.0).gap(12.0).children(|ui| {
                    ui.column().w(card_w).h(80.0).bg(surf).rounded(10).p(10).gap(6).children(|ui| {
                        ui.row().w(card_w - 20.0).items_center().justify_between().children(|ui| {
                            ui.row().items_center().gap(7.0).children(|ui| {
                                ui.text("●").text_size(12).text_color(if apple_books_n > 0 { Color::hex(0x16A34A) } else { muted_fg });
                                ui.text("苹果图书（系统）").font_medium().text_size(14).text_color(fg);
                            });
                            ui.text(format!("书架 {apple_books_n} 本 · 划线批注 {apple_notes_n} 条")).text_size(12).text_color(muted_fg);
                        });
                        ui.row().w(card_w - 20.0).items_center().gap(10.0).children(|ui| {
                            if self.ext_sync_busy {
                                ui.button("同步中…").outline().small().disabled(true);
                            } else if ui.button("同步本机图书").outline().small().clicked() {
                                self.start_apple_sync();
                            }
                            ui.text("本地无 DRM 书可直接读 · 云端历史划线也汇总").text_size(11).text_color(muted_fg);
                        });
                    });

                    ui.column().w(card_w).h(80.0).bg(surf).rounded(10).p(10).gap(6).children(|ui| {
                        ui.row().w(card_w - 20.0).items_center().justify_between().children(|ui| {
                            ui.row().items_center().gap(7.0).children(|ui| {
                                ui.text("●").text_size(12).text_color(if wr_notes_n > 0 || wr_logged { Color::hex(0x16A34A) } else { muted_fg });
                                ui.text("微信读书").font_medium().text_size(14).text_color(fg);
                            });
                            let label = if wr_notes_n > 0 {
                                format!("{} 本 · {} 条笔记", wr_books_n, wr_notes_n)
                            } else if wr_logged {
                                "Cookie 已保存（可点同步刷新）".to_string()
                            } else {
                                "未登录（可扫码/Cookie/导文件）".to_string()
                            };
                            ui.text(label).text_size(12).text_color(muted_fg);
                        });
                        ui.row().w(card_w - 20.0).items_center().gap(8.0).children(|ui| {
                            if self.ext_qr_session.is_some() {
                                if ui.button("扫码中…").outline().small().clicked() {
                                    self.cancel_weread_qr();
                                }
                            } else if ui.button("微信扫码").primary().small().clicked() {
                                self.start_weread_qr_login();
                            }
                            if ui.button("Cookie 导入").outline().small().clicked() {
                                self.ext_show_cookie_input = !self.ext_show_cookie_input;
                            }
                            if ui.button("导入笔记文件").outline().small().clicked() {
                                ui.show_file_dialog(
                                    "weread_notes_dialog",
                                    FileDialog::open_files()
                                        .title("选择微信读书导出的笔记文本/Markdown 文件")
                                        .filter("文本 / Markdown", &["txt", "md"]),
                                );
                            }
                            if wr_logged && ui.button("清除登录").ghost().small().clicked() {
                                self.clear_weread_login();
                            }
                        });
                    });
                });

                // Cookie 输入行（固定高度 44）
                if self.ext_show_cookie_input {
                    ui.row().w(inner_w).h(44.0).bg(surf).rounded(8).p(6).items_center().gap(8.0).children(|ui| {
                        let input_w = (inner_w - 250.0).max(240.0);
                        ui.text_input(&mut self.ext_cookie_buf)
                            .placeholder("粘贴 weread.qq.com 的 Cookie（如 wr_skey=...; wr_vid=...）")
                            .password()
                            .w(input_w)
                            .small();
                        if ui.button("确认并同步").primary().small().clicked() {
                            let c = self.ext_cookie_buf.trim().to_string();
                            if !c.is_empty() {
                                self.start_weread_cookie_sync(Some(c));
                                self.ext_cookie_buf.clear();
                                self.ext_show_cookie_input = false;
                            } else {
                                self.toast("请先粘贴 Cookie");
                            }
                        }
                        if ui.button("取消").ghost().small().clicked() {
                            self.ext_cookie_buf.clear();
                            self.ext_show_cookie_input = false;
                        }
                    });
                }

                // 二维码面板（固定高度 174 = 12*2 + 150）
                if qr_visible {
                    ui.row().w(inner_w).h(174.0).bg(surf).rounded(10).p(12).items_center().gap(18.0).children(|ui| {
                        if let Some(bmp) = &self.ext_qr_bitmap {
                            ui.image(bmp).size(150.0, 150.0).alt("微信读书登录二维码");
                        } else {
                            ui.column().w(150.0).h(150.0).items_center().justify_center().bg(muted_bg).rounded(8).children(|ui| {
                                ui.text("二维码加载中…").text_size(12).text_color(muted_fg);
                            });
                        }
                        let info_w = (inner_w - 210.0).max(240.0);
                        ui.column().w(info_w).gap(8.0).children(|ui| {
                            ui.text("微信扫码登录微信读书").font_medium().text_size(15).text_color(fg);
                            ui.text(if self.ext_qr_status.is_empty() { "请用微信扫码" } else { &self.ext_qr_status }).text_size(13).text_color(accent).w(info_w).truncate();
                            ui.text("用于拉取你的书架、划线与批注。登录态只保存在本机。").text_size(12).text_color(muted_fg).w(info_w);
                            if ui.button("取消扫码").outline().small().clicked() {
                                self.cancel_weread_qr();
                            }
                        });
                    });
                }

                // 筛选与搜索行（固定高度 30）
                ui.row().w(inner_w).h(30.0).items_center().gap(8.0).children(|ui| {
                    for (idx, label) in [(0u8, "全部"), (1u8, "苹果图书"), (2u8, "微信读书")] {
                        let b = if self.ext_source_filter == idx {
                            ui.button(label).primary().small()
                        } else {
                            ui.button(label).ghost().small()
                        };
                        if b.clicked() {
                            self.ext_source_filter = idx;
                            self.ext_selected_group = None;
                        }
                    }
                    let sr = ui.text_input(&mut self.ext_query).placeholder("搜索书名或划线原文…").w(240.0).response();
                    self.text_input_focused = self.text_input_focused || sr.focused();
                    let groups = build_merged_groups(&self.ext_store, self.ext_source_filter_opt(), &self.ext_query);
                    ui.text(format!("{} 个书目", groups.len())).text_size(12).text_color(muted_fg);
                });

                // 主体两列（显式 Fixed 高度 main_h，scroll 也用精确数值高，绝不塌缩）
                let left_w = (inner_w * 0.36).clamp(290.0, 390.0).floor();
                let right_w = (inner_w - left_w - 12.0).max(300.0).floor();
                let sf = self.ext_source_filter_opt();
                let q = self.ext_query.clone();
                let groups = build_merged_groups(&self.ext_store, sf, &q);
                let selected_key = self.ext_selected_group.clone();

                ui.row().w(inner_w).h(main_h).gap(12.0).children(|ui| {
                    ui.column().w(left_w).h(main_h).bg(surf).rounded(10).p(8).gap(6).children(|ui| {
                        ui.row().w(left_w - 16.0).h(24.0).items_center().justify_between().children(|ui| {
                            ui.text("书目与阅读进度").font_medium().text_size(13).text_color(fg);
                            if self.ext_selected_group.is_some() {
                                if ui.button("看全部").ghost().small().clicked() {
                                    self.ext_selected_group = None;
                                }
                            }
                        });
                        let scroll_w = (left_w - 16.0).max(200.0);
                        let scroll_h = (main_h - 16.0 - 24.0 - 6.0).max(140.0);
                        ui.scroll().w(scroll_w).h(scroll_h).children(|ui| {
                            ui.column().w(scroll_w).gap(6.0).children(|ui| {
                                if groups.is_empty() {
                                    ui.text("暂无可显示书目").text_size(12).text_color(muted_fg).w(scroll_w - 20.0);
                                }
                                let main_groups: Vec<_> = groups.iter().filter(|g| g.sources.iter().any(|s| s.progress_known)).collect();
                                let extra_groups: Vec<_> = groups.iter().filter(|g| !g.sources.iter().any(|s| s.progress_known)).collect();
                                if main_groups.is_empty() && extra_groups.is_empty() {
                                    ui.text("暂无可显示书目").text_size(12).text_color(muted_fg).w(scroll_w - 20.0);
                                }
                                for g in main_groups.into_iter().take(120) {
                                    draw_group_card(self, ui, g, left_w, surf, muted_bg, fg, muted_fg, &selected_key);
                                }
                                if !extra_groups.is_empty() {
                                    let extra_notes: usize = extra_groups.iter().map(|g| g.note_count).sum();
                                    let btn_lbl = if self.ext_show_cloud_books {
                                        format!("收起云端历史书目（{} 本）", extra_groups.len())
                                    } else {
                                        format!("展开云端历史书目 {} 本 · {} 条", extra_groups.len(), extra_notes)
                                    };
                                    if ui.button(btn_lbl).ghost().small().w(scroll_w - 34.0).clicked() {
                                        self.ext_show_cloud_books = !self.ext_show_cloud_books;
                                    }
                                    if self.ext_show_cloud_books {
                                        for g in extra_groups.iter().take(120) {
                                            draw_group_card(self, ui, g, left_w, surf, muted_bg, fg, muted_fg, &selected_key);
                                        }
                                    }
                                }
                            });
                        });
                    });

                    ui.column().w(right_w).h(main_h).bg(surf).rounded(10).p(10).gap(8).children(|ui| {
                        let header = if let Some(k) = &selected_key {
                            let title = groups.iter().find(|g| &g.key == k).map(|g| g.title.clone()).unwrap_or_else(|| "所选书目".into());
                            format!("笔记 · {}", trunc(&title, 22))
                        } else {
                            "两平台合并笔记（最新优先）".to_string()
                        };
                        ui.text(header).font_medium().text_size(13).text_color(fg).w(right_w - 20.0).truncate();

                        let notes: Vec<ExternalNote> = if let Some(k) = &selected_key {
                            notes_for_group(&self.ext_store, k, sf, &q)
                        } else {
                            let ql = q.trim().to_lowercase();
                            self.ext_store
                                .notes
                                .iter()
                                .filter(|n| {
                                    if sf.map(|s| n.source != s).unwrap_or(false) {
                                        return false;
                                    }
                                    if !ql.is_empty() {
                                        return n.text.to_lowercase().contains(&ql) || n.note.to_lowercase().contains(&ql) || n.book_title.to_lowercase().contains(&ql);
                                    }
                                    true
                                })
                                .take(400)
                                .cloned()
                                .collect()
                        };

                        let scroll_w = (right_w - 20.0).max(240.0);
                        let note_inner_w = (scroll_w - 20.0).max(200.0);
                        let scroll_h = (main_h - 20.0 - 24.0 - 8.0).max(140.0);
                        ui.scroll().w(scroll_w).h(scroll_h).children(|ui| {
                            ui.column().w(scroll_w).gap(8.0).children(|ui| {
                                if notes.is_empty() {
                                    ui.column().w(note_inner_w).py(16.0).gap(6.0).children(|ui| {
                                        ui.text("暂无匹配笔记").text_size(13).text_color(muted_fg);
                                        ui.text("同步苹果图书、扫码微信读书或导入笔记文件后，这里会把两边的划线与批注放在一起看。").text_size(12).text_color(muted_fg).w(note_inner_w);
                                    });
                                }
                                for n in &notes {
                                    let title_short = if n.book_title.starts_with("未下载书目 · ") { "云端历史书目（未下载到本机）".to_string() } else { trunc(&n.book_title, 20) };
                                    let kind = n.kind_label.clone();
                                    let date = n.date_str.clone();
                                    let meta_color = if n.source == SyncSource::AppleBooks { Color::hex(0x3B82F6) } else { Color::hex(0x16A34A) };
                                    let dot_color = apple_hl_color(n.color_idx);
                                    ui.column().w(note_inner_w).bg(muted_bg.alpha(0.55)).rounded(8).p(10).gap(6).children(|ui| {
                                        ui.row().w(note_inner_w - 20.0).items_center().justify_between().children(|ui| {
                                            ui.row().items_center().gap(6.0).children(|ui| {
                                                ui.text("●").text_size(10).text_color(dot_color);
                                                ui.text(n.source.label()).text_size(11).text_color(meta_color);
                                                ui.text(title_short).text_size(11).text_color(muted_fg).truncate();
                                                if kind == "批注" {
                                                    ui.text("批注").text_size(10).text_color(accent);
                                                }
                                            });
                                            ui.text(date).text_size(11).text_color(muted_fg);
                                        });
                                        if !n.text.is_empty() {
                                            ui.text(&n.text).text_size(13).text_color(fg).w(note_inner_w - 20.0);
                                        }
                                        if !n.note.is_empty() {
                                            ui.column().w(note_inner_w - 20.0).bg(surf).rounded(6).p(7).children(|ui| {
                                                ui.text(format!("批注：{}", n.note)).text_size(12).text_color(muted_fg).w(note_inner_w - 34.0);
                                            });
                                        }
                                    });
                                }
                            });
                        });
                    });
                });
            });
        });
    }
}

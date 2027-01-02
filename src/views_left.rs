//! 左栏（目录 / 书架切换）与书架首页。

use std::time::Duration;

use cpui::Ui;

use crate::state::{LeftTab, ReaderApp};
use crate::ui_kit::{section_label, truncate_chars, trigger_open_dialog};

impl ReaderApp {
    pub(crate) fn draw_left_sidebar(&mut self, ui: &mut Ui<'_>) {
        let surf = ui.theme().surface;
        let toc = self.book.as_ref().map(|b| b.toc.clone()).unwrap_or_default();
        let cur_page = self.page_index;
        let cur_idx = toc.iter().rposition(|t| t.page <= cur_page).unwrap_or(0);
        let bookmarks = self.current_bookmarks();
        let bookmarks_open = self.bookmarks_open;

        let mut open_book_id: Option<String> = None;
        let mut jump_page: Option<usize> = None;
        let mut toggle_bm_section = false;

        ui.column().w(236.0).h_fill().bg(surf).px(10.0).pt(10.0).pb(10.0).gap(8.0).children(|ui| {
            let prev = self.left_tab;
            ui.segmented(&mut self.left_tab).w_fill().small().children(|g| {
                g.item(LeftTab::Toc, "目录");
                g.item(LeftTab::Books, "书架");
            });
            let _ = prev;

            if self.left_tab == LeftTab::Toc {
                if toc.is_empty() {
                    ui.column().px(4.0).pt(10.0).children(|ui| {
                        section_label(ui, "本书未提供目录书签");
                    });
                } else {
                    let mut sel = cur_idx;
                    let mut bm_hit: Option<usize> = None;
                    ui.scroll().w_fill().h_fill().gap(2.0).children(|ui| {
                        if !bookmarks.is_empty() {
                            if ui.button(format!("书签（{}） {}", bookmarks.len(), if bookmarks_open { "▾" } else { "▸" }))
                                .ghost().small().w_fill()
                                .response().clicked()
                            {
                                toggle_bm_section = true;
                            }
                            if bookmarks_open {
                                for b in &bookmarks {
                                    let r = ui.button(format!("第 {} 页", b.page + 1)).ghost().small().w_fill().response();
                                    ui.tooltip(&r, b.label.clone());
                                    if r.clicked() {
                                        bm_hit = Some(b.page);
                                    }
                                }
                            }
                            ui.column().h(6.0).w_fill().children(|_| {});
                        }

                        for (i, item) in toc.iter().enumerate() {
                            let indent = "　".repeat(item.depth.min(3));
                            ui.sidebar_item(&mut sel, i, format!("{indent}{}", item.title));
                        }
                    });
                    if sel != cur_idx && sel < toc.len() {
                        jump_page = Some(toc[sel].page);
                    }
                    if bm_hit.is_some() {
                        jump_page = bm_hit;
                    }
                }
            } else {
                if ui.button("+ 导入 PDF / EPUB").outline().small().w_fill().clicked() {
                    trigger_open_dialog(ui);
                }
                let lib = self.library.clone();
                ui.scroll().w_fill().h_fill().gap(6.0).children(|ui| {
                    for e in &lib {
                        let is_cur = self.current_entry_id().as_deref() == Some(e.id.as_str());
                        let bg = if is_cur { ui.theme().muted } else { surf };
                        ui.column().w_fill().bg(bg).rounded(8.0).p(8.0).gap(5.0).children(|ui| {
                            ui.text(&e.title).text_size(13).font_medium().w_fill().truncate();
                            ui.text(format!("{} · 读到第 {} 页", e.format.label(), e.last_page + 1))
                                .text_size(12).muted().w_fill();
                            let label = if is_cur { "正在阅读" } else { "打开阅读" };
                            if ui.button(label).outline().small().w_fill().disabled(is_cur).clicked() {
                                open_book_id = Some(e.id.clone());
                            }
                        });
                    }
                });
            }
        });

        if toggle_bm_section {
            self.bookmarks_open = !self.bookmarks_open;
        }
        if let Some(p) = jump_page {
            self.go_to_page(p, false);
        }
        if let Some(id) = open_book_id {
            self.open_library_entry(&id);
        }
    }

    pub(crate) fn draw_shelf_page(&mut self, ui: &mut Ui<'_>) {
        let bg = ui.theme().background;
        let surf = ui.theme().surface;
        let muted = ui.theme().muted;
        // 预解码需要的封面（缓存进 self.shelf_covers）
        let lib = self.library.clone();
        for e in lib.iter().take(30) {
            if !self.shelf_covers.contains_key(&e.id) {
                if let Some(p) = &e.cover_png {
                    if let Ok(bytes) = std::fs::read(p) {
                        if let Ok(bmp) = cpui::Bitmap::from_png(&bytes) {
                            self.shelf_covers.insert(e.id.clone(), bmp);
                        }
                    }
                }
            }
        }

        let mut open_id: Option<String> = None;
        let mut remove_id: Option<String> = None;
        let mut trash_id: Option<String> = None;
        let mut delete_prompt_for: Option<String> = None;
        let mut undo_remove_now = false;
        // 按规范路径去重显示（防止旧库同一路径多卡片重复）
        let mut seen_paths = std::collections::HashSet::new();
        let lib: Vec<_> = lib.into_iter().filter(|e| seen_paths.insert(e.path.clone())).collect();

        ui.column().w_fill().h_fill().bg(bg).children(|ui| {
            self.draw_update_banner(ui);
            let bar = ui.title_bar_insets();
            ui.row().w_fill().pl(bar.left + 28.0).pr(bar.right + 28.0).pt(bar.height.max(20.0)).pb(12.0).items_center().justify_between().drag_window().children(|ui| {
                ui.column().gap(4.0).children(|ui| {
                    let fg0 = ui.theme().foreground;
                    ui.text("阅伴 FxRbook").font_bold().text_size(26).text_color(fg0);
                    ui.text("PDF / EPUB 阅读 · 多角色伴读 · 随读翻译").text_size(13).muted();
                });
                ui.row().gap(10.0).items_center().children(|ui| {
                    if ui.button("Z-Library 找书").outline().small().clicked() {
                        self.open_zlib_page();
                    }
                    if ui.button("笔记同步").outline().small().clicked() {
                        self.open_sync_page();
                    }
                    if ui.button("设置").outline().small().clicked() {
                        self.open_settings_page();
                    }
                    if ui.button("导入 PDF / EPUB").primary().clicked() {
                        trigger_open_dialog(ui);
                    }
                });
            });

            ui.row().w_fill().pl(bar.left + 28.0).pr(bar.right + 28.0).pb(10.0).items_center().justify_between().children(|ui| {
                ui.text("拖入 PDF / EPUB 导入 · 内置示例可直接朗读翻译").text_size(13).muted();
                ui.row().items_center().gap(6.0).children(|ui| {
                    let is_list = self.settings.library_list_view;
                    let b1 = if !is_list { ui.button("网格").primary().small().w(52.0) } else { ui.button("网格").outline().small().w(52.0) };
                    if b1.clicked() && is_list {
                        self.settings.library_list_view = false;
                        self.save_settings_now();
                    }
                    let b2 = if is_list { ui.button("列表").primary().small().w(52.0) } else { ui.button("列表").outline().small().w(52.0) };
                    if b2.clicked() && !is_list {
                        self.settings.library_list_view = true;
                        self.save_settings_now();
                    }
                });
            });

            if self.can_undo_remove_book() {
                let hint_t = self.removed_book_title_hint();
                let mfg_u = ui.theme().muted_foreground;
                ui.row().w_fill().px(28.0).pb(8.0).justify_center().children(|ui| {
                    ui.row().bg(surf).rounded(16.0).px(14.0).py(5.0).items_center().gap(10.0).children(|ui| {
                        ui.text(format!("已移除《{}》（原文件保留）", crate::ui_kit::truncate_chars(&hint_t, 14))).text_size(12).text_color(mfg_u);
                        if ui.button("撤销").outline().small().clicked() {
                            undo_remove_now = true;
                        }
                    });
                });
            }

            if self.settings.library_list_view {
                let list_h = (self.last_viewport.1 - 190.0).clamp(240.0, 1100.0);
                // 与上方工具栏左右完全对齐（右缘直达「网格/列表」切换按钮正下方，不再缩进留出空黑洞）
                let outer_w = (self.last_viewport.0 - (bar.left + bar.right) - 56.0).max(640.0);
                let row_inner = (outer_w - 12.0).floor();
                let avail = (row_inner - 24.0).floor();
                let btns_w = 124.0; // 58 + 8 + 58 两个等宽小按钮
                let prog_w = 100.0;
                let author_w = (avail * 0.25).clamp(120.0, 240.0).floor();
                let title_w = (avail - btns_w - prog_w - author_w).max(200.0);
                ui.row().w_fill().h(list_h).pl(bar.left + 28.0).pr(bar.right + 28.0).children(|ui| {
                    ui.column().w(outer_w).children(|ui| {
                        ui.scroll().w(row_inner).h(list_h).children(|ui| {
                            ui.column().w(row_inner).gap(6.0).children(|ui| {
                                for e in lib.iter().take(100) {
                                    let mfg2 = ui.theme().muted_foreground;
                                    let mut ctx_act: u8 = 0;
                                    let (_, row_r) = ui.row().w(row_inner).h(66.0).bg(surf).rounded(8).px(12.0).items_center().gap(0.0).children_with_response(|ui| {
                                        // 列 1：封面缩略图 + 书名 / 格式（固定宽）
                                        ui.row().w(title_w).items_center().gap(10.0).children(|ui| {
                                            ui.column().w(32.0).h(44.0).justify_center().items_center().children(|ui| {
                                                if let Some(bmp) = self.shelf_covers.get(&e.id).cloned() {
                                                    ui.image(&bmp).size(30.0, 42.0).alt(format!("{} 封面", e.title));
                                                } else {
                                                    ui.column().w(30.0).h(42.0).bg(muted).rounded(4).justify_center().items_center().children(|ui| {
                                                        ui.text(e.format.label()).text_size(9).muted();
                                                    });
                                                }
                                            });
                                            ui.column().w(title_w - 42.0).gap(3.0).children(|ui| {
                                                ui.text(&e.title).font_medium().text_size(14).w(title_w - 42.0).truncate();
                                                ui.text(e.format.label()).text_size(11).muted();
                                            });
                                        });
                                        // 列 2：作者（固定宽左对齐）
                                        ui.column().w(author_w).children(|ui| {
                                            ui.text(if e.author.trim().is_empty() { "—" } else { e.author.as_str() }).text_size(12).text_color(mfg2).w(author_w - 12.0).truncate();
                                        });
                                        // 列 3：进度（固定宽左对齐）
                                        let st_txt = if e.last_page == 0 { "未开始".to_string() } else if e.total_pages > 0 && e.last_page + 1 >= e.total_pages { "已读完".to_string() } else { format!("在读 · {}%", (e.progress_fraction() * 100.0).round() as u32) };
                                        ui.column().w(prog_w).children(|ui| {
                                            ui.text(st_txt).text_size(12).text_color(mfg2).w(prog_w - 8.0);
                                        });
                                        // 列 4：固定等宽双按钮（阅读 / 删除 均 58pt 宽）
                                        ui.row().w(btns_w).items_center().justify_end().gap(8.0).children(|ui| {
                                            if ui.button("阅读").outline().small().w(58.0).clicked() {
                                                open_id = Some(e.id.clone());
                                            }
                                            if ui.button("删除").outline().small().w(58.0).clicked() {
                                                delete_prompt_for = Some(e.id.clone());
                                            }
                                        });
                                    });
                                    ui.context_menu(&row_r).children(|ui| {
                                        if ui.menu_item("打开阅读").clicked() { ctx_act = 1; }
                                        if ui.menu_item("仅从书架移除（保留原文件）").clicked() { ctx_act = 2; }
                                        if ui.menu_item("移到废纸篓（含原文件）").danger().clicked() { ctx_act = 3; }
                                    });
                                    if ctx_act == 1 { open_id = Some(e.id.clone()); }
                                    if ctx_act == 2 { remove_id = Some(e.id.clone()); }
                                    if ctx_act == 3 { trash_id = Some(e.id.clone()); }
                                }
                            });
                        });
                    });
                });
            } else {
                let mfg2_shelf = ui.theme().muted_foreground;
                ui.scroll().w_fill().h_fill().children(|ui| {
                    ui.flow().w_fill().gap(18.0).px(30.0).py(6.0).children(|ui| {
                        for e in lib.iter().take(40) {
                            let cover = self.shelf_covers.get(&e.id).cloned();
                            let mut ctx_act: u8 = 0;
                            let (_, card_r) = ui.column().w(196.0).bg(surf).rounded(12.0).p(12.0).gap(6.0).children_with_response(|ui| {
                                let cov_open = ui.column().w(172.0).h(226.0).justify_center().items_center().children_with_response(|ui| {
                                    if let Some(bmp) = cover {
                                        ui.image(&bmp).size(168.0, 222.0).alt(format!("{} 封面", e.title));
                                    } else {
                                        ui.column().w(168.0).h(222.0).bg(muted).rounded(8.0).justify_center().items_center().gap(6.0).children(|ui| {
                                            ui.text(e.format.label()).font_bold().text_size(26).muted();
                                            ui.text(truncate_chars(&e.title, 10)).text_size(12).muted();
                                        });
                                    }
                                }).1;
                                if cov_open.clicked() {
                                    open_id = Some(e.id.clone());
                                }

                                ui.text(&e.title).font_medium().text_size(14).line_height(20).w(172.0).truncate();
                                let prog_txt = if e.last_page == 0 {
                                    "未开始".to_string()
                                } else if e.total_pages > 0 && e.last_page + 1 >= e.total_pages {
                                    "已读完".to_string()
                                } else {
                                    format!("在读 · {}%", (e.progress_fraction() * 100.0).round() as u32)
                                };
                                ui.text(prog_txt).text_size(12).muted().w(172.0);
                                ui.row().w(172.0).items_center().justify_between().gap(6.0).children(|ui| {
                                    if ui.button("阅读").outline().small().w(82.0).clicked() {
                                        open_id = Some(e.id.clone());
                                    }
                                    if ui.button("删除").outline().small().w(82.0).clicked() {
                                        delete_prompt_for = Some(e.id.clone());
                                    }
                                });
                            });
                            ui.context_menu(&card_r).children(|ui| {
                                if ui.menu_item("打开阅读").clicked() { ctx_act = 1; }
                                if ui.menu_item("仅从书架移除（保留原文件）").clicked() { ctx_act = 2; }
                                if ui.menu_item("移到废纸篓（含原文件）").danger().clicked() { ctx_act = 3; }
                            });
                            if ctx_act == 1 { open_id = Some(e.id.clone()); }
                            if ctx_act == 2 { remove_id = Some(e.id.clone()); }
                            if ctx_act == 3 { trash_id = Some(e.id.clone()); }
                        }

                        ui.column().w(196.0).h(350.0).bg(surf).rounded(12.0).p(12.0).gap(10.0).justify_center().items_center().children(|ui| {
                            ui.text("添加新书").font_medium().text_size(14).text_color(mfg2_shelf).w(160.0);
                            if ui.button("选择文件…").primary().small().w(160.0).clicked() {
                                trigger_open_dialog(ui);
                            }
                        });
                    });
                });
            }
        });

        // 所有增删/撤销动作统一在绘制结束后执行，绝不在 UI 构建中途修改书架数组
        if undo_remove_now {
            self.undo_remove_book();
        }
        if let Some(id) = remove_id {
            self.remove_book_from_shelf(&id);
        }
        if let Some(id) = trash_id {
            if let Err(e) = self.move_book_to_trash_and_remove(&id) {
                self.toast(&e);
            }
        }
        if let Some(pid) = delete_prompt_for {
            self.delete_prompt_entry_id = Some(pid);
        }
        self.draw_delete_confirm_dialog(ui);

        if let Some(id) = open_id {
            self.open_library_entry(&id);
        }
        // 让进度/封面异步状态平滑刷新
        ui.request_repaint_after(Duration::from_millis(500));
    }

    fn draw_delete_confirm_dialog(&mut self, ui: &mut Ui<'_>) {
        let Some(entry_id) = self.delete_prompt_entry_id.clone() else { return };
        let title = self.library.iter().find(|e| e.id == entry_id).map(|e| e.title.clone()).unwrap_or_else(|| "这本书".to_string());
        let win_w = self.last_viewport.0.max(480.0);
        let win_h = self.last_viewport.1.max(420.0);
        let card_bg = self.settings.paper_theme.card_bg();
        let fg = ui.theme().foreground;
        let muted_fg = ui.theme().muted_foreground;

        let mut cancel = false;
        let mut do_trash = false;
        let mut do_shelf_only = false;

        let (_, bg_r) = ui.overlay(cpui::Place::At(0.0, 0.0)).w(win_w).h(win_h).children_with_response(|ui| {
            ui.column().w(win_w).h(win_h).children(|_| {});
        });
        let px_x = ((win_w - 360.0) / 2.0).max(16.0);
        let px_y = ((win_h - 230.0) / 2.0).max(40.0);
        ui.overlay(cpui::Place::At(px_x, px_y)).w(360.0).children(|ui| {
            ui.column().w(360.0).bg(card_bg).rounded(14.0).p(16.0).gap(12.0).children(|ui| {
                ui.text(format!("删除《{}》", crate::ui_kit::truncate_chars(&title, 16))).font_medium().text_size(15).text_color(fg);
                ui.text("原文件要一起删除，就选「移入废纸篓」（系统回收站可还原）；只想整理书架就选「仅从书架移除」。").text_size(12).text_color(muted_fg).w(328.0);
                ui.row().w(328.0).items_center().gap(8.0).children(|ui| {
                    if ui.button("移入废纸篓").danger().small().w(130.0).clicked() {
                        do_trash = true;
                    }
                    if ui.button("仅从书架移除").outline().small().w(130.0).clicked() {
                        do_shelf_only = true;
                    }
                    if ui.button("取消").ghost().small().w(56.0).clicked() {
                        cancel = true;
                    }
                });
                ui.text("废纸篓删除不硬清除磁盘数据，随时可在 macOS 废纸篓中还原").text_size(11).text_color(muted_fg);
            });
        });
        let outside_card = if bg_r.clicked() {
            match ui.pointer() {
                Some((mx, my)) => !(mx >= px_x && mx <= px_x + 360.0 && my >= px_y && my <= px_y + 230.0),
                None => true,
            }
        } else { false };
        if ui.take_key(cpui::Key::Escape) || cancel || outside_card {
            self.delete_prompt_entry_id = None;
            return;
        }
        if do_shelf_only {
            self.delete_prompt_entry_id = None;
            self.remove_book_from_shelf(&entry_id);
        } else if do_trash {
            self.delete_prompt_entry_id = None;
            if let Err(e) = self.move_book_to_trash_and_remove(&entry_id) {
                self.toast(&e);
            }
        }
    }
}

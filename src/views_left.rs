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

            if self.settings.library_list_view {
                let list_h = (self.last_viewport.1 - 178.0).clamp(240.0, 1100.0);
                let row_w = (self.last_viewport.0 - 72.0).clamp(700.0, 1180.0);
                let row_inner = (row_w - 14.0).floor();
                ui.row().w_fill().h(list_h).px(28.0).children(|ui| {
                    ui.column().w(row_w).children(|ui| {
                        ui.scroll().w(row_w).h(list_h).children(|ui| {
                            ui.column().w(row_inner).gap(4.0).children(|ui| {
                                for e in lib.iter().take(100) {
                                    let mfg2 = ui.theme().muted_foreground;
                                    ui.row().w(row_inner).h(64.0).bg(surf).rounded(8).px(12.0).items_center().justify_between().gap(10.0).children(|ui| {
                                        ui.row().items_center().gap(12.0).children(|ui| {
                                            if let Some(bmp) = self.shelf_covers.get(&e.id).cloned() {
                                                ui.image(&bmp).size(34.0, 46.0).alt(format!("{} 封面", e.title));
                                            } else {
                                                ui.column().w(34.0).h(46.0).bg(muted).rounded(4).justify_center().items_center().children(|ui| {
                                                    ui.text(e.format.label()).text_size(10).muted();
                                                });
                                            }
                                            ui.column().gap(3.0).children(|ui| {
                                                ui.text(truncate_chars(&e.title, 28)).font_medium().text_size(14).w(250.0).truncate();
                                                ui.text(e.format.label()).text_size(12).muted();
                                            });
                                        });
                                        ui.text(truncate_chars(&e.author, 12)).text_size(12).text_color(mfg2).w(130.0).truncate();
                                        let st_txt = if e.last_page == 0 { "未开始".to_string() } else if e.total_pages > 0 && e.last_page + 1 >= e.total_pages { "已读完".to_string() } else { format!("在读 · {}%", (e.progress_fraction() * 100.0).round() as u32) };
                                        ui.text(st_txt).text_size(12).text_color(mfg2).w(76.0);
                                        if ui.button(if e.last_page > 0 { "继续阅读" } else { "打开阅读" }).outline().small().w(84.0).clicked() {
                                            open_id = Some(e.id.clone());
                                        }
                                    });
                                }
                            });
                        });
                    });
                });
            } else {
            ui.scroll().w_fill().h_fill().children(|ui| {
                ui.flow().w_fill().gap(20.0).px(30.0).py(6.0).children(|ui| {
                    for e in lib.iter().take(30) {
                        let cover = self.shelf_covers.get(&e.id).cloned();
                        ui.column().w(204.0).bg(surf).rounded(12.0).p(14.0).gap(8.0).children(|ui| {
                            if let Some(bmp) = cover {
                                ui.row().w(176.0).h(234.0).justify_center().items_center().children(|ui| {
                                    ui.image(&bmp).size(176.0, 234.0).alt(format!("{} 封面", e.title));
                                });
                            } else {
                                ui.column().w(176.0).h(234.0).bg(muted).rounded(8.0).justify_center().items_center().gap(8.0).children(|ui| {
                                    ui.text(e.format.label()).font_bold().text_size(30).muted();
                                    ui.text(truncate_chars(&e.title, 10)).text_size(13).muted();
                                });
                            }
                            ui.text(&e.title).font_medium().text_size(14).line_height(20).w_fill().truncate();
                            let author_or_fmt = if e.author.trim().is_empty() {
                                format!("{} · {} 页", e.format.label(), e.total_pages.max(1))
                            } else {
                                format!("{} · {}", e.format.label(), truncate_chars(&e.author, 10))
                            };
                            ui.text(author_or_fmt).text_size(12).muted().w_fill().truncate();
                            ui.progress(e.progress_fraction() as f64).w(176.0);
                            ui.text(format!("进度 {}% · 第 {} 页", (e.progress_fraction() * 100.0).round() as u32, e.last_page + 1))
                                .text_size(12).muted();
                            if ui.button(if e.last_page > 0 { "继续阅读" } else { "打开阅读" }).outline().w(176.0).clicked() {
                                open_id = Some(e.id.clone());
                            }
                        });
                    }

                    // 末尾加一张「导入新书」普通卡片，入口直观
                    ui.column().w(204.0).bg(surf).rounded(12.0).p(14.0).gap(12.0).justify_center().items_center().children(|ui| {
                        ui.column().h(120.0).w_fill().children(|_| {});
                        let mfg = ui.theme().muted_foreground;
                        ui.text("添加你自己的书").font_medium().text_size(14).text_color(mfg);
                        ui.text("PDF / EPUB").text_size(12).muted();
                        if ui.button("选择文件…").primary().w(176.0).clicked() {
                            trigger_open_dialog(ui);
                        }
                        ui.column().h(40.0).w_fill().children(|_| {});
                    });
                });
            });
            }
        });

        if let Some(id) = open_id {
            self.open_library_entry(&id);
        }
        // 让进度/封面异步状态平滑刷新
        ui.request_repaint_after(Duration::from_millis(500));
    }
}

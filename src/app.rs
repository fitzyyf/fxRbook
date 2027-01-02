//! CPUI 应用外壳：顶栏工具条、三栏阅读布局、书架首页、快捷键与文件对话框。

use std::time::Duration;

use cpui::{App, Appearance, FileDialogOutcome, IconName, Key, Options, Shortcut, Ui};

use crate::model::BookFormat;
use crate::state::ReaderApp;
use crate::theme::{self, PaperTheme};
use crate::ui_kit::trigger_open_dialog;

impl ReaderApp {
    fn draw_top_bar(&mut self, ui: &mut Ui<'_>) {
        let surf = ui.theme().surface;
        let is_pdf = self.book.as_ref().map(|b| b.format == BookFormat::Pdf).unwrap_or(false);
        let title = self.book.as_ref().map(|b| b.title.clone()).unwrap_or_default();
        let bookmarked = self.is_bookmarked_current_page();
        let show_left = self.show_left;
        let show_right = self.show_right;
        let font_size_u = self.settings.font_size.round() as i32;
        let pdf_zoom_pct = (self.pdf_zoom * 100.0).round() as i32;
        let has_hits = !self.search_hits.is_empty();
        let search_count_txt = if self.search_active {
            "搜索中…".to_string()
        } else if has_hits {
            format!("{}/{}", self.search_cursor + 1, self.search_hits.len())
        } else if !self.search_query.trim().is_empty() {
            "0 结果".to_string()
        } else {
            String::new()
        };
        let has_search_meta = !search_count_txt.is_empty() || has_hits || self.search_active;

        let mut paper_sel = self.settings.paper_theme;
        let paper_opts: Vec<(PaperTheme, &str)> = PaperTheme::all().iter().map(|p| (*p, p.label())).collect();
        let mut pdf_mode_idx = if self.settings.pdf_text_mode { 1usize } else { 0usize };

        // 融合标题栏：根据系统红绿灯占位 insets 左避让；.drag_window() 让空白处可拖动/双击缩放
        let bar = ui.title_bar_insets();
        let left_pad = bar.left + 12.0;
        let right_pad = bar.right + 12.0;
        let bar_h = bar.height.max(48.0);

        let (ww, _) = ui.window_size();
        let win_w = if ww > 400.0 { ww } else { self.last_viewport.0.max(960.0) };
        let inner_w = (win_w - left_pad - right_pad).max(560.0);
        let mid_w = if is_pdf { 322.0 } else { 260.0 };
        let search_extra = if has_search_meta { 92.0 } else { 0.0 };
        let right_w = 296.0 + search_extra;
        let left_w = (inner_w - 20.0 - mid_w - right_w).max(220.0);
        let title_w = (left_w - 132.0).clamp(60.0, 300.0);

        ui.row().w(win_w).h(bar_h).bg(surf).pl(left_pad).pr(right_pad).items_center().gap(10.0).drag_window().children(|ui| {
            // 左：目录 / 书架 / 单行书名（整行高度内垂直居中）
            ui.row().w(left_w).items_center().gap(8.0).children(|ui| {
                let lbtn = if show_left {
                    ui.button("目录").outline().small().w(62.0).icon(IconName::List)
                } else {
                    ui.button("目录").ghost().small().w(62.0).icon(IconName::List)
                };
                if lbtn.clicked() {
                    self.show_left = !self.show_left;
                    self.settings.show_left_toc = self.show_left;
                    self.save_settings_now();
                }
                if ui.button("书架").ghost().small().w(54.0).clicked() {
                    self.close_to_library();
                }
                let tr = ui.text(title.clone()).font_medium().text_size(14).w(title_w).truncate().response();
                ui.tooltip(&tr, title.clone());
            });

            // 中：版式 / 字号或缩放 / 纸张
            ui.row().w(mid_w).items_center().gap(6.0).children(|ui| {
                if is_pdf {
                    let prev = pdf_mode_idx;
                    ui.segmented(&mut pdf_mode_idx).small().children(|g| {
                        g.item(0, "原版");
                        g.item(1, "文本");
                    });
                    if pdf_mode_idx != prev {
                        self.settings.pdf_text_mode = pdf_mode_idx == 1;
                        self.save_settings_now();
                    }
                }

                if ui.button("A-").outline().small().clicked() {
                    if is_pdf && !self.settings.pdf_text_mode {
                        self.adjust_pdf_zoom(-0.1);
                    } else {
                        self.settings.font_size = (self.settings.font_size - 1.0).max(13.0);
                        self.save_settings_now();
                    }
                }
                ui.text(if is_pdf && !self.settings.pdf_text_mode { format!("{pdf_zoom_pct}%") } else { format!("{font_size_u}") })
                    .text_size(12).muted();
                if ui.button("A+").outline().small().clicked() {
                    if is_pdf && !self.settings.pdf_text_mode {
                        self.adjust_pdf_zoom(0.1);
                    } else {
                        self.settings.font_size = (self.settings.font_size + 1.0).min(32.0);
                        self.save_settings_now();
                    }
                }

                if ui.select(&mut paper_sel, &paper_opts).small().w(80.0).response().changed() {
                    self.settings.paper_theme = paper_sel;
                    self.save_settings_now();
                }
                if !is_pdf || self.settings.pdf_text_mode {
                    let fm = self.settings.focus_mode;
                    let (flbl, ftip) = match fm {
                        1 => ("淡化", "专注：周边淡化（快捷键 F 切换）"),
                        2 => ("高亮", "专注：背景高亮（快捷键 F 切换）"),
                        _ => ("专注", "开启专注模式（快捷键 F）"),
                    };
                    let fb = if fm > 0 { ui.button(flbl).primary().small().tooltip(ftip) } else { ui.button(flbl).outline().small().tooltip(ftip) };
                    if fb.clicked() {
                        self.cycle_focus_mode();
                    }
                }
            });

            // 右：搜索 / 书签 / 面板 / 导入（书签与面板纯图标带 tooltip，省空间）
            ui.row().w(right_w).items_center().justify_end().gap(8.0).children(|ui| {
                let sr = ui.text_input(&mut self.search_query).placeholder("书内搜索").w(124.0).response();
                self.text_input_focused = self.text_input_focused || sr.focused();
                self.search_box_focused = sr.focused();
                self.search_resp_cache = Some(sr.clone());
                if sr.submitted() {
                    self.run_search();
                }

                if !search_count_txt.is_empty() {
                    ui.text(search_count_txt).text_size(12).muted();
                }
                if has_hits || self.search_active {
                    if ui.button("上处结果").ghost().small().icon(IconName::ChevronLeft).icon_only().tooltip("上一处匹配").disabled(!has_hits).clicked() {
                        self.step_search(false);
                    }
                    if ui.button("下处结果").ghost().small().icon(IconName::ChevronRight).icon_only().tooltip("下一处匹配").disabled(!has_hits).clicked() {
                        self.step_search(true);
                    }
                }

                let bm_btn = if bookmarked {
                    ui.button("书签").outline().small().icon(IconName::Bookmark).icon_only().tooltip("移除本页书签")
                } else {
                    ui.button("书签").ghost().small().icon(IconName::Bookmark).icon_only().tooltip("添加本页书签")
                };
                if bm_btn.aria_label("书签").clicked() {
                    self.toggle_bookmark_current_page();
                }

                let rbtn = if show_right {
                    ui.button("面板").outline().small().icon(IconName::PanelRight).icon_only().tooltip("收起伴读/翻译面板")
                } else {
                    ui.button("面板").ghost().small().icon(IconName::PanelRight).icon_only().tooltip("展开伴读/翻译面板")
                };
                if rbtn.aria_label("面板").clicked() {
                    self.show_right = !self.show_right;
                    self.settings.show_right_panel = self.show_right;
                    self.save_settings_now();
                }

                if ui.button("导入").outline().small().small().clicked() {
                    trigger_open_dialog(ui);
                }
            });
        });
    }

    pub(crate) fn draw_update_banner(&mut self, ui: &mut Ui<'_>) {
        use crate::updater::UpdateUiKind;
        if self.update_state.kind == UpdateUiKind::Hidden {
            return;
        }
        let kind = self.update_state.kind;
        let txt = self.update_state.status_text.clone();
        let has_long = txt.chars().count() > 56;
        let short_txt = if has_long { format!("{}…", txt.chars().take(54).collect::<String>()) } else { txt.clone() };
        let surf = ui.theme().surface;
        ui.row().w_fill().px(16.0).pb(6.0).children(|ui| {
            ui.row().w_fill().bg(surf).rounded(8.0).px(12.0).py(6.0).items_center().justify_between().gap(12.0).children(|ui| {
                let r = ui.text(short_txt).text_size(13).truncate().response();
                if has_long {
                    ui.tooltip(&r, txt.clone());
                }
                ui.row().items_center().gap(8.0).children(|ui| {
                    match kind {
                        UpdateUiKind::Available => {
                            if ui.button("立即升级").primary().small().clicked() {
                                self.start_update_download();
                            }
                            if ui.button("稍后").ghost().small().clicked() {
                                self.update_state.kind = UpdateUiKind::Hidden;
                            }
                        }
                        UpdateUiKind::Running => {
                            ui.button("升级中…").outline().small().disabled(true);
                        }
                        UpdateUiKind::Checking => {}
                        UpdateUiKind::ReadyRestart => {
                            if ui.button("重启并升级").primary().small().clicked() {
                                self.restart_to_updated_app();
                            }
                            if ui.button("稍后重启").ghost().small().clicked() {
                                self.update_state.kind = UpdateUiKind::Hidden;
                            }
                        }
                        UpdateUiKind::Failed => {
                            if ui.button("重试").outline().small().clicked() {
                                self.start_update_download();
                            }
                            if ui.button("关闭提示").ghost().small().clicked() {
                                self.update_state.kind = UpdateUiKind::Hidden;
                            }
                        }
                        UpdateUiKind::Hidden => {}
                    }
                });
            });
        });
    }

    fn handle_shortcuts(&mut self, ui: &mut Ui<'_>) {
        let pdf_orig = self.book.as_ref().map(|b| b.format == BookFormat::Pdf).unwrap_or(false) && !self.settings.pdf_text_mode;
        if !self.text_input_focused && pdf_orig {
            if ui.shortcut_pressed(Shortcut::command('=')) || ui.shortcut_pressed(Shortcut::command('+')) {
                self.adjust_pdf_zoom(0.25);
            }
            if ui.shortcut_pressed(Shortcut::command('-')) {
                self.adjust_pdf_zoom(-0.25);
            }
            if ui.shortcut_pressed(Shortcut::command('0')) {
                self.reset_pdf_zoom();
            }
        } else if !self.text_input_focused && self.book.is_some() {
            // 文本阅读模式：与 PDF 缩放一致的 ⌘+/⌘-/⌘0 直接调字号（贴合用户习惯）
            if ui.shortcut_pressed(Shortcut::command('=')) || ui.shortcut_pressed(Shortcut::command('+')) {
                self.settings.font_size = (self.settings.font_size + 1.0).min(32.0);
                self.save_settings_now();
            }
            if ui.shortcut_pressed(Shortcut::command('-')) {
                self.settings.font_size = (self.settings.font_size - 1.0).max(13.0);
                self.save_settings_now();
            }
            if ui.shortcut_pressed(Shortcut::command('0')) {
                self.settings.font_size = 18.0;
                self.save_settings_now();
            }
        }
        if ui.shortcut_pressed(Shortcut::command('o')) {
            trigger_open_dialog(ui);
        }
        if ui.shortcut_pressed(Shortcut::command('f')) {
            if let Some(r) = self.search_resp_cache.clone() {
                ui.focus(&r);
            }
        }

        if self.book.is_some() && !self.text_input_focused {
            if ui.take_key(Key::Left) || ui.take_key(Key::PageUp) {
                self.go_step_prev();
            }
            if ui.take_key(Key::Right) || ui.take_key(Key::PageDown) {
                self.go_step_next();
            }
            if !self.page_compare && ui.shortcut_pressed(Shortcut::new('v')) {
                self.cycle_read_layout_mode();
            }
            if ui.take_key(Key::Space) {
                self.toggle_play_pause();
            }
            if ui.take_key(Key::Escape) {
                self.selected_range = None;
            }
            if ui.shortcut_pressed(Shortcut::command('z')) {
                self.undo_last_voice_change();
            }
            if ui.shortcut_pressed(Shortcut::new('3')) {
                self.toggle_sentence_split_focus();
            }
            if ui.shortcut_pressed(Shortcut::new('f')) {
                self.cycle_focus_mode();
            }
            if self.settings.focus_mode > 0 {
                if ui.take_key(Key::Up) {
                    self.move_focus_para(-1);
                }
                if ui.take_key(Key::Down) {
                    self.move_focus_para(1);
                }
            }
        }
    }
}

impl App for ReaderApp {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        // 同步界面深浅色与主题对
        if !self.ui_theme_inited {
            ui.set_themes(theme::ui_light_theme(), theme::ui_dark_theme());
            self.applied_dark_ui = self.settings.paper_theme.is_night();
            ui.set_appearance(if self.applied_dark_ui { Appearance::Dark } else { Appearance::Light });
            self.ui_theme_inited = true;
        } else {
            let want_dark = self.settings.paper_theme.is_night();
            if want_dark != self.applied_dark_ui {
                ui.set_appearance(if want_dark { Appearance::Dark } else { Appearance::Light });
                self.applied_dark_ui = want_dark;
            }
        }

        let (ww, wh) = ui.window_size();
        let w = if ww > 200.0 { ww } else { 1360.0 };
        let h = if wh > 200.0 { wh } else { 880.0 };
        self.text_input_focused = false;
        self.tick(w, h);

        // 拖放文件打开
        let dropped = ui.dropped_files().to_vec();
        if !dropped.is_empty() {
            self.handle_dropped_files(&dropped);
        }

        // 文件对话框结果
        let chosen: Option<Vec<std::path::PathBuf>> = {
            match ui.file_dialog_outcome("import_books_dialog") {
                Some(FileDialogOutcome::Chosen(paths)) => Some(paths.to_vec()),
                _ => None,
            }
        };
        if let Some(paths) = chosen {
            if !paths.is_empty() {
                for p in &paths {
                    let _ = self.import_to_library(p);
                }
                let first = paths[0].clone();
                if let Err(e) = self.open_book(&first) {
                    self.open_error = Some(e);
                }
            }
        }
        let notes_chosen: Option<Vec<std::path::PathBuf>> = match ui.file_dialog_outcome("weread_notes_dialog") {
            Some(FileDialogOutcome::Chosen(paths)) => Some(paths.to_vec()),
            _ => None,
        };
        if let Some(paths) = notes_chosen {
            if let Some(first) = paths.into_iter().next() {
                self.start_import_weread_notes(first);
            }
        }

        if self.book.is_none() {
            if self.settings_page_open {
                self.draw_settings_page(ui);
            } else if self.zlib_page_open {
                self.draw_zlib_page(ui);
            } else if self.sync_page_open {
                self.draw_sync_page(ui);
            } else {
                self.draw_shelf_page(ui);
            }
        } else {
            let root_bg = ui.theme().background;
            ui.column().w_fill().h_fill().bg(root_bg).children(|ui| {
                self.draw_top_bar(ui);
                ui.row().w_fill().h_fill().items_stretch().gap(0.0).children(|ui| {
                    if self.show_left {
                        self.draw_left_sidebar(ui);
                    }
                    self.draw_center_stage(ui);
                    if self.show_right {
                        self.draw_right_panel(ui);
                    }
                });
                self.draw_bottom_bar(ui);
            });
        }

        self.handle_shortcuts(ui);

        let tts_playing = self.tts_snap.active && !self.tts_snap.paused;
        let needs_timer = tts_playing
            || self.is_translating_any()
            || self.search_active
            || self.ocr_working
            || self.toast.is_some()
            || self.speaker_scan_active
            || self.update_is_busy()
            || self.ext_sync_busy
            || self.ext_qr_session.is_some()
            || self.zlib_is_busy();
        if needs_timer {
            ui.request_repaint_after(Duration::from_millis(if tts_playing { 40 } else { 90 }));
        }
    }

    fn close_requested(&mut self, _window: cpui::Window) -> bool {
        self.close_cleanup();
        true
    }
}

/// 构建运行参数（main 与测试共用）。
pub fn build_options(dark: bool) -> Options {
    Options::new("阅伴 — PDF / EPUB 有声伴读与翻译")
        .size(1360, 880)
        .min_size(1080, 720)
        .integrated_title_bar(true)
        .centered()
        .locale(cpui::Locale::zh_cn())
        .appearance(if dark { Appearance::Dark } else { Appearance::Light })
        .themes(theme::ui_light_theme(), theme::ui_dark_theme())
        .fonts(theme::build_fontset())
}

//! 中央阅读舞台（PDF 原版高亮叠加 / EPUB 与文本模式句级高亮流）与底部朗读控制条。

use std::collections::BTreeSet;

use cpui::{Color, IconName, Rect, Response, Ui};

use crate::model::{BlockKind, BookFormat};
use crate::persist::SPEED_OPTIONS;
use crate::state::ReaderApp;

struct ParaDraw {
    start: usize,
    is_heading: bool,
    font_size: f32,
    line_height: f32,
    pt: f32,
    pb: f32,
    plain: String,
    runs: Vec<(String, usize, Option<Color>)>,
}

fn ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < b.1 && b.0 < a.1
}

impl ReaderApp {
    pub(crate) fn draw_center_stage(&mut self, ui: &mut Ui<'_>) {
        let paper = self.settings.paper_theme;
        let center_bg = paper.stage_bg();
        let surf = ui.theme().surface;
        let muted_fg = paper.muted_fg();

        let page = self.page_index;
        let pc = self.page_count();
        let chap_title = self.book.as_ref().map(|b| b.chapter_title_of_page(page)).unwrap_or_default();
        let is_parallel = self.page_compare;
        let is_pdf_orig = self.book.as_ref().map(|b| b.format == BookFormat::Pdf).unwrap_or(false) && !self.settings.pdf_text_mode && !is_parallel;
        let is_ocr = self.book.as_ref().map(|b| b.is_ocr_page(page)).unwrap_or(false);
        let toast_msg = self.toast.as_ref().map(|(m, _)| m.clone());
        let open_err = self.open_error.clone();
        let progress = (page + 1) as f32 / pc.max(1) as f32;

        ui.column().w_fill().h_fill().bg(center_bg).children(|ui| {
            ui.row().w_fill().px(16.0).pt(9.0).pb(7.0).items_center().justify_between().gap(12.0).children(|ui| {
                ui.row().w_fill().items_center().gap(8.0).children(|ui| {
                    if is_parallel {
                        ui.badge("左右对照");
                    } else if is_ocr {
                        ui.badge("OCR");
                    }
                    ui.text(chap_title).text_size(13).text_color(muted_fg).w_fill().truncate();
                });
                ui.row().items_center().gap(6.0).children(|ui| {
                    if is_parallel && ui.button("退出对照").outline().small().clicked() {
                        self.close_parallel_compare();
                    }
                    if ui.button("上一页").ghost().small().icon(IconName::ChevronLeft).icon_only().tooltip("上一页").disabled(page == 0)
                        .response().clicked()
                    {
                        self.go_to_page(page.saturating_sub(1), false);
                    }
                    ui.text(format!("第 {} / {} 页", page + 1, pc.max(1))).text_size(13).text_color(muted_fg);
                    if ui.button("下一页").ghost().small().icon(IconName::ChevronRight).icon_only().tooltip("下一页").disabled(page + 1 >= pc)
                        .response().clicked()
                    {
                        self.go_to_page((page + 1).min(pc.saturating_sub(1)), false);
                    }
                    ui.progress(progress as f64).w(56.0);
                });
            });

            if let Some(m) = toast_msg {
                ui.row().w_fill().px(16.0).pb(4.0).children(|ui| {
                    ui.row().bg(surf).rounded(8.0).px(12.0).py(6.0).children(|ui| {
                        let fg1 = ui.theme().foreground;
                        ui.text(m).text_size(13).text_color(fg1);
                    });
                });
            }

            if let Some(err) = open_err {
                ui.row().w_fill().px(16.0).pb(6.0).children(|ui| {
                    ui.row().w_fill().bg(surf).rounded(8.0).px(12.0).py(8.0).items_center().justify_between().gap(12.0).children(|ui| {
                        ui.text(format!("打开书籍失败：{err}")).text_size(13).w_fill();
                        if ui.button("关闭").small().outline().clicked() {
                            self.open_error = None;
                        }
                    });
                });
            }

            self.draw_update_banner(ui);

            ui.scroll().w_fill().h_fill().children(|ui| {
                if is_parallel {
                    self.draw_parallel_compare(ui);
                } else if is_pdf_orig {
                    self.draw_pdf_original(ui);
                } else {
                    self.draw_text_page(ui);
                }
            });
        });
    }

    fn draw_pdf_original(&mut self, ui: &mut Ui<'_>) {
        let page = self.page_index;
        let left_w = if self.show_left { 236.0 } else { 0.0 };
        let right_w = if self.show_right { 348.0 } else { 0.0 };
        let center_w = self.last_viewport.0 - left_w - right_w;
        let max_w = (center_w - 96.0).clamp(280.0, 1200.0) * self.pdf_zoom;
        let avail_h = ((self.last_viewport.1 - 220.0).max(340.0)) * self.pdf_zoom;
        let paper = self.settings.paper_theme;

        let (pt_w, pt_h) = self.book.as_ref().map(|b| b.page_point_size(page)).unwrap_or((595.0, 842.0));
        let scale = (max_w / pt_w.max(1.0)).min(avail_h / pt_h.max(1.0)).min(2.5);
        let disp_w = (pt_w * scale).max(240.0);
        let disp_h = disp_w * (pt_h.max(1.0) / pt_w.max(1.0));

        let Some(bmp) = self.book.as_mut().and_then(|s| s.render_pdf_bitmap(page, (disp_w * 2.0).round() as u32)) else {
            ui.column().w_fill().p(40.0).children(|ui| {
                ui.text("正在渲染书页…").muted();
            });
            return;
        };
        let bw = bmp.size().0 as f32;
        let k = disp_w / bw.max(1.0);

        // 预先把各层高亮转换为显示坐标矩形（颜色为 Copy）
        let search_hits = self.search_hits_on_current_page();
        let selected = self.selected_range;
        let active_seg = self.current_active_seg_range();
        let active_word = self.current_active_word_range();
        let is_ocr = self.book.as_ref().map(|b| b.is_ocr_page(page)).unwrap_or(false);

        let mut rects_to_paint: Vec<(f32, f32, f32, f32, Color)> = Vec::new();
        if let Some(session) = &self.book {
            let push_layer = |ranges: Vec<(usize, usize)>, color: Color, out: &mut Vec<(f32, f32, f32, f32, Color)>| {
                for (s, e) in ranges {
                    for (rx, ry, rw, rh) in session.pdf_highlight_rects(page, s, e, bw as u32) {
                        out.push((rx * k, ry * k, rw * k, rh * k, color));
                    }
                }
            };
            push_layer(search_hits, paper.search_bg(), &mut rects_to_paint);
            if let Some((s, e)) = selected {
                push_layer(vec![(s, e)], paper.selected_bg(), &mut rects_to_paint);
            }
            if let Some((s, e)) = active_seg {
                push_layer(vec![(s, e)], paper.active_sentence_bg(), &mut rects_to_paint);
            }
            if let Some((s, e)) = active_word {
                push_layer(vec![(s, e)], paper.active_word_bg(), &mut rects_to_paint);
            }
        }

        let mut overlay_resp: Option<Response> = None;
        ui.row().w_fill().justify_center().py(12.0).children(|ui| {
            ui.stack().children(|ui| {
                ui.image(&bmp).size(disp_w, disp_h).alt("PDF 原版书页");
                let r = ui.canvas(disp_w, disp_h).paint(move |p| {
                    for (x, y, w, h, col) in rects_to_paint {
                        p.rounded(Rect::new(x, y, w, h), 2.5, col);
                    }
                });
                overlay_resp = Some(r);
            });
        });

        if is_ocr {
            ui.row().w_fill().justify_center().pb(8.0).gap(8.0).items_center().children(|ui| {
                ui.text("本页文字来自离线 OCR，原版高亮框不适用").text_size(12).text_color(paper.muted_fg());
                if ui.button("切到文本看高亮").outline().small().clicked() {
                    self.settings.pdf_text_mode = true;
                    self.save_settings_now();
                }
            });
        }

        if let Some(r) = overlay_resp {
            ui.tooltip(&r, "单击文字选中一句 · 双击从此句开始朗读");
            if r.clicked() {
                if let Some((px, py)) = ui.pointer() {
                    let rr = r.rect();
                    let xf = ((px - rr.x) / disp_w).clamp(0.0, 1.0);
                    let yf = ((py - rr.y) / disp_h).clamp(0.0, 1.0);
                    let hit = self.book.as_ref().and_then(|b| b.pdf_hit_test_byte(page, xf, yf));
                    if let Some(boff) = hit {
                        if let Some((s, e)) = self.sentence_bounds_containing(boff) {
                            self.select_range(s, e);
                            if r.double_clicked() {
                                self.start_reading_selected();
                            }
                        } else {
                            self.select_range(boff, (boff + 4).min(self.current_snap.as_ref().map(|s| s.text.len()).unwrap_or(boff)));
                        }
                    }
                }
            }
        }
    }

    fn draw_text_page(&mut self, ui: &mut Ui<'_>) {
        let paper = self.settings.paper_theme;
        let fs = self.settings.font_size;
        let lh = fs * self.settings.line_height_ratio;
        let fg = paper.text_fg();
        let muted_fg = paper.muted_fg();

        let (snap_text, paras) = match &self.current_snap {
            Some(s) => (s.text.clone(), s.paras.clone()),
            None => return,
        };

        let active_seg = self.current_active_seg_range();
        let active_word = self.current_active_word_range();
        let selected = self.selected_range;
        let search_hits = self.search_hits_on_current_page();

        // 朗读跟读自动滚动定位（仅在当前句发生变化时触发）
        if let Some((as_s, _)) = active_seg {
            if self.last_follow_range.map(|r| r.0 != as_s).unwrap_or(true) {
                self.last_follow_range = active_seg;
                if let Some(p) = paras.iter().find(|p| as_s >= p.start && as_s < p.end) {
                    self.reveal_para_start = Some(p.start);
                }
            }
        } else if self.last_follow_range.is_some() {
            self.last_follow_range = None;
        }

        let mut items: Vec<ParaDraw> = Vec::new();
        for p in &paras {
            let slice = snap_text.get(p.start..p.end).unwrap_or("").to_string();
            if slice.is_empty() {
                continue;
            }
            match &p.kind {
                BlockKind::Heading(lv) => {
                    let scale = match lv {
                        1 => 1.42,
                        2 => 1.24,
                        _ => 1.12,
                    };
                    let hfs = (fs * scale).min(34.0);
                    items.push(ParaDraw {
                        start: p.start,
                        is_heading: true,
                        font_size: hfs,
                        line_height: hfs * 1.45,
                        pt: if items.is_empty() { 2.0 } else { fs * 0.8 },
                        pb: fs * 0.45,
                        plain: slice,
                        runs: Vec::new(),
                    });
                }
                BlockKind::Quote | BlockKind::Paragraph => {
                    let is_pdf_line = p.block_index == usize::MAX;
                    let mut cuts = BTreeSet::new();
                    cuts.insert(p.start);
                    cuts.insert(p.end);
                    let add_range_cuts = |r: Option<(usize, usize)>, cuts: &mut BTreeSet<usize>| {
                        if let Some((s, e)) = r {
                            let cs = s.max(p.start);
                            let ce = e.min(p.end);
                            if cs < ce {
                                cuts.insert(cs);
                                cuts.insert(ce);
                            }
                        }
                    };
                    add_range_cuts(active_seg, &mut cuts);
                    add_range_cuts(active_word, &mut cuts);
                    add_range_cuts(selected, &mut cuts);
                    for (hs, he) in &search_hits {
                        add_range_cuts(Some((*hs, *he)), &mut cuts);
                    }

                    let points: Vec<usize> = cuts.into_iter().collect();
                    let mut runs: Vec<(String, usize, Option<Color>)> = Vec::new();
                    for pair in points.windows(2) {
                        let (a, b) = (pair[0], pair[1]);
                        if b <= a {
                            continue;
                        }
                        let Some(piece) = snap_text.get(a..b) else { continue };
                        let bg = if active_word.map(|r| ranges_overlap((a, b), r)).unwrap_or(false) {
                            Some(paper.active_word_bg())
                        } else if active_seg.map(|r| ranges_overlap((a, b), r)).unwrap_or(false) {
                            Some(paper.active_sentence_bg())
                        } else if selected.map(|r| ranges_overlap((a, b), r)).unwrap_or(false) {
                            Some(paper.selected_bg())
                        } else if search_hits.iter().any(|sh| ranges_overlap((a, b), *sh)) {
                            Some(paper.search_bg())
                        } else {
                            None
                        };
                        runs.push((piece.to_string(), a, bg));
                    }

                    items.push(ParaDraw {
                        start: p.start,
                        is_heading: false,
                        font_size: fs,
                        line_height: lh,
                        pt: if matches!(p.kind, BlockKind::Quote) { fs * 0.2 } else { 0.0 },
                        pb: if is_pdf_line { fs * 0.16 } else { fs * 0.42 },
                        plain: String::new(),
                        runs,
                    });
                }
            }
        }

        let (cw, _) = self.epub_page_metrics();
        let card_w = (cw + 72.0).clamp(420.0, 940.0);

        ui.row().w_fill().justify_center().py(12.0).px(24.0).children(|ui| {
            ui.column().w(card_w).bg(paper.paper_bg()).rounded(12.0).px(36.0).py(28.0).children(|ui| {
                if items.is_empty() {
                    ui.text("本页暂无可显示文字").text_size(fs).text_color(muted_fg);
                }
                for item in items {
                    if item.is_heading {
                        let reveal = self.reveal_para_start == Some(item.start);
                        let (_, r) = ui.column().w_fill().pt(item.pt).pb(item.pb).children_with_response(|ui| {
                            ui.text(&item.plain).font_bold().text_size(item.font_size).line_height(item.line_height).text_color(fg).w_fill();
                        });
                        if reveal {
                            ui.scroll_into_view(&r);
                            self.reveal_para_start = None;
                        }
                    } else {
                        let pfs = item.font_size;
                        let plh = item.line_height;
                        let runs = item.runs;
                        let reveal = self.reveal_para_start == Some(item.start);
                        let (clicked_key, r) = ui.column().w_fill().pt(item.pt).pb(item.pb).children_with_response(|ui| {
                            ui.rich_text::<usize>(move |t| {
                                for (piece, key, bg_opt) in runs {
                                    let run = t.link(piece, key).text_color(fg);
                                    if let Some(bg) = bg_opt {
                                        run.bg(bg);
                                    }
                                }
                            })
                            .text_size(pfs)
                            .line_height(plh)
                            .w_fill()
                            .selectable()
                            .clicked_key()
                        });
                        if reveal {
                            ui.scroll_into_view(&r);
                            self.reveal_para_start = None;
                        }
                        if let Some(key_byte) = clicked_key {
                            if let Some((s, e)) = self.sentence_bounds_containing(key_byte) {
                                self.select_range(s, e);
                            }
                        }
                    }
                }
            });
        });
    }

    fn draw_parallel_compare(&mut self, ui: &mut Ui<'_>) {
        struct RowView {
            key: crate::state::TransKey,
            source: String,
            is_heading: bool,
            pair: Option<crate::state::TransPair>,
            pending: bool,
            highlighted: bool,
        }

        let paper = self.settings.paper_theme;
        let paper_bg = paper.paper_bg();
        let card_bg = paper.card_bg();
        let hi_bg = paper.active_sentence_bg();
        let fg = paper.text_fg();
        let muted_fg = paper.muted_fg();
        let fs = self.settings.font_size.clamp(14.0, 24.0);
        let lh = fs * 1.55;

        let target_label: String = crate::translate::target_lang_options()
            .into_iter()
            .find(|(code, _)| *code == self.settings.translate.target_lang)
            .map(|(_, label)| label.to_string())
            .unwrap_or_else(|| "译文".to_string());

        let mut rows: Vec<RowView> = Vec::new();
        if let Some(snap) = &self.current_snap {
            for p in &snap.paras {
                let source = snap.text.get(p.start..p.end).unwrap_or("").to_string();
                if source.trim().chars().count() < 2 {
                    continue;
                }
                let key = crate::state::TransKey {
                    target_lang: self.settings.translate.target_lang.clone(),
                    page: self.page_index,
                    start: p.start,
                    end: p.end,
                };
                let pair = self.tr_results.get(&key).cloned();
                let pending = self.is_translating_key(&key);
                let highlighted = self.selected_range.map(|(s, e)| s < key.end && key.start < e).unwrap_or(false);
                rows.push(RowView {
                    key,
                    source,
                    is_heading: matches!(p.kind, BlockKind::Heading(_)),
                    pair,
                    pending,
                    highlighted,
                });
            }
        }

        let done_count = rows.iter().filter(|r| r.pair.as_ref().map(|p| p.error.is_none() && !p.translated.is_empty()).unwrap_or(false)).count();
        let total_count = rows.len();

        let left_w = if self.show_left { 236.0 } else { 0.0 };
        let right_w = if self.show_right { 348.0 } else { 0.0 };
        let center_w = self.last_viewport.0 - left_w - right_w;
        // 外层行 px=16、卡片 px=20 均计入父级内宽，确保最外层 fit-content 不超过 center_w（不挤压右侧栏）
        let card_w_max = (center_w - 32.0).max(360.0);
        let col_w = ((card_w_max - 40.0 - 20.0) / 2.0).max(160.0);
        let card_inner_w = col_w * 2.0 + 20.0;
        let card_w = card_inner_w + 40.0;

        let mut copy_msg = false;
        let mut clicked_info: Option<(usize, usize, crate::state::TransKey, bool)> = None;

        ui.row().w_fill().justify_center().py(12.0).px(16.0).children(|ui| {
            ui.column().w(card_w).bg(paper_bg).rounded(12.0).px(20.0).py(22.0).children(|ui| {
                // 列头：原文在左，译文在右
                ui.row().w(card_inner_w).gap(20.0).pb(10.0).children(|ui| {
                    ui.column().w(col_w).children(|ui| {
                        ui.text("原文").text_size(12).font_medium().text_color(muted_fg);
                    });
                    ui.column().w(col_w).children(|ui| {
                        ui.row().w(col_w).justify_between().items_center().children(|ui| {
                            ui.text(format!("译文 · {target_label}")).text_size(12).font_medium().text_color(muted_fg);
                            ui.text(format!("已译 {done_count}/{total_count}")).text_size(12).text_color(muted_fg);
                        });
                    });
                });

                if rows.is_empty() {
                    ui.text("本页暂无文本内容").text_size(fs).text_color(muted_fg);
                }

                for r in rows {
                    let row_key = r.key.clone();
                    let row_hi = r.highlighted;
                    let is_h = r.is_heading;
                    let row_pending = r.pending;
                    let row_err: Option<String> = r.pair.as_ref().and_then(|p| p.error.clone());
                    let row_tr: String = r.pair.as_ref().map(|p| p.translated.clone()).unwrap_or_default();
                    let has_tr = row_err.is_none() && !row_tr.trim().is_empty();
                    let has_err = row_err.is_some();

                    let l_bg = if row_hi { hi_bg } else { paper_bg };
                    let r_bg = if row_hi { hi_bg } else { card_bg };
                    let rfs = if is_h { fs * 1.18 } else { fs };
                    let rlh = if is_h { rfs * 1.42 } else { lh };
                    let src_key = row_key.start;
                    let dst_key = row_key.start;
                    let left_text = r.source.clone();
                    let right_text = row_tr.clone();

                    let pair_hits = ui.row().w(card_inner_w).items_stretch().gap(20.0).pt(if is_h { 4.0 } else { 0.0 }).pb(if row_hi { 6.0 } else { 12.0 }).children_with_response(|ui| {
                        let l_col = ui.column().w(col_w).bg(l_bg).rounded(8.0).p(8.0).children_with_response(|ui| {
                            ui.rich_text::<usize>(move |t| {
                                let run = t.link(left_text, src_key).text_color(fg);
                                if is_h {
                                    run.font_bold();
                                }
                            })
                            .text_size(rfs)
                            .line_height(rlh)
                            .w_fill()
                            .clicked_key()
                        });
                        let r_col = ui.column().w(col_w).bg(r_bg).rounded(8.0).p(8.0).children_with_response(|ui| {
                            if row_pending {
                                ui.row().gap(6.0).items_center().children(|ui| {
                                    ui.spinner();
                                    ui.text("正在翻译…").text_size(14).text_color(muted_fg);
                                });
                                None
                            } else if let Some(err) = &row_err {
                                ui.text(crate::ui_kit::truncate_chars(err, 60)).text_size(13).line_height(20).w_fill().text_color(fg);
                                None
                            } else if has_tr {
                                ui.rich_text::<usize>(move |t| {
                                    t.link(right_text, dst_key).text_color(fg);
                                })
                                .text_size(rfs)
                                .line_height(rlh)
                                .w_fill()
                                .clicked_key()
                            } else {
                                ui.text("尚未翻译").text_size(13).text_color(muted_fg);
                                None
                            }
                        });
                        (l_col.0, r_col.0)
                    }).0;

                    if pair_hits.0.is_some() || pair_hits.1.is_some() {
                        clicked_info = Some((row_key.start, row_key.end, row_key.clone(), has_tr || has_err));
                    }

                    if row_hi {
                        let tr_for_tts = row_tr.clone();
                        let btn_key = row_key.clone();
                        ui.row().w(card_inner_w).gap(8.0).items_center().pt(0.0).pb(12.0).children(|ui| {
                            if ui.button("朗读原文").outline().small().clicked() {
                                self.speak_range_once(btn_key.start, btn_key.end);
                            }
                            if ui.button("朗读译文").outline().small().disabled(!has_tr).clicked() {
                                if has_tr {
                                    self.speak_translated_text(&tr_for_tts);
                                }
                            }
                            let tr_label = if has_err { "重试翻译" } else { "重译此段" };
                            if ui.button(tr_label).outline().small().clicked() {
                                self.retry_parallel_key(&btn_key);
                            }
                            if ui.button("复制译文").ghost().small().disabled(!has_tr).clicked() {
                                if has_tr {
                                    ui.copy_text(&tr_for_tts);
                                    copy_msg = true;
                                }
                            }
                        });
                    }
                }
            });
        });

        if let Some((s, e, key, _)) = clicked_info {
            self.select_range(s, e);
            // 点击任意侧：该行左右同步高亮，同时右侧译文卡联动展示该段
            self.focus_trans_key = Some(key);
        }
        if copy_msg {
            self.toast("已复制该段译文");
        }
    }

    pub(crate) fn draw_bottom_bar(&mut self, ui: &mut Ui<'_>) {
        let surf = ui.theme().surface;
        let page = self.page_index;
        let pc = self.page_count();
        let tts_active = self.tts_snap.active;
        let tts_paused = self.tts_snap.paused;

        let play_label = if tts_active && !tts_paused {
            "暂停"
        } else if tts_active && tts_paused {
            "继续"
        } else {
            "朗读本页"
        };
        let play_icon = if tts_active && !tts_paused { IconName::Pause } else { IconName::Play };

        // 状态文字与灯色
        let playing_now = tts_active && !tts_paused;
        let dot_col = if playing_now {
            Color::hex(0x22C55E)
        } else if tts_paused {
            Color::hex(0xF59E0B)
        } else {
            ui.theme().muted_foreground
        };
        let status_text = if let Some(pl) = &self.preview_label {
            if tts_active { format!("{pl}…") } else { format!("{pl}完成") }
        } else if playing_now {
            format!("朗读中 · {}", self.companion_focus().0)
        } else if tts_paused {
            "已暂停".to_string()
        } else if self.last_page_read_finished {
            if page + 1 >= pc { "全书朗读完成".to_string() } else { "本页朗读完成".to_string() }
        } else if self.pending_read_after_ocr_page.is_some() || (self.ocr_working && self.page_segments.is_empty()) {
            "扫描文字识别中…".to_string()
        } else {
            "空闲 · 点击正文句子可选中".to_string()
        };

        let total_segs = self.page_segments.len();
        let seg_progress = if total_segs > 0 && playing_now && self.reading_page_index == page {
            let cur = (self.tts_seg_offset + self.tts_snap.active_seg.unwrap_or(0) + 1).min(total_segs);
            format!("第 {cur}/{total_segs} 段")
        } else {
            String::new()
        };

        let has_selection = self.selected_range.is_some();
        let mut speed_idx = self.settings.speed_idx.min(SPEED_OPTIONS.len() - 1);
        let speed_opts: Vec<(usize, &str)> = (0..SPEED_OPTIONS.len()).map(|i| (i, SPEED_OPTIONS[i].1)).collect();
        let mut auto_next = self.settings.auto_next_page;

        ui.row().w_fill().h(64.0).bg(surf).px(16.0).items_center().justify_between().gap(14.0).children(|ui| {
            ui.row().items_center().gap(8.0).children(|ui| {
                if ui.button("上一页").outline().small().icon(IconName::ChevronLeft).disabled(page == 0).clicked() {
                    self.go_to_page(page.saturating_sub(1), false);
                }
                if ui.button(play_label).primary().icon(play_icon).clicked() {
                    self.toggle_play_pause();
                }
                if ui.button("下一页").outline().small().icon_end(IconName::ChevronRight).disabled(page + 1 >= pc).clicked() {
                    self.go_to_page((page + 1).min(pc.saturating_sub(1)), false);
                }
                if ui.button("停止").ghost().small().disabled(!tts_active && !self.reading_session).clicked() {
                    self.stop_reading();
                }
            });

            ui.row().w_fill().items_center().gap(8.0).px(6.0).children(|ui| {
                crate::ui_kit::dot(ui, dot_col);
                ui.text(status_text).text_size(13).font_medium().muted();
                if !seg_progress.is_empty() {
                    ui.text(seg_progress).text_size(12).muted();
                }
            });

            ui.row().items_center().gap(10.0).children(|ui| {
                if ui.button("从此句读").outline().small().disabled(!has_selection)
                    .response().clicked()
                {
                    self.start_reading_selected();
                }
                let sr = ui.select(&mut speed_idx, &speed_opts).small().w(80.0).response();
                ui.tooltip(&sr, "全局朗读倍速");
                if sr.changed() {
                    self.settings.speed_idx = speed_idx;
                    self.save_settings_now();
                    if self.reading_session && self.tts_snap.active {
                        let off = self.tts_snap.seg_global_range.map(|(s, _)| s);
                        self.start_reading_from(off);
                    }
                }
                let sw = ui.switch(&mut auto_next, "连读").response();
                ui.tooltip(&sw, "开启：读完本页自动翻下一页继续读；关闭：严格只读本页");
                if sw.changed() {
                    self.settings.auto_next_page = auto_next;
                    self.save_settings_now();
                }
            });
        });
    }
}

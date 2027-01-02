//! 中央阅读舞台（PDF 原版高亮叠加 / EPUB 与文本模式句级高亮流）与底部朗读控制条。

use std::collections::BTreeSet;

use cpui::{Color, IconName, Rect, Response, Ui};

use crate::model::{BlockKind, BookFormat};
use crate::persist::SPEED_OPTIONS;
use crate::state::ReaderApp;

#[derive(Clone)]
struct ParaDraw {
    start: usize,
    end: usize,
    para_start: usize,
    col_slot: usize,
    tr_after: Option<(usize, usize)>,
    src_para_text: String,
    is_focused: bool,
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
                let ad_n = if is_parallel { 0 } else { self.book.as_ref().map(|b| b.ad_filtered_count()).unwrap_or(0) };
                let stage_w = self.last_viewport.0 - (if self.show_left { 236.0 } else { 0.0 }) - (if self.show_right { 348.0 } else { 0.0 });
                let chap_w = (stage_w - 372.0 - if ad_n > 0 { 128.0 } else { 0.0 }).clamp(60.0, 600.0);
                let recent_qs: Vec<String> = self.settings.recent_searches.iter().take(3).cloned().collect();
                let show_recent = self.search_box_focused && !recent_qs.is_empty();
                let mut pick_recent: Option<String> = None;
                ui.row().items_center().gap(8.0).children(|ui| {
                    if show_recent {
                        ui.text("最近搜索").text_size(12).text_color(muted_fg);
                        for q in &recent_qs {
                            let b = ui.button(crate::ui_kit::truncate_chars(q, 10)).outline().small()
                                .aria_label(format!("重搜最近关键词 {q}")).response();
                            if b.clicked() {
                                pick_recent = Some(q.clone());
                            }
                        }
                    } else {
                        if is_parallel {
                            ui.badge("左右对照");
                        } else if is_ocr {
                            ui.badge("文字识别");
                        }
                        ui.text(chap_title).text_size(13).text_color(muted_fg).w(chap_w).truncate();
                        if ad_n > 0 {
                            if ui.button(format!("已滤广告 {ad_n} 处")).ghost().small().tooltip("查看本书被过滤的广告原文或关闭过滤还原，不改动原文件").clicked() {
                                self.settings_ad_preview_open = true;
                                self.open_settings_page();
                            }
                        }
                    }
                });
                if let Some(q) = pick_recent {
                    self.search_query = q;
                    self.run_search();
                }
                ui.row().items_center().gap(10.0).children(|ui| {
                    ui.text(format!("第 {}/{} 页 · {}%", page + 1, pc.max(1), (progress * 100.0).round() as u32)).text_size(12).text_color(muted_fg).w(128.0).truncate();
                    let mut tv_mode = self.translation_view_idx();
                    let (_, seg_wrap_r) = ui.column().children_with_response(|ui| {
                        ui.segmented(&mut tv_mode).small().children(|g| {
                            g.item(0, "原文");
                            g.item(1, "双语");
                            g.item(2, "对照");
                        });
                    });
                    ui.tooltip(&seg_wrap_r, "正文翻译显示方式：纯原文 / 段下内联双语 / 左右分栏对照");
                    if tv_mode != self.translation_view_idx() {
                        self.set_translation_view_mode(tv_mode);
                    }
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

            // 2px 极细全书进度线（借 Torto 阅读进度感思路，零额外高度文字）
            {
                let left_w = if self.show_left { 236.0 } else { 0.0 };
                let right_w = if self.show_right { 348.0 } else { 0.0 };
                let track_w = (self.last_viewport.0 - left_w - right_w).max(0.0).floor();
                let fill_w = (track_w * progress).clamp(0.0, track_w).floor();
                let bar_c = Color::hex(0x2E6F68);
                ui.row().w(track_w).h(2.0).children(|ui| {
                    if fill_w >= 1.0 {
                        ui.column().w(fill_w).h(2.0).bg(bar_c).children(|_| {});
                    }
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
        let max_w = (center_w - 40.0).max(260.0) * self.pdf_zoom;
        let avail_h = ((self.last_viewport.1 - 184.0).max(320.0)) * self.pdf_zoom;
        let paper = self.settings.paper_theme;

        let (pt_w, pt_h) = self.book.as_ref().map(|b| b.page_point_size(page)).unwrap_or((595.0, 842.0));
        let scale = (max_w / pt_w.max(1.0)).min(avail_h / pt_h.max(1.0)).min(8.0);
        let disp_w = (pt_w * scale).max(240.0);
        let disp_h = disp_w * (pt_h.max(1.0) / pt_w.max(1.0));

        let pdf_quiet = self.pdf_zoom_changed_at.map(|t| t.elapsed().as_millis() >= 140).unwrap_or(true);
        if !pdf_quiet { ui.request_repaint_after(std::time::Duration::from_millis(150)); }
        let pdf_target_w = crate::reading_focus::pdf_render_width(disp_w, pdf_quiet);
        self.last_pdf_pre_w_px = pdf_target_w;
        let Some(bmp) = self.book.as_mut().and_then(|s| s.render_pdf_bitmap(page, pdf_target_w)) else {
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
                ui.text("本页文字来自文字识别").text_size(12).text_color(paper.muted_fg());
                if ui.button("切到文本看高亮").outline().small().clicked() {
                    self.settings.pdf_text_mode = true;
                    self.save_settings_now();
                }
            });
        }

        if let Some(r) = overlay_resp {
            ui.tooltip(&r, "单击选中句子 · 双击开始朗读");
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
        let muted_fg = paper.muted_fg();
        let surf = ui.theme().surface;

        let (snap_text, paras) = match &self.current_snap {
            Some(s) => (s.text.clone(), s.paras.clone()),
            None => return,
        };

        let active_seg = self.current_active_seg_range();
        let active_word = self.current_active_word_range();
        let selected = self.selected_range;
        let search_hits = self.search_hits_on_current_page();

        // 当前聚焦段：朗读句所在段 > 选中段 > 键盘上下定位段 > 页内首个正文段
        let focus_range: Option<(usize, usize)> = active_seg
            .and_then(|(as_s, _)| paras.iter().find(|p| as_s >= p.start && as_s < p.end).map(|p| (p.start, p.end)))
            .or_else(|| selected.and_then(|(s, _)| paras.iter().find(|p| s >= p.start && s < p.end).map(|p| (p.start, p.end))))
            .or_else(|| self.focus_para_anchor.and_then(|a| paras.iter().find(|p| a >= p.start && a < p.end).map(|p| (p.start, p.end))))
            .or_else(|| paras.iter().find(|p| !matches!(p.kind, BlockKind::Heading(_))).map(|p| (p.start, p.end)));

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

        // 给 [s,e) 区间构造带高亮底色切分的 run（字节 key 保持原文真实全局偏移）
        let build_runs = |gs: usize, ge: usize, normalize_nl: bool| -> Vec<(String, usize, Option<Color>)> {
            let mut cuts = BTreeSet::new();
            cuts.insert(gs);
            cuts.insert(ge);
            if normalize_nl {
                // 跨行合并的 PDF 段：按原文字节区间切出句边界，避免把两句并进一个 link 导致点句选中偏差
                for sp in crate::casting::split_sentences(&snap_text) {
                    if sp.start > gs && sp.start < ge {
                        cuts.insert(sp.start);
                    }
                    if sp.end > gs && sp.end < ge {
                        cuts.insert(sp.end);
                    }
                }
            }
            let add_r = |r: Option<(usize, usize)>, cuts: &mut BTreeSet<usize>| {
                if let Some((s, e)) = r {
                    let cs = s.max(gs);
                    let ce = e.min(ge);
                    if cs < ce && snap_text.is_char_boundary(cs) && snap_text.is_char_boundary(ce) {
                        cuts.insert(cs);
                        cuts.insert(ce);
                    }
                }
            };
            add_r(active_seg, &mut cuts);
            add_r(active_word, &mut cuts);
            add_r(selected, &mut cuts);
            for &(hs, he) in &search_hits {
                add_r(Some((hs, he)), &mut cuts);
            }
            let pts: Vec<usize> = cuts.into_iter().collect();
            let mut out = Vec::new();
            for w in pts.windows(2) {
                let (a, b) = (w[0], w[1]);
                if b <= a { continue; }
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
                let disp = if normalize_nl { crate::pdf_reflow::normalize_soft_wrap_display(piece) } else { piece.to_string() };
                if !disp.is_empty() {
                    out.push((disp, a, bg));
                }
            }
            out
        };

        let mut items: Vec<ParaDraw> = Vec::new();
        let mut page_para_texts: Vec<String> = Vec::new();
        let vcols = self.view_columns.clone();
        let inline_bi = self.settings.inline_bilingual;
        let col_of_byte = |byte_pos: usize| -> usize {
            vcols.iter().find(|(_, s, e, _)| byte_pos >= *s && byte_pos < *e).map(|(_, _, _, sl)| *sl).unwrap_or(0)
        };
        for p in &paras {
            let slice = snap_text.get(p.start..p.end).unwrap_or("").to_string();
            if slice.is_empty() { continue; }
            page_para_texts.push(slice.clone());
            let is_pf = focus_range.map(|(fs0, fe0)| p.start < fe0 && fs0 < p.end).unwrap_or(false);
            match &p.kind {
                BlockKind::Heading(lv) => {
                    let scale = match lv { 1 => 1.42, 2 => 1.24, _ => 1.12 };
                    let hfs = (fs * scale).min(34.0);
                    items.push(ParaDraw {
                        start: p.start, end: p.end, para_start: p.start, col_slot: col_of_byte(p.start), tr_after: None, src_para_text: slice.clone(),
                        is_focused: is_pf, is_heading: true,
                        font_size: hfs, line_height: hfs * 1.45,
                        pt: if items.is_empty() { 2.0 } else { fs * 0.8 }, pb: fs * 0.45,
                        plain: slice, runs: Vec::new(),
                    });
                }
                BlockKind::Quote | BlockKind::Paragraph => {
                    let is_pdf_line = p.block_index == usize::MAX;
                    let base_pt = if matches!(p.kind, BlockKind::Quote) { fs * 0.2 } else { 0.0 };
                    let base_pb = if is_pdf_line { fs * 0.16 } else { fs * 0.42 };
                    if self.sentence_split_paras.contains(&p.start) && !is_pdf_line {
                        // 一句一行：只改变显示断行位置，run key 仍用原文字节区间（点击/朗读零偏移误差）
                        let sr = crate::reading_focus::sentence_ranges(&slice);
                        let cnt = sr.len();
                        for (si, (sa, sb)) in sr.into_iter().enumerate() {
                            let ga = p.start + sa;
                            let gb = p.start + sb;
                            items.push(ParaDraw {
                                start: ga, end: gb, para_start: p.start, col_slot: col_of_byte(ga),
                                tr_after: if inline_bi && si + 1 == cnt { Some((p.start, p.end)) } else { None },
                                src_para_text: slice.clone(),
                                is_focused: is_pf, is_heading: false,
                                font_size: fs, line_height: lh,
                                pt: if si == 0 { base_pt } else { fs * 0.1 },
                                pb: if si + 1 == cnt { base_pb } else { fs * 0.12 },
                                plain: String::new(), runs: build_runs(ga, gb, false),
                            });
                        }
                    } else {
                        let pdf_merged_soft = is_pdf_line && slice.contains('\n');
                        items.push(ParaDraw {
                            start: p.start, end: p.end, para_start: p.start, col_slot: col_of_byte(p.start),
                            tr_after: if inline_bi { Some((p.start, p.end)) } else { None },
                            src_para_text: if pdf_merged_soft { crate::pdf_reflow::normalize_soft_wrap_display(&slice) } else { slice.clone() },
                            is_focused: is_pf, is_heading: false,
                            font_size: fs, line_height: lh, pt: base_pt, pb: base_pb,
                            plain: String::new(), runs: build_runs(p.start, p.end, pdf_merged_soft),
                        });
                    }
                }
            }
        }

        let (cw, ch) = self.epub_page_metrics();
        let is_two_col = crate::reading_focus::effective_read_layout_mode(self.settings.read_layout_mode, self.last_viewport.0, self.show_left, self.show_right, self.page_compare, self.settings.font_size) == 1;
        let is_cont = crate::reading_focus::effective_read_layout_mode(self.settings.read_layout_mode, self.last_viewport.0, self.show_left, self.show_right, self.page_compare, self.settings.font_size) == 2;
        let card_w = if is_two_col { cw * 2.0 + 28.0 + 48.0 } else { cw + 48.0 };
        // 纸卡绘制高度始终按舞台满高度铺满（与内联双语的翻译分页内容预算解耦，绝不把纸卡变矮）
        let banner_res_c = if self.update_state.kind != crate::updater::UpdateUiKind::Hidden { 48.0 } else { 0.0 };
        let card_h = if is_two_col { ch + 48.0 } else { (self.last_viewport.1 - 148.0 - banner_res_c - 20.0).max(260.0) };

        // 各栏段落原文集合（脚注匹配按该栏内文本找 [n] 注释条目，窄栏下也不会漏）
        let make_col_texts = |slot: usize| -> Vec<String> {
            paras.iter().filter(|p| {
                let s_slot = self.view_columns.iter().find(|(_, s, e, _)| p.start >= *s && p.start < *e).map(|x| x.3).unwrap_or(0);
                s_slot == slot
            }).map(|p| snap_text.get(p.start..p.end).unwrap_or("").to_string()).collect()
        };
        let texts_0 = make_col_texts(0);
        let texts_1 = if is_two_col { make_col_texts(1) } else { Vec::new() };

        let mut clicked_para_any = false;

        // 外层统一留白行：单页模式下点击纸面最左/最右 8% 边沿空白直接翻页（未点中文字句子才生效）
        let (_, outer_resp) = ui.row().w_fill().justify_center().py(10.0).px(16.0).children_with_response(|ui| {
            let render_card_body = |ui: &mut Ui<'_>| {
                if items.is_empty() {
                    ui.text("本页暂无可显示文字").text_size(fs).text_color(muted_fg);
                }
                if is_two_col {
                    // 双栏：左栏为当前页、右栏为下一页，中缝留呼吸间隔
                    ui.row().w(card_w - 48.0).h(ch).gap(28.0).children(|ui| {
                        ui.column().w(cw).h(ch).children(|ui| {
                            clicked_para_any |= self.draw_para_items_loop(ui, items.clone(), 0, cw, &texts_0);
                        });
                        ui.column().w(cw).h(ch).children(|ui| {
                            clicked_para_any |= self.draw_para_items_loop(ui, items.clone(), 1, cw, &texts_1);
                        });
                    });
                } else {
                    self.draw_para_items_loop(ui, items, 0, cw, &texts_0);
                }
            };

            if is_cont {
                // 连续滑动：纸卡自然高度，外层 ui.scroll() 顺势滚完整章（不固定高防裁切）
                ui.column().w(card_w).bg(paper.paper_bg()).rounded(12.0).px(24.0).py(24.0).children(|ui| {
                    render_card_body(ui);
                });
            } else {
                ui.column().w(card_w).h(card_h).bg(paper.paper_bg()).rounded(12.0).px(24.0).py(24.0).children(|ui| {
                    render_card_body(ui);
                });
            }
        });

        if outer_resp.clicked() && !clicked_para_any && !self.page_compare && !is_cont {
            if let Some((px, _)) = ui.pointer() {
                let rr = outer_resp.rect();
                let span = rr.w.max(1.0);
                let rel = (px - rr.x) / span;
                if rel < 0.08 {
                    self.go_step_prev();
                } else if rel > 0.92 {
                    self.go_step_next();
                }
            }
        }
        let _ = surf;
    }

    /// 共用段落渲染循环：栏位过滤、逐词高亮 runs、内联双语译文、选中工具条、注释/专注自动脚注预览；返回是否点中了文字句
    fn draw_para_items_loop(&mut self, ui: &mut Ui<'_>, items: Vec<ParaDraw>, col_filter: usize, col_w: f32, para_texts: &[String]) -> bool {
        let paper = self.settings.paper_theme;
        let fg = paper.text_fg();
        let muted_fg = paper.muted_fg();
        let surf = ui.theme().surface;
        let focus_mode = self.settings.focus_mode;
        let note_card_w = (col_w - 8.0).max(180.0);
        let mut clicked_any = false;

        for item in items.into_iter().filter(|it| it.col_slot == col_filter) {
            if item.is_heading {
                let h_fg = if focus_mode == 1 && !item.is_focused { fg.alpha(0.35) } else { fg };
                let reveal = self.reveal_para_start == Some(item.start);
                let (_, r) = ui.column().w(col_w).pt(item.pt).pb(item.pb).children_with_response(|ui| {
                    ui.text(&item.plain).font_bold().text_size(item.font_size).line_height(item.line_height).text_color(h_fg).w(col_w);
                });
                if reveal {
                    ui.scroll_into_view(&r);
                    self.reveal_para_start = None;
                }
                continue;
            }

            let pfs = item.font_size;
            let plh = item.line_height;
            let runs = item.runs.clone();
            let reveal = self.reveal_para_start == Some(item.start);
            let run_fg = if focus_mode == 1 && !item.is_focused { fg.alpha(0.38) } else { fg };
            let wrap_bg = if focus_mode == 2 && item.is_focused { paper.active_sentence_bg() } else { paper.paper_bg().alpha(0.0) };
            let pstart = item.para_start;
            let is_sel_item = self.selected_range.map(|(s, _)| s >= item.start && s < item.end).unwrap_or(false);

            let (clicked_key, r) = ui.column().w(col_w).bg(wrap_bg).rounded(8).pt(item.pt).pb(item.pb).children_with_response(|ui| {
                ui.rich_text::<usize>(move |t| {
                    for (piece, key, bg_opt) in runs {
                        let mut run = t.link(piece, key).text_color(run_fg);
                        if let Some(bg) = bg_opt {
                            run = run.bg(bg);
                        }
                    }
                })
                .text_size(pfs)
                .line_height(plh)
                .w(col_w)
                .selectable()
                .clicked_key()
            });
            if reveal {
                ui.scroll_into_view(&r);
                self.reveal_para_start = None;
            }
            if let Some(key_byte) = clicked_key {
                clicked_any = true;
                if let Some((s, e)) = self.sentence_bounds_containing(key_byte) {
                    self.select_range(s, e);
                }
            }

            // 内联双语：段下紧跟该段译文（小号柔和色，原文字号与层级清晰分开；复用现成自动预取缓存）
            if self.settings.inline_bilingual {
                if let Some((ts, te)) = item.tr_after {
                    let tk = crate::state::TransKey { target_lang: self.settings.translate.target_lang.clone(), page: self.page_index, start: ts, end: te };
                    let tr_pair = self.tr_results.get(&tk).cloned();
                    let tr_pend = self.is_translating_key(&tk);
                    let mut retry_inline = false;
                    ui.column().w(col_w).pt(1.0).pb(4.0).children(|ui| {
                        if let Some(pair) = &tr_pair {
                            if pair.error.is_none() && !pair.translated.is_empty() {
                                ui.text(&pair.translated).text_size((pfs - 2.0).max(11.0)).line_height((plh * 0.9).max(17.0)).text_color(fg.alpha(0.72)).w(col_w);
                            } else if pair.error.is_some() {
                                ui.row().gap(6.0).items_center().children(|ui| {
                                    ui.text("这段译文没出来").text_size(11).text_color(muted_fg);
                                    if ui.button("重试").outline().small().clicked() {
                                        retry_inline = true;
                                    }
                                });
                            }
                        } else if tr_pend {
                            ui.text("译文生成中…").text_size(11).text_color(muted_fg).w(col_w);
                        }
                    });
                    if retry_inline {
                        self.retry_parallel_key(&tk);
                    }
                }
            }

            // 选中段轻工具条 + 就地译文小卡 + 脚注预览；专注模式下聚焦段自动展开引用脚注（无需鼠标点选）
            let src_txt = item.src_para_text.clone();
            let sel_notes = if is_sel_item { crate::reading_focus::find_reference_notes(para_texts, &src_txt) } else { Vec::new() };
            let auto_notes = if !is_sel_item && focus_mode > 0 && item.is_focused {
                crate::reading_focus::find_reference_notes(para_texts, &src_txt)
            } else { Vec::new() };

            if is_sel_item {
                let split_on = self.sentence_split_paras.contains(&pstart);
                ui.row().w(col_w).gap(6.0).items_center().pb(6.0).children(|ui| {
                    if ui.button("译这句").primary().small().tooltip("在本句下方直接显示译文；按 Esc 收起").clicked() {
                        self.translate_selected_inline();
                    }
                    if ui.button("朗读此句").outline().small().clicked() {
                        self.start_reading_selected();
                    }
                    let split_lbl = if split_on { "合并段落" } else { "一句一行" };
                    if ui.button(split_lbl).outline().small().clicked() {
                        if split_on {
                            self.sentence_split_paras.remove(&pstart);
                        } else {
                            self.sentence_split_paras.insert(pstart);
                        }
                    }
                });

                let sel_rng = self.selected_range.unwrap_or((0, 0));
                let sel_pair = self.tr_results.iter().find(|(k, _)| {
                    k.page == self.page_index && sel_rng.0 < k.end && k.start < sel_rng.1
                }).map(|(k, p)| (k.clone(), p.clone()));
                let sel_pending = self.tr_pending.values().any(|k| {
                    k.page == self.page_index && sel_rng.0 < k.end && k.start < sel_rng.1
                });
                if sel_pair.is_some() || sel_pending {
                    ui.column().w(note_card_w).bg(surf).rounded(10).p(10).gap(6).mb(8.0).children(|ui| {
                        ui.row().w(note_card_w - 20.0).items_center().justify_between().children(|ui| {
                            ui.text("译文").font_medium().text_size(12).text_color(muted_fg);
                            if ui.button("收起").ghost().small().clicked() {
                                self.selected_range = None;
                            }
                        });
                        if sel_pending {
                            ui.row().gap(6.0).items_center().children(|ui| {
                                ui.spinner();
                                ui.text("正在翻译…").text_size(13).text_color(muted_fg);
                            });
                        } else if let Some((tk, pair)) = &sel_pair {
                            if let Some(err) = &pair.error {
                                ui.text(crate::reading_focus::friendly_translate_error(err)).text_size(13).line_height(20).text_color(fg).w(note_card_w - 20.0);
                                if ui.button("重试").outline().small().clicked() {
                                    self.tr_results.remove(tk);
                                    self.translate_selected_inline();
                                }
                            } else {
                                ui.text(&pair.translated).text_size(14).line_height(22).text_color(fg).w(note_card_w - 20.0);
                                let tr_txt = pair.translated.clone();
                                ui.row().gap(8.0).children(|ui| {
                                    if ui.button("朗读译文").outline().small().clicked() {
                                        self.speak_translated_text(&tr_txt);
                                    }
                                    if ui.button("复制译文").outline().small().clicked() {
                                        ui.copy_text(&tr_txt);
                                        self.toast("已复制译文");
                                    }
                                    if ui.button("重译").outline().small().clicked() {
                                        self.tr_results.remove(tk);
                                        self.translate_selected_inline();
                                    }
                                });
                            }
                        }
                    });
                }
            }

            let notes_to_show = if is_sel_item { sel_notes } else { auto_notes };
            if !notes_to_show.is_empty() {
                ui.column().w(note_card_w).bg(surf).rounded(10).p(10).gap(6).mb(8.0).children(|ui| {
                    ui.row().w(note_card_w - 20.0).items_center().justify_between().children(|ui| {
                        ui.text(if is_sel_item { "注释" } else { "脚注预览 · 随聚焦段自动更新" }).font_medium().text_size(11).text_color(muted_fg);
                        if is_sel_item && ui.button("关闭").ghost().small().clicked() {
                            self.selected_range = None;
                        }
                    });
                    for (mk, body) in notes_to_show {
                        let tag_txt = mk.clone();
                        let body_txt = body.clone();
                        ui.row().w(note_card_w - 20.0).gap(6.0).items_center().children(|ui| {
                            ui.text(&tag_txt).text_size(12).font_bold().text_color(Color::hex(0x2563EB)).w(28.0);
                            ui.text(&body_txt).text_size(12).line_height(19).text_color(fg).w(note_card_w - 20.0 - 34.0);
                        });
                    }
                });
            }
        }
        clicked_any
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
        let select_row_bg = paper.selected_bg();
        let word_hi_bg = Color::hex(0xFBBF24).alpha(0.92);
        let word_hi_fg = Color::hex(0x1F2937);
        let fg = paper.text_fg();
        let muted_fg = paper.muted_fg();
        let fs = self.settings.font_size.clamp(14.0, 24.0);
        let lh = fs * 1.5;

        let target_label: String = crate::translate::target_lang_options()
            .into_iter()
            .find(|(code, _)| *code == self.settings.translate.target_lang)
            .map(|(_, label)| label.to_string())
            .unwrap_or_else(|| "译文".to_string());

        let mut rows: Vec<RowView> = Vec::new();
        if let Some(snap) = &self.current_snap {
            for p in &snap.paras {
                let source = snap.text.get(p.start..p.end).unwrap_or("").to_string();
                if source.trim().chars().count() < 2 { continue; }
                let key = crate::state::TransKey {
                    target_lang: self.settings.translate.target_lang.clone(),
                    page: self.page_index,
                    start: p.start,
                    end: p.end,
                };
                let pair = self.tr_results.get(&key).cloned();
                let pending = self.is_translating_key(&key);
                let highlighted = self.selected_range.map(|(s, e)| s < key.end && key.start < e).unwrap_or(false);
                rows.push(RowView { key, source, is_heading: matches!(p.kind, BlockKind::Heading(_)), pair, pending, highlighted });
            }
        }

        let active_seg = self.current_active_seg_range();
        let active_word = self.current_active_word_range();

        let follow_anchor: Option<usize> = active_seg
            .and_then(|(as_s, _)| rows.iter().find(|r| as_s >= r.key.start && as_s < r.key.end).map(|r| r.key.start))
            .or_else(|| {
                let cs = self.tts_snap.seg_global_range?;
                self.trans_speak_map.iter().find(|m| m.global_range.0 < cs.1 && cs.0 < m.global_range.1).map(|m| m.key.start)
            });
        if let Some(anchor) = follow_anchor {
            if self.last_follow_range.map(|r| r.0 != anchor).unwrap_or(true) {
                self.reveal_para_start = Some(anchor);
                self.last_follow_range = Some((anchor, anchor + 1));
            }
        } else if self.last_follow_range.is_some() {
            self.last_follow_range = None;
        }

        let done_count = rows.iter().filter(|r| r.pair.as_ref().map(|p| p.error.is_none() && !p.translated.is_empty()).unwrap_or(false)).count();
        let total_count = rows.len();

        let left_w = if self.show_left { 236.0 } else { 0.0 };
        let right_w = if self.show_right { 348.0 } else { 0.0 };
        let center_w = self.last_viewport.0 - left_w - right_w;
        let card_w_max = (center_w - 28.0).max(340.0);
        let col_inner_w = ((card_w_max - 32.0 - 20.0 - 16.0) / 2.0).max(130.0).floor();
        let col_w = col_inner_w;
        let row_text_w = col_inner_w * 2.0 + 16.0;
        let card_inner_w = row_text_w + 20.0;
        let card_w = card_inner_w + 32.0;

        let mut copy_msg = false;
        let mut clicked_info: Option<(usize, usize, crate::state::TransKey)> = None;

        ui.row().w_fill().justify_center().py(10.0).px(14.0).children(|ui| {
            ui.column().w(card_w).bg(paper_bg).rounded(10).px(16).py(16).gap(8).children(|ui| {
                ui.row().w(card_inner_w).gap(16.0).items_center().pb(4.0).children(|ui| {
                    ui.text("原文").text_size(12).font_medium().text_color(muted_fg).w(col_w);
                    ui.row().w(col_w).justify_between().items_center().children(|ui| {
                        ui.text(format!("译文 · {target_label} · {done_count}/{total_count}")).text_size(12).font_medium().text_color(muted_fg).truncate();
                        if self.trans_tts_session {
                            if ui.button("停止译文").outline().small().clicked() {
                                self.stop_reading();
                            }
                        } else if ui.button("连读译文").outline().small().tooltip("连续朗读本页已译段落并实时逐词高亮").clicked() {
                            self.start_reading_page_translation();
                        }
                    });
                });

                if rows.is_empty() {
                    ui.text("本页暂无文本内容").text_size(fs).text_color(muted_fg);
                }

                for r in rows {
                    let row_key = r.key.clone();
                    let is_h = r.is_heading;
                    let row_hi = r.highlighted;
                    let row_err: Option<String> = r.pair.as_ref().and_then(|p| p.error.clone());
                    let row_tr: String = r.pair.as_ref().map(|p| p.translated.clone()).unwrap_or_default();
                    let has_tr = row_err.is_none() && !row_tr.trim().is_empty();
                    let has_err = row_err.is_some();
                    let row_pending = r.pending;

                    let row_card_bg = if row_hi { select_row_bg } else { card_bg };
                    let rfs = if is_h { fs * 1.12 } else { fs };
                    let rlh = if is_h { rfs * 1.4 } else { lh };
                    let src_key = row_key.start;
                    let dst_key = row_key.start;

                    // 原文仅给当前词局部区间上底色（行背景走外框容器，绝不叠句级 run.bg 造成跨行拼接块）
                    let mut l_offsets = BTreeSet::new();
                    l_offsets.insert(0);
                    l_offsets.insert(r.source.len());
                    if let Some((a, b)) = active_word {
                        let la = a.max(row_key.start).saturating_sub(row_key.start);
                        let lb = b.min(row_key.end).saturating_sub(row_key.start);
                        if la < lb && r.source.is_char_boundary(la) && r.source.is_char_boundary(lb) {
                            l_offsets.insert(la);
                            l_offsets.insert(lb);
                        }
                    }
                    let lpts: Vec<usize> = l_offsets.into_iter().collect();
                    let mut left_runs: Vec<(String, bool)> = Vec::new();
                    for w in lpts.windows(2) {
                        let (la, lb) = (w[0], w[1]);
                        if lb <= la { continue; }
                        let Some(piece) = r.source.get(la..lb) else { continue };
                        let is_hi = active_word.map(|(wa, wb)| {
                            let ga = row_key.start + la;
                            let gb = row_key.start + lb;
                            ga < wb && wa < gb
                        }).unwrap_or(false);
                        left_runs.push((piece.to_string(), is_hi));
                    }

                    let tr_w_rng = self.trans_highlight_word_for_row(&row_key, &row_tr);
                    let mut rcuts = BTreeSet::new();
                    rcuts.insert(0);
                    rcuts.insert(row_tr.len());
                    if let Some((wa, wb)) = tr_w_rng {
                        if row_tr.is_char_boundary(wa) && row_tr.is_char_boundary(wb) && wa < wb {
                            rcuts.insert(wa);
                            rcuts.insert(wb);
                        }
                    }
                    let rpts: Vec<usize> = rcuts.into_iter().collect();
                    let mut right_runs: Vec<(String, bool)> = Vec::new();
                    for w in rpts.windows(2) {
                        let (a, b) = (w[0], w[1]);
                        if b <= a { continue; }
                        let Some(piece) = row_tr.get(a..b) else { continue };
                        let is_hi = tr_w_rng.map(|(wa, wb)| a < wb && wa < b).unwrap_or(false);
                        right_runs.push((piece.to_string(), is_hi));
                    }

                    let reveal = self.reveal_para_start == Some(row_key.start);

                    let (inner_click, outer_resp) = ui.column().w(card_inner_w).bg(row_card_bg).rounded(8).p(10).gap(6).children_with_response(|ui| {
                        let pair_hits = ui.row().w(row_text_w).items_stretch().gap(16.0).children_with_response(|ui| {
                            let l_col = ui.column().w(col_w).children_with_response(|ui| {
                                ui.rich_text::<usize>(move |t| {
                                    for (piece, hi) in left_runs {
                                        let mut run = t.link(piece, src_key).text_color(if hi { word_hi_fg } else { fg });
                                        if is_h { run = run.font_bold(); }
                                        if hi { run = run.bg(word_hi_bg); }
                                    }
                                })
                                .text_size(rfs)
                                .line_height(rlh)
                                .w_fill()
                                .clicked_key()
                            });
                            let r_col = ui.column().w(col_w).children_with_response(|ui| {
                                if row_pending {
                                    ui.row().gap(6.0).items_center().children(|ui| {
                                        ui.spinner();
                                        ui.text("翻译中…").text_size(13).text_color(muted_fg);
                                    });
                                    None
                                } else if let Some(err) = &row_err {
                                    ui.text(crate::ui_kit::truncate_chars(err, 60)).text_size(13).line_height(20).w_fill().text_color(muted_fg);
                                    None
                                } else if has_tr {
                                    ui.rich_text::<usize>(move |t| {
                                        for (piece, hi) in right_runs {
                                            let mut run = t.link(piece, dst_key).text_color(if hi { word_hi_fg } else { fg });
                                            if is_h { run = run.font_bold(); }
                                            if hi { run = run.bg(word_hi_bg); }
                                        }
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
                        });

                        let clicked = pair_hits.0.0.is_some() || pair_hits.0.1.is_some();
                        if row_hi {
                            let tr_for_tts = row_tr.clone();
                            let btn_key = row_key.clone();
                            ui.row().w(row_text_w).gap(8.0).items_center().pt(2.0).children(|ui| {
                                if ui.button("朗读原文").outline().small().clicked() {
                                    self.speak_range_once(btn_key.start, btn_key.end);
                                }
                                if ui.button("朗读译文").outline().small().disabled(!has_tr).clicked() {
                                    if has_tr { self.speak_translated_key(&tr_for_tts, Some(btn_key.clone())); }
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
                        clicked
                    });

                    if reveal {
                        ui.scroll_into_view(&outer_resp);
                        self.reveal_para_start = None;
                    }
                    if inner_click {
                        clicked_info = Some((row_key.start, row_key.end, row_key.clone()));
                    }
                }
            });
        });

        if let Some((s, e, key)) = clicked_info {
            self.select_range(s, e);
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
        let playing_now = tts_active && !tts_paused;

        let play_label = if playing_now {
            "暂停"
        } else if tts_paused {
            "继续"
        } else if !self.page_compare && self.settings.read_layout_mode == 2 {
            "朗读本章"
        } else {
            "朗读本页"
        };
        let play_icon = if playing_now { IconName::Pause } else { IconName::Play };
        let dot_col = if playing_now {
            Color::hex(0x22C55E)
        } else if tts_paused {
            Color::hex(0xF59E0B)
        } else {
            ui.theme().muted_foreground
        };
        let preparing_sound = playing_now && (
            self.edge.as_ref().map(|e| e.is_synthesizing_pending()).unwrap_or(false)
            || (!self.active_tts_is_edge && self.tts_snap.active_seg.is_none() && self.tts_snap.started_count == 0)
        );
        let status_text = if let Some(pl) = &self.preview_label {
            if tts_active { format!("{pl}…") } else { format!("{pl}完成") }
        } else if preparing_sound {
            "正在准备声音…".to_string()
        } else if playing_now {
            format!("正在朗读 · {}", self.companion_focus().0)
        } else if tts_paused {
            "已暂停".to_string()
        } else if self.last_page_read_finished {
            if page + 1 >= pc { "全书已读完".to_string() } else { "本页已读完".to_string() }
        } else if self.pending_read_after_ocr_page.is_some() || (self.ocr_working && self.page_segments.is_empty()) {
            "正在识别扫描文字…".to_string()
        } else {
            "空闲".to_string()
        };

        let total_trans_segs = self.trans_speak_map.len();
        let seg_progress = if total_trans_segs > 0 && tts_active {
            let cur_seg = self.tts_snap.seg_global_range.unwrap_or((0, 0));
            let idx = self.trans_speak_map.iter().position(|m| {
                m.global_range.0 < cur_seg.1 && cur_seg.0 < m.global_range.1
            }).unwrap_or(0);
            format!("第 {}/{} 段", (idx + 1).min(total_trans_segs), total_trans_segs)
        } else {
            let total_segs = self.page_segments.len();
            if total_segs > 0 && playing_now && self.reading_page_index == page {
                let cur = (self.tts_seg_offset + self.tts_snap.active_seg.unwrap_or(0) + 1).min(total_segs);
                format!("第 {cur}/{total_segs} 段")
            } else {
                String::new()
            }
        };

        let mut speed_idx = self.settings.speed_idx.min(SPEED_OPTIONS.len() - 1);
        let speed_opts: Vec<(usize, &str)> = (0..SPEED_OPTIONS.len()).map(|i| (i, SPEED_OPTIONS[i].1)).collect();
        let mut auto_next = self.settings.auto_next_page;

        ui.row().w_fill().h(64.0).bg(surf).px(16.0).items_center().justify_between().gap(12.0).children(|ui| {
            // 左：唯一翻页组 + 朗读主控（翻页不在副栏重复出现）
            ui.row().items_center().gap(8.0).children(|ui| {
                let (prev_lbl, next_lbl) = self.page_turn_labels();
                let prev_dis = if prev_lbl == "上一章" { false } else { page == 0 };
                let next_dis = if next_lbl == "下一章" { false } else { page + 1 >= pc };
                let prev_r = ui.button(prev_lbl).outline().small().icon(IconName::ChevronLeft).disabled(prev_dis).response();
                ui.tooltip(&prev_r, format!("{prev_lbl}（快捷键 ←；点纸面左右边沿也可翻页）"));
                if prev_r.clicked() {
                    self.go_step_prev();
                }
                let play_r = ui.button(play_label).primary().icon(play_icon).response();
                ui.tooltip(&play_r, "朗读本页 / 暂停 / 继续（快捷键 空格）");
                if play_r.clicked() {
                    self.toggle_play_pause();
                }
                let next_r = ui.button(next_lbl).outline().small().icon_end(IconName::ChevronRight).disabled(next_dis).response();
                ui.tooltip(&next_r, format!("{next_lbl}（快捷键 →；阅读方式按 V 切换 分页/双栏/滑动）"));
                if next_r.clicked() {
                    self.go_step_next();
                }
                if tts_active || self.reading_session {
                    let stop_r = ui.button("停止").outline().small().response();
                    ui.tooltip(&stop_r, "停止本次朗读");
                    if stop_r.clicked() {
                        self.stop_reading();
                    }
                }
            });

            // 中：状态灯 + 实时状态文字 + 段进度（处理中明确转圈与文案）
            ui.row().w_fill().items_center().gap(6.0).px(4.0).children(|ui| {
                if preparing_sound {
                    ui.spinner();
                } else {
                    crate::ui_kit::dot(ui, dot_col);
                }
                ui.text(status_text).text_size(12).font_medium().muted().truncate();
                if !seg_progress.is_empty() {
                    ui.text(seg_progress).text_size(12).muted();
                }
            });

            // 右：语速与连读（拨了立即生效；选中句朗读入口统一在正文选中工具条）
            ui.row().items_center().gap(10.0).children(|ui| {
                let sr = ui.select(&mut speed_idx, &speed_opts).small().w(80.0).response();
                ui.tooltip(&sr, "朗读倍速（切换后从当前句接着读）");
                if sr.changed() {
                    self.settings.speed_idx = speed_idx;
                    self.save_settings_now();
                    if self.reading_session && tts_active {
                        let off = self.tts_snap.seg_global_range.map(|(s, _)| s);
                        self.start_reading_from(off);
                    }
                }
                let sw = ui.switch(&mut auto_next, "连读").response();
                ui.tooltip(&sw, "开启后读完本页自动接着读下一页");
                if sw.changed() {
                    self.settings.auto_next_page = auto_next;
                    self.save_settings_now();
                }
            });
        });
    }
}

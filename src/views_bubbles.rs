//! 阅读区底部胶囊工具条 + 单实例弹出气泡（伴读 / 翻译 / 排版）：互斥单开、浮在按钮正上方。

use cpui::{Align, Color, IconName, Key, Place, Side, Ui};

use crate::persist::SPEED_OPTIONS;
use crate::state::{ReaderApp, SLEEP_OPTIONS};
use crate::translate::target_lang_options;

impl ReaderApp {
    pub(crate) fn draw_bottom_bar(&mut self, ui: &mut Ui<'_>) {
        let surf = ui.theme().surface;
        let paper = self.settings.paper_theme;
        let muted_fg = paper.muted_fg();
        let border_c = muted_fg.alpha(0.24);
        let page = self.page_index;
        let pc = self.page_count();
        let tts_active = self.tts_snap.active;
        let tts_paused = self.tts_snap.paused;
        let playing_now = tts_active && !tts_paused;

        let play_label = if playing_now {
            "暂停"
        } else if tts_paused {
            "继续"
        } else if self.page_turn_labels().1 == "下一章" {
            "朗读本章"
        } else {
            "朗读本页"
        };
        let play_icon = if playing_now { IconName::Pause } else { IconName::Play };
        let preparing_sound = playing_now && (
            self.edge.as_ref().map(|e| e.is_synthesizing_pending()).unwrap_or(false)
            || (!self.active_tts_is_edge && self.tts_snap.active_seg.is_none() && self.tts_snap.started_count == 0)
        );
        let dot_col = if playing_now {
            Color::hex(0x22C55E)
        } else if tts_paused {
            Color::hex(0xF59E0B)
        } else {
            muted_fg
        };

        let show_status = playing_now || tts_paused || self.preview_label.is_some() || self.last_page_read_finished
            || self.pending_read_after_ocr_page.is_some() || (self.ocr_working && self.page_segments.is_empty());
        let status_text = if let Some(pl) = &self.preview_label {
            format!("{pl}…")
        } else if preparing_sound {
            "正在准备声音…".to_string()
        } else if playing_now {
            let seg_progress = if !self.page_segments.is_empty() && self.reading_page_index == page {
                let cur = (self.tts_seg_offset + self.tts_snap.active_seg.unwrap_or(0) + 1).min(self.page_segments.len());
                format!(" · 第 {cur}/{} 段", self.page_segments.len())
            } else { String::new() };
            format!("正在朗读 · {}{}", self.companion_focus().0, seg_progress)
        } else if tts_paused {
            "已暂停".to_string()
        } else if self.last_page_read_finished {
            if page + 1 >= pc { "全书已读完".to_string() } else { "本页已读完".to_string() }
        } else {
            "正在识别文字…".to_string()
        };

        let cur_kind = self.bubble_kind;
        let has_stop = tts_active || self.reading_session;

        let mut comp_r: Option<cpui::Response> = None;
        let mut tr_r: Option<cpui::Response> = None;
        let mut layout_r: Option<cpui::Response> = None;
        ui.row().w_fill().h(76.0).justify_center().items_center().children(|ui| {
            ui.column().items_center().gap(4.0).children(|ui| {
                ui.column().h(18.0).justify_center().children(|ui| {
                    if show_status {
                        ui.row().justify_center().items_center().gap(5.0).children(|ui| {
                            if preparing_sound { ui.spinner(); } else { crate::ui_kit::dot(ui, dot_col); }
                            ui.text(&status_text).text_size(11).text_color(muted_fg);
                        });
                    }
                });

                ui.row().bg(border_c).rounded(21.0).p(1.0).children(|ui| {
                    ui.row().bg(surf).rounded(20.0).px(10.0).py(5.0).items_center().gap(6.0).children(|ui| {
                        // 核心翻页与朗读一键直达（位置固定，永不因状态改变左右跑动）
                        let (prev_lbl, next_lbl) = self.page_turn_labels();
                        let prev_dis = if prev_lbl == "上一章" { false } else { page == 0 };
                        let next_dis = if next_lbl == "下一章" { false } else { page + 1 >= pc };
                        let pr = ui.button(prev_lbl).outline().small().icon(IconName::ChevronLeft).disabled(prev_dis).response();
                        ui.tooltip(&pr, format!("{prev_lbl}（←）"));
                        if pr.clicked() { self.go_step_prev(); }

                        let pb = ui.button(play_label).primary().icon(play_icon).small().response();
                        ui.tooltip(&pb, "朗读 / 暂停 / 继续（空格键）");
                        if pb.clicked() { self.toggle_play_pause(); }

                        let nr = ui.button(next_lbl).outline().small().icon_end(IconName::ChevronRight).disabled(next_dis).response();
                        ui.tooltip(&nr, format!("{next_lbl}（→；按 V 切阅读方式）"));
                        if nr.clicked() { self.go_step_next(); }

                        if has_stop {
                            if ui.button("停止").outline().small().clicked() {
                                self.stop_reading();
                            }
                        }

                        // 三个气泡面板入口按钮（点击弹出气泡；打开中的按钮高亮 primary 一眼可辨）
                        let cb = if cur_kind == 1 { ui.button("伴读").primary().small() } else { ui.button("伴读").outline().small() };
                        let cr = cb.tooltip("伴读设置：语速、连读、多角色与声线").response();
                        comp_r = Some(cr);

                        let tb = if cur_kind == 2 { ui.button("翻译").primary().small() } else { ui.button("翻译").outline().small() };
                        let tr_resp = tb.tooltip("翻译：原文/双语/对照、目标语言与当前译文").response();
                        tr_r = Some(tr_resp);

                        let lb = if cur_kind == 3 { ui.button("排版").primary().small() } else { ui.button("排版").outline().small() };
                        let lr = lb.tooltip("排版：字体、字号、阅读方式、专注与纸张").response();
                        layout_r = Some(lr);
                    });
                });
            });
        });


        self.bubble_btn_rects = [comp_r.map(|r| r.rect()), tr_r.map(|r| r.rect()), layout_r.map(|r| r.rect())];
        // 点击工具条切换当前唯一气泡（再点当前按钮收起，点另一项直接切过去）
        if comp_r.map(|r| r.clicked()).unwrap_or(false) {
            self.bubble_kind = if self.bubble_kind == 1 { 0 } else { 1 };
        }
        if tr_r.map(|r| r.clicked()).unwrap_or(false) {
            self.bubble_kind = if self.bubble_kind == 2 { 0 } else { 2 };
        }
        if layout_r.map(|r| r.clicked()).unwrap_or(false) {
            self.bubble_kind = if self.bubble_kind == 3 { 0 } else { 3 };
        }

        self.draw_active_bubble_overlay(ui);
    }

    fn draw_active_bubble_overlay(&mut self, ui: &mut Ui<'_>) {
        self.bubble_open_bits = match self.bubble_kind { 1 => 1, 2 => 2, 3 => 4, _ => 0 };
        if self.bubble_kind == 0 {
            self.bubble_panel_rect = None;
            return;
        }
        // Esc 优先关闭气泡（气泡关着时不吞 Esc，交由正文清空选中逻辑处理）
        if ui.take_key(Key::Escape) {
            self.bubble_kind = 0;
            self.bubble_open_bits = 0;
            self.bubble_panel_rect = None;
            return;
        }

        let kind = self.bubble_kind;
        let idx = (kind.saturating_sub(1) as usize).min(2);
        let Some(anchor_rect) = self.bubble_btn_rects[idx] else {
            self.bubble_kind = 0;
            self.bubble_open_bits = 0;
            return;
        };

        let win_w = self.last_viewport.0.max(320.0);
        let win_h = self.last_viewport.1.max(320.0);
        let surf_c = ui.theme().surface;
        let rim_c = ui.theme().muted_foreground.alpha(0.22);
        // 顶部到工具条上方区域的透明点击遮罩（不覆盖底部胶囊按钮，保证点工具条按钮切换气泡正常工作）
        let bg_h = (win_h - 80.0).max(0.0);
        let (_, bg_r) = ui.overlay(Place::At(0.0, 0.0)).w(win_w).h(bg_h).children_with_response(|ui| {
            ui.column().w(win_w).h(bg_h).children(|_| {});
        });

        let place = Place::Anchored { anchor: anchor_rect, side: Side::Top, align: Align::Center };
        self.bubble_close_flag = false;
        let (_, bub_outer) = ui.overlay(place).w(358.0).bg(rim_c).rounded(14.0).p(1.0).children_with_response(|ui| {
            ui.column().w(356.0).bg(surf_c).rounded(13.0).p(13.0).children(|ui| {
                match kind {
                    1 => self.draw_companion_bubble(ui),
                    2 => self.draw_translate_bubble(ui),
                    _ => self.draw_layout_bubble(ui),
                }
            });
        });
        let panel_rect = bub_outer.rect();
        self.bubble_panel_rect = Some(panel_rect);

        if self.bubble_close_flag {
            self.bubble_close_flag = false;
            self.bubble_kind = 0;
        } else if bg_r.clicked() {
            // 双保险确认点在气泡外
            let outside = match ui.pointer() {
                Some((px, py)) => !(px >= panel_rect.x && px <= panel_rect.x + panel_rect.w && py >= panel_rect.y && py <= panel_rect.y + panel_rect.h),
                None => true,
            };
            if outside {
                self.bubble_kind = 0;
            }
        }
        self.bubble_open_bits = match self.bubble_kind { 1 => 1, 2 => 2, 3 => 4, _ => 0 };
    }

    fn draw_companion_bubble(&mut self, ui: &mut Ui<'_>) {
        // 只放最常用的伴读开关；角色声线微调与自动配声收在「设置 → 角色声线」卡里
        let fg = ui.theme().foreground;
        let muted_fg = ui.theme().muted_foreground;
        let mut m_on = self.settings.multi_role;
        let mut s_idx = self.sleep_idx.min(SLEEP_OPTIONS.len() - 1);
        let s_opts: Vec<(usize, &str)> = (0..SLEEP_OPTIONS.len()).map(|i| (i, SLEEP_OPTIONS[i].1)).collect();

        ui.column().w(330.0).gap(9.0).children(|ui| {
            ui.row().w(330.0).items_center().justify_between().children(|ui| {
                ui.text("伴读").font_medium().text_size(14).text_color(fg);
                if ui.button("收起").ghost().small().clicked() {
                    self.bubble_close_flag = true;
                }
            });

            if self.can_undo_voice_change() {
                ui.row().w(330.0).items_center().justify_between().children(|ui| {
                    ui.text("刚改过配音/语音").text_size(11).text_color(muted_fg);
                    if ui.button("撤销").outline().small().clicked() {
                        self.undo_last_voice_change();
                    }
                });
            }

            ui.row().w(330.0).items_center().gap(6.0).children(|ui| {
                ui.text("声音").text_size(12).text_color(muted_fg).w(36.0);
                for (m, label) in [(crate::persist::TtsMode::EdgeOnline, "在线自然声"), (crate::persist::TtsMode::System, "系统语音")] {
                    let cur = self.settings.tts_mode == m;
                    let b = if cur { ui.button(label).primary().small() } else { ui.button(label).outline().small() };
                    if b.clicked() && !cur {
                        self.set_tts_mode(m);
                    }
                }
            });

            let cur_speed_idx = self.settings.speed_idx.min(SPEED_OPTIONS.len() - 1);
            let speed_lbl = SPEED_OPTIONS.get(cur_speed_idx).map(|x| x.1).unwrap_or("1.0×");
            let mut an = self.settings.auto_next_page;
            ui.row().w(330.0).items_center().gap(6.0).children(|ui| {
                ui.text("语速").text_size(12).text_color(muted_fg).w(36.0);
                if ui.button("-").outline().small().clicked() && cur_speed_idx > 0 {
                    self.settings.speed_idx = cur_speed_idx - 1;
                    self.save_settings_now();
                    if self.reading_session && self.tts_snap.active {
                        let off = self.tts_snap.seg_global_range.map(|(s, _)| s);
                        self.start_reading_from(off);
                    }
                }
                ui.text(speed_lbl).text_size(13).font_medium().text_color(fg).w(44.0);
                if ui.button("+").outline().small().clicked() && cur_speed_idx + 1 < SPEED_OPTIONS.len() {
                    self.settings.speed_idx = cur_speed_idx + 1;
                    self.save_settings_now();
                    if self.reading_session && self.tts_snap.active {
                        let off = self.tts_snap.seg_global_range.map(|(s, _)| s);
                        self.start_reading_from(off);
                    }
                }
                let ab = if an { ui.button("连读").primary().small() } else { ui.button("连读").outline().small() };
                if ab.tooltip("读完本页自动接着读下一页").clicked() {
                    an = !an;
                    self.settings.auto_next_page = an;
                    self.save_settings_now();
                }
            });

            ui.row().w(330.0).items_center().justify_between().children(|ui| {
                let sw = ui.switch(&mut m_on, "有声书多角色").response();
                ui.tooltip(&sw, "不同角色用不同声线；声线分配在设置页「角色声线」调整");
                if sw.changed() {
                    self.set_multi_role(m_on);
                }
                let sr = ui.select(&mut s_idx, &s_opts).small().w(116.0).response();
                ui.tooltip(&sr, "定时停止朗读");
                if sr.changed() {
                    self.set_sleep_option(s_idx);
                }
            });
        });
    }

    fn draw_translate_bubble(&mut self, ui: &mut Ui<'_>) {
        // 只放常用翻译控制：三态、目标语言、译当前句、译文结果；接口/模型/Key 统一在设置页配置
        let fg = ui.theme().foreground;
        let muted_fg = ui.theme().muted_foreground;
        let paper_bg = self.settings.paper_theme.card_bg();
        let lang_opts = target_lang_options();
        let cur_lang_label = lang_opts.iter().find(|(c, _)| *c == self.settings.translate.target_lang).map(|(_, l)| *l).unwrap_or("English");

        ui.column().w(330.0).gap(9.0).children(|ui| {
            ui.row().w(330.0).items_center().justify_between().children(|ui| {
                ui.text("翻译").font_medium().text_size(14).text_color(fg);
                if ui.button("收起").ghost().small().clicked() {
                    self.bubble_close_flag = true;
                }
            });

            let cur_tv = self.translation_view_idx();
            ui.row().w(330.0).items_center().gap(6.0).children(|ui| {
                for (idx, label) in [(0usize, "原文"), (1, "双语"), (2, "对照")] {
                    let b = if cur_tv == idx { ui.button(label).primary().small() } else { ui.button(label).outline().small() };
                    if b.clicked() && cur_tv != idx {
                        self.set_translation_view_mode(idx);
                    }
                }
            });

            ui.row().w(330.0).items_center().justify_between().children(|ui| {
                ui.text(format!("目标语言：{cur_lang_label}")).text_size(12).text_color(muted_fg);
                let tl = if self.show_trans_lang_picker { "收起" } else { "更换语言" };
                if ui.button(tl).outline().small().clicked() {
                    self.show_trans_lang_picker = !self.show_trans_lang_picker;
                }
            });
            if self.show_trans_lang_picker {
                let mut chosen: Option<String> = None;
                for chunk in lang_opts.chunks(3) {
                    ui.row().w(330.0).gap(4.0).children(|ui| {
                        for (code, label) in chunk {
                            let b = if self.settings.translate.target_lang == *code { ui.button(*label).primary().small().w(105.0) } else { ui.button(*label).outline().small().w(105.0) };
                            if b.clicked() {
                                chosen = Some(code.to_string());
                            }
                        }
                    });
                }
                if let Some(tl) = chosen {
                    self.settings.translate.target_lang = tl;
                    self.show_trans_lang_picker = false;
                    self.focus_trans_key = None;
                    self.save_settings_now();
                    if self.page_compare {
                        self.translate_whole_page_compare();
                    } else if self.settings.inline_bilingual {
                        self.last_parallel_page = None;
                    }
                }
            }

            if ui.button("译当前句").primary().small().w(330.0).clicked() {
                self.translate_current_focus_sentence();
            }

            let focus_snapshot = self.focused_translation().map(|(k, p)| (k.clone(), p.clone()));
            let focus_pending = self.is_focus_trans_pending();
            if focus_pending || focus_snapshot.is_some() {
                ui.column().w(330.0).bg(paper_bg).rounded(10.0).p(10.0).gap(6.0).children(|ui| {
                    if focus_pending {
                        ui.row().gap(6.0).items_center().children(|ui| {
                            ui.spinner();
                            ui.text("翻译中…").text_size(12).text_color(muted_fg);
                        });
                    } else if let Some((k, p)) = &focus_snapshot {
                        if let Some(err) = &p.error {
                            ui.text("翻译失败").text_size(11).text_color(muted_fg);
                            ui.text(crate::reading_focus::friendly_translate_error(err)).text_size(12).line_height(19).text_color(fg).w(308.0);
                            if ui.button("重试").outline().small().clicked() {
                                self.tr_results.remove(k);
                                self.translate_current_focus_sentence();
                            }
                        } else {
                            ui.text("译文已就绪").text_size(11).text_color(muted_fg);
                            ui.text(&p.translated).text_size(14).line_height(22).text_color(fg).w(308.0);
                            let tr_txt = p.translated.clone();
                            ui.row().gap(6.0).children(|ui| {
                                if ui.button("复制译文").outline().small().clicked() {
                                    ui.copy_text(&tr_txt);
                                    self.toast("已复制译文");
                                }
                                if ui.button("朗读译文").outline().small().clicked() {
                                    self.speak_translated_text(&tr_txt);
                                }
                            });
                        }
                    }
                });
            }
        });
    }

    fn draw_layout_bubble(&mut self, ui: &mut Ui<'_>) {
        let pdf_orig_for_font_hint = self.book.as_ref().map(|b| b.format == crate::model::BookFormat::Pdf).unwrap_or(false) && !self.settings.pdf_text_mode;
        let theme_fg = ui.theme().foreground;
        let muted_fg = ui.theme().muted_foreground;

        ui.column().w(296.0).gap(8.0).children(|ui| {
            ui.row().w(296.0).items_center().justify_between().children(|ui| {
                ui.text("排版与字体").font_medium().text_size(14).text_color(theme_fg);
                if ui.button("收起").ghost().small().clicked() {
                    self.bubble_close_flag = true;
                }
            });

            // 字体选择（当前字体高亮 primary；提示全称在 tooltip）
            let mut pick_font: Option<&'static str> = None;
            ui.row().w(296.0).items_center().gap(4.0).children(|ui| {
                for (key, label, full_tip) in crate::theme::READING_FONT_OPTIONS {
                    let cur = self.settings.font_family == key;
                    let b = if cur { ui.button(label).primary().small() } else { ui.button(label).outline().small() };
                    if b.tooltip(full_tip).clicked() && !cur {
                        pick_font = Some(key);
                    }
                }
            });
            if let Some(k) = pick_font {
                self.set_reading_font(k);
            }
            if pdf_orig_for_font_hint {
                ui.text("PDF 原版字形固定，选字体会切到文本模式生效").text_size(11).text_color(muted_fg).w(296.0);
            }

            // 字号 A- 16 A+
            ui.row().w(296.0).items_center().gap(8.0).children(|ui| {
                ui.text("字号").text_size(12).text_color(muted_fg).w(52.0);
                if ui.button("A-").outline().small().clicked() {
                    self.adjust_reading_font_size(-1.0);
                }
                ui.text(format!("{}", self.settings.font_size.round() as i32)).text_size(13).font_medium().text_color(theme_fg).w(28.0);
                if ui.button("A+").outline().small().clicked() {
                    self.adjust_reading_font_size(1.0);
                }
            });

            // 阅读方式：分页 / 双栏 / 滑动
            let cur_rm = self.settings.read_layout_mode;
            ui.row().w(296.0).items_center().gap(6.0).children(|ui| {
                ui.text("方式").text_size(12).text_color(muted_fg).w(52.0);
                for (m, label) in [(0u8, "分页"), (1u8, "双栏"), (2u8, "滑动")] {
                    let b = if cur_rm == m { ui.button(label).primary().small() } else { ui.button(label).outline().small() };
                    if b.clicked() && cur_rm != m {
                        self.set_read_layout_mode(m);
                    }
                }
            });

            // 专注：关闭 / 周边淡化 / 背景高亮
            let cur_fm = self.settings.focus_mode;
            ui.row().w(296.0).items_center().gap(6.0).children(|ui| {
                ui.text("专注").text_size(12).text_color(muted_fg).w(52.0);
                for (v, label) in [(0u8, "关闭"), (1u8, "周边淡化"), (2u8, "高亮")] {
                    let b = if cur_fm == v { ui.button(label).primary().small() } else { ui.button(label).outline().small() };
                    if b.clicked() && cur_fm != v {
                        self.settings.focus_mode = v;
                        self.save_settings_now();
                    }
                }
            });

            // 纸张颜色四选一
            let cur_paper = self.settings.paper_theme;
            ui.row().w(296.0).items_center().gap(6.0).children(|ui| {
                ui.text("纸张").text_size(12).text_color(muted_fg).w(52.0);
                for pt in crate::theme::PaperTheme::all() {
                    let label = pt.label();
                    let b = if cur_paper == pt { ui.button(label).primary().small() } else { ui.button(label).outline().small() };
                    if b.clicked() && cur_paper != pt {
                        self.settings.paper_theme = pt;
                        self.save_settings_now();
                    }
                }
            });
        });
    }
}


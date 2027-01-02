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

        let play_icon = if playing_now { IconName::Pause } else { IconName::Play };
        let preparing_sound = playing_now && (
            self.edge.as_ref().map(|e| e.is_synthesizing_pending()).unwrap_or(false)
            || (!self.active_tts_is_edge && self.tts_snap.active_seg.is_none() && self.tts_snap.started_count == 0)
        );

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
        let mut play_secondary = false;
        ui.row().w_fill().h(76.0).justify_center().items_center().children(|ui| {
            ui.column().items_center().gap(4.0).children(|ui| {
                // 朗读状态条：可点击打开伴读声线设置（合并入口之一，平时不显示不占位置）
                ui.column().h(20.0).justify_center().items_center().children(|ui| {
                    if show_status {
                        let sb = ui.button(&status_text).ghost().small().icon(IconName::Headphones).tooltip("伴读设置：声线、语速、连读、多角色（快捷键 B）");
                        comp_r = Some(sb.response());
                    }
                });

                // 纯图标精简胶囊（无文字）：上一页 | 播放/伴读合并主键 | 下一页 | 翻译 | 排版
                ui.row().bg(border_c).rounded(25.0).p(1.0).children(|ui| {
                    let (_, cap_r) = ui.row().bg(surf).rounded(24.0).px(10.0).py(5.0).items_center().gap(7.0).children_with_response(|ui| {
                        let (prev_lbl, next_lbl) = self.page_turn_labels();
                        let prev_dis = if prev_lbl == "上一章" { false } else { page == 0 };
                        let next_dis = if next_lbl == "下一章" { false } else { page + 1 >= pc };
                        let pr = ui.button(prev_lbl).outline().small().icon(IconName::ChevronLeft).icon_only().w(34.0).tooltip(format!("{prev_lbl}（←）")).disabled(prev_dis).response();
                        if pr.clicked() { self.go_step_prev(); }

                        // 伴读与播放合并为一个主按钮：单击播放/暂停，右键打开伴读设置
                        let pb = ui.button("朗读本页").primary().icon(play_icon).icon_only().w(44.0).tooltip("朗读 / 暂停（空格）；右键或按 B 打开伴读设置").response();
                        play_secondary = pb.secondary_clicked();
                        if pb.clicked() { self.toggle_play_pause(); }

                        let nr = ui.button(next_lbl).outline().small().icon(IconName::ChevronRight).icon_only().w(34.0).tooltip(format!("{next_lbl}（→）")).disabled(next_dis).response();
                        if nr.clicked() { self.go_step_next(); }

                        if has_stop {
                            if ui.button("停止").outline().small().icon(IconName::Close).icon_only().w(34.0).tooltip("停止朗读").clicked() {
                                self.stop_reading();
                            }
                        }

                        let tb = if cur_kind == 2 { ui.button("翻译").primary().small() } else { ui.button("翻译").outline().small() };
                        tr_r = Some(tb.icon(IconName::Globe).icon_only().w(36.0).tooltip("翻译：原文/双语/对照（伴读设置按 B）").response());

                        let lb = if cur_kind == 3 { ui.button("排版").primary().small() } else { ui.button("排版").outline().small() };
                        layout_r = Some(lb.icon(IconName::Type).icon_only().w(36.0).tooltip("排版：字体、字号、阅读方式与纸张").response());
                    });
                    self.toolbar_pill_rect = Some(cap_r.rect());
                });
            });
        });

        self.bubble_btn_rects = [comp_r.map(|r| r.rect()), tr_r.map(|r| r.rect()), layout_r.map(|r| r.rect())];
        // 点击工具条切换当前唯一气泡（伴读状态条、翻译、排版均单泡互斥）
        if comp_r.map(|r| r.clicked()).unwrap_or(false) {
            self.bubble_kind = if self.bubble_kind == 1 { 0 } else { 1 };
        }
        if play_secondary {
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
        // Esc 关闭（淡出期间不吞按键）
        if self.bubble_kind != 0 && ui.take_key(Key::Escape) {
            self.bubble_kind = 0;
        }
        let open_now = self.bubble_kind > 0;
        if open_now {
            self.last_bubble_kind = self.bubble_kind;
            if let Some(r) = self.toolbar_pill_rect {
                self.last_bubble_anchor = Some(r);
            }
        }
        let kind_to_draw = if open_now { self.bubble_kind } else { self.last_bubble_kind };
        let anchor_opt = self.last_bubble_anchor.or(self.toolbar_pill_rect);
        let Some(anchor_rect) = anchor_opt else {
            self.bubble_panel_rect = None;
            self.bubble_open_bits = 0;
            return;
        };

        let win_w = self.last_viewport.0.max(320.0);
        let win_h = self.last_viewport.1.max(320.0);
        let surf_c = ui.theme().surface;
        let rim_c = ui.theme().muted_foreground.alpha(0.22);
        let bg_h = (win_h - 96.0).max(0.0);

        let lift_anchor = cpui::Rect { x: anchor_rect.x, y: anchor_rect.y - 12.0, w: anchor_rect.w, h: anchor_rect.h };
        let place = Place::Anchored { anchor: lift_anchor, side: Side::Top, align: Align::Center };
        self.bubble_close_flag = false;

        // 官方原生 ui.reveal 淡入淡出：关闭时继续绘制并在 inert 状态平滑淡出，屏幕可见过渡且无障碍树立即干净
        let revealed: Option<(cpui::Rect, bool)> = ui.reveal("reader_top_bubble_fade", open_now).children(|ui, shown| {
            let (_, bg_r) = ui.overlay(Place::At(0.0, 0.0)).w(win_w).h(bg_h).children_with_response(|ui| {
                ui.column().w(win_w).h(bg_h).children(|_| {});
            });
            let (_, bub_outer) = ui.overlay(place).w(358.0).children_with_response(|ui| {
                ui.column().w(358.0).bg(rim_c).rounded(14.0).p(1.0).opacity(shown).children(|ui| {
                    ui.column().w(356.0).bg(surf_c).rounded(13.0).p(13.0).children(|ui| {
                        match kind_to_draw {
                            1 => self.draw_companion_bubble(ui),
                            2 => self.draw_translate_bubble(ui),
                            _ => self.draw_layout_bubble(ui),
                        }
                    });
                });
            });
            (bub_outer.rect(), bg_r.clicked())
        });

        if let Some((panel_rect, bg_clicked)) = revealed {
            self.bubble_panel_rect = Some(panel_rect);
            if self.bubble_close_flag {
                self.bubble_close_flag = false;
                self.bubble_kind = 0;
            } else if bg_clicked {
                let outside = match ui.pointer() {
                    Some((px, py)) => !(px >= panel_rect.x && px <= panel_rect.x + panel_rect.w && py >= panel_rect.y && py <= panel_rect.y + panel_rect.h),
                    None => true,
                };
                if outside {
                    self.bubble_kind = 0;
                }
            }
            self.bubble_open_bits = match self.bubble_kind { 1 => 1, 2 => 2, 3 => 4, _ => 0 };
        } else {
            // 正在淡出或完全隐藏：不保留交互矩形，无障碍与点击均已隔离
            self.bubble_panel_rect = None;
            self.bubble_open_bits = 0;
        }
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
        // 参考优秀阅读器排版面板：统一行宽 330，图标 + 等宽分段按钮，行列右边缘齐平居中
        let fg = ui.theme().foreground;
        let muted_fg = ui.theme().muted_foreground;
        let font_picker_bg = self.settings.paper_theme.card_bg();
        let pdf_orig_for_font_hint = self.book.as_ref().map(|b| b.format == crate::model::BookFormat::Pdf).unwrap_or(false) && !self.settings.pdf_text_mode;

        ui.column().w(330.0).gap(10.0).children(|ui| {
            ui.row().w(330.0).items_center().justify_between().children(|ui| {
                ui.text("排版").font_medium().text_size(14).text_color(fg);
                if ui.button("收起").ghost().small().clicked() {
                    self.bubble_close_flag = true;
                }
            });

            // 当前字体状态居中一行
            ui.row().w(330.0).justify_center().children(|ui| {
                ui.text(format!("当前字体：{}", crate::theme::font_label_for_key(&self.settings.font_family))).text_size(11).text_color(muted_fg);
            });

            // 方式：3 个等宽图标按钮
            let cur_rm = self.settings.read_layout_mode.min(2) as usize;
            let rm_pick = draw_layout_choice_row(ui, "方式", &[
                (Some(IconName::SingleColumn), "分页"),
                (Some(IconName::Compare), "双栏"),
                (Some(IconName::List), "滑动"),
            ], cur_rm, muted_fg);
            if let Some(i) = rm_pick {
                let m = [0u8, 1, 2][i];
                if m != self.settings.read_layout_mode {
                    self.set_read_layout_mode(m);
                }
            }

            // 字体：5 个等宽常用按钮 + 居中的「系统字体」展开按钮
            let cur_canon = crate::theme::family_name_for_font_key(&self.settings.font_family);
            let fonts_idx = crate::theme::READING_FONT_OPTIONS.iter().position(|(k, _, _)| crate::theme::family_name_for_font_key(k) == cur_canon);
            let f_items: Vec<(Option<IconName>, &str)> = crate::theme::READING_FONT_OPTIONS.iter().map(|(_, l, _)| (None, *l)).collect();
            let f_pick = draw_layout_choice_row(ui, "字体", &f_items, fonts_idx.unwrap_or(usize::MAX), muted_fg);
            if let Some(i) = f_pick {
                let k = crate::theme::READING_FONT_OPTIONS[i].0;
                if crate::theme::family_name_for_font_key(&self.settings.font_family) != crate::theme::family_name_for_font_key(k) {
                    self.set_reading_font(k);
                }
            }

            // 系统字体按钮在右侧按钮区居中，与其它行右对齐区域协调一致
            ui.row().w(330.0).items_center().children(|ui| {
                ui.column().w(52.0).pr(10.0).children(|_| {});
                ui.row().w(278.0).justify_center().children(|ui| {
                    let fb = if self.font_picker_open { ui.button("系统字体").primary().small().icon(IconName::Font).w(160.0) } else { ui.button("系统字体").outline().small().icon(IconName::Font).w(160.0) };
                    if fb.tooltip("选择 Mac 上已安装的全部字体").clicked() {
                        self.font_picker_open = !self.font_picker_open;
                    }
                });
            });
            if pdf_orig_for_font_hint {
                ui.row().w(330.0).justify_center().children(|ui| {
                    ui.text("原版 PDF 选字体会自动切到文本模式生效").text_size(11).text_color(muted_fg);
                });
            }

            if self.font_picker_open {
                let cur_key_str = self.settings.font_family.clone();
                let mut sys_pick: Option<String> = None;
                ui.column().w(330.0).bg(font_picker_bg).rounded(10.0).p(9.0).gap(6.0).children(|ui| {
                    ui.text_input(&mut self.font_search_query).placeholder("搜索已安装字体，如 宋 / 楷 / Georgia…").small().w(310.0);
                    let all = crate::system_fonts::available_font_families();
                    let matched = crate::system_fonts::filter_font_families(&all, &self.font_search_query);
                    ui.row().w(310.0).justify_center().children(|ui| {
                        ui.text(format!("共匹配 {} 款系统字体（点选即试看）", matched.len())).text_size(11).text_color(muted_fg);
                    });
                    ui.scroll().w(312.0).h(158.0).gap(5.0).children(|ui| {
                        for chunk in matched.iter().take(80).collect::<Vec<_>>().chunks(2) {
                            ui.row().w(302.0).gap(6.0).children(|ui| {
                                for fam in chunk {
                                    let is_cur = cur_canon == **fam || cur_key_str == **fam;
                                    let b = if is_cur { ui.button(fam.as_str()).primary().small().w(148.0) } else { ui.button(fam.as_str()).outline().small().w(148.0) };
                                    if b.clicked() {
                                        sys_pick = Some(fam.to_string());
                                    }
                                }
                            });
                        }
                    });
                });
                if let Some(fam) = sys_pick {
                    self.set_reading_font(&fam);
                }
            }

            // 字号：在右侧按钮区居中
            ui.row().w(330.0).items_center().gap(0.0).children(|ui| {
                ui.column().w(52.0).pr(10.0).children(|ui| {
                    ui.text("字号").text_size(12).text_color(muted_fg);
                });
                ui.row().w(278.0).justify_center().items_center().gap(8.0).children(|ui| {
                    if ui.button("A-").outline().small().w(48.0).clicked() {
                        self.adjust_reading_font_size(-1.0);
                    }
                    ui.column().w(32.0).items_center().children(|ui| {
                        ui.text(format!("{}", self.settings.font_size.round() as i32)).text_size(13).font_medium().text_color(fg);
                    });
                    if ui.button("A+").outline().small().w(48.0).clicked() {
                        self.adjust_reading_font_size(1.0);
                    }
                });
            });

            // 专注：3 个等宽图标按钮
            let cur_fm = self.settings.focus_mode.min(2) as usize;
            let fm_pick = draw_layout_choice_row(ui, "专注", &[
                (Some(IconName::Circle), "关闭"),
                (Some(IconName::Eye), "周边淡化"),
                (Some(IconName::Contrast), "高亮"),
            ], cur_fm, muted_fg);
            if let Some(i) = fm_pick {
                let v = i as u8;
                if v != self.settings.focus_mode {
                    self.settings.focus_mode = v;
                    self.save_settings_now();
                }
            }

            // 纸张：4 个等宽按钮
            let cur_paper = self.settings.paper_theme;
            let papers = crate::theme::PaperTheme::all();
            let p_items: Vec<(Option<IconName>, &str)> = papers.iter().map(|p| (None, p.label())).collect();
            let p_cur = papers.iter().position(|p| *p == cur_paper).unwrap_or(0);
            let p_pick = draw_layout_choice_row(ui, "纸张", &p_items, p_cur, muted_fg);
            if let Some(i) = p_pick {
                if papers[i] != cur_paper {
                    self.settings.paper_theme = papers[i];
                    self.save_settings_now();
                }
            }
        });
    }
}

/// 排版面板通用行：左标签固定宽 + 右侧按钮区固定宽，内部 n 个按钮按精确等宽平分，行与行左右严格齐平
fn draw_layout_choice_row(
    ui: &mut Ui<'_>,
    label: &str,
    items: &[(Option<IconName>, &str)],
    cur_idx: usize,
    muted_fg: Color,
) -> Option<usize> {
    const ROW_W: f32 = 330.0;
    let label_outer_w = 52.0; // 42 + 10 内边距
    let seg_w = ROW_W - label_outer_w;
    let n = items.len().max(1);
    let bw = ((seg_w - 6.0 * (n.saturating_sub(1)) as f32) / n as f32).floor().max(24.0);
    let mut picked: Option<usize> = None;
    ui.row().w(ROW_W).items_center().gap(0.0).children(|ui| {
        ui.column().w(label_outer_w).pr(10.0).children(|ui| {
            ui.text(label).text_size(12).text_color(muted_fg);
        });
        ui.row().w(seg_w).items_center().gap(6.0).children(|ui| {
            for (idx, (ic, text)) in items.iter().enumerate() {
                let cur = idx == cur_idx;
                let b = match (cur, ic) {
                    (true, Some(ic)) => ui.button(*text).primary().small().icon(*ic).w(bw),
                    (false, Some(ic)) => ui.button(*text).outline().small().icon(*ic).w(bw),
                    (true, None) => ui.button(*text).primary().small().w(bw),
                    (false, None) => ui.button(*text).outline().small().w(bw),
                };
                if b.clicked() {
                    picked = Some(idx);
                }
            }
        });
    });
    picked
}

//! 右侧上下文面板：伴读（当前字幕、多角色演员配音表、定时）与 翻译（免配置/自定义模型、双语对照、译文朗读）。

use cpui::Ui;

use crate::state::{RightTab, SLEEP_OPTIONS, ReaderApp};
use crate::theme::role_dot_color;
use crate::translate::{TranslateEngine, target_lang_options};
use crate::ui_kit::{muted_text, section_label, truncate_chars};

impl ReaderApp {
    pub(crate) fn draw_right_panel(&mut self, ui: &mut Ui<'_>) {
        let surf = ui.theme().surface;
        ui.column().w(348.0).h_fill().bg(surf).px(12.0).pt(10.0).pb(12.0).gap(10.0).children(|ui| {
            ui.segmented(&mut self.right_tab).w_fill().small().children(|g| {
                g.item(RightTab::Companion, "伴读");
                g.item(RightTab::Translate, "翻译");
            });

            match self.right_tab {
                RightTab::Companion => self.draw_companion_panel(ui),
                RightTab::Translate => self.draw_translate_panel(ui),
            }
        });
    }

    fn draw_companion_panel(&mut self, ui: &mut Ui<'_>) {
        let theme = ui.theme();
        let surf = theme.surface;
        let muted = theme.muted;
        let (speaker, text, focus_range) = self.companion_focus();
        let color_idx = self.role_color_index(&speaker);
        let dot_c = role_dot_color(color_idx);
        let total_segs = self.page_segments.len().max(1);
        let is_previewing = self.preview_label.is_some() && self.tts_snap.active;
        let cur_seg_label = if is_previewing {
            "试听中…".to_string()
        } else if self.reading_session && self.reading_page_index == self.page_index {
            let n = (self.tts_seg_offset + self.tts_snap.active_seg.unwrap_or(0) + 1).min(total_segs);
            format!("第 {n}/{total_segs} 段")
        } else if let Some((s, _)) = focus_range {
            let idx = self.page_segments.iter().position(|seg| s >= seg.start && s < seg.end).unwrap_or(0);
            format!("第 {}/{total_segs} 段", (idx + 1).min(total_segs))
        } else {
            String::new()
        };
        let head_label = self.preview_label.clone().unwrap_or_else(|| speaker.clone());

        // 撤销提示条（12 秒内可见，误改配音/语音可一键撤回或按 ⌘Z）
        if self.can_undo_voice_change() {
            ui.row().w_fill().bg(muted.alpha(0.55)).rounded(8.0).px(10.0).py(6.0).items_center().justify_between().children(|ui| {
                ui.text("刚改过配音/语音").text_size(12).text_color(theme.muted_foreground);
                if ui.button("撤销").outline().small().tooltip("撤销最近一次配音修改（快捷键 ⌘Z）").clicked() {
                    self.undo_last_voice_change();
                }
            });
        }

        // 1. 当前字幕状态卡（纯状态展示，操作统一在底栏播放键与正文选中工具条）
        ui.column().w_fill().bg(muted.alpha(0.5)).rounded(10.0).p(12.0).gap(8.0).children(|ui| {
            ui.row().w_fill().items_center().gap(8.0).children(|ui| {
                crate::ui_kit::dot(ui, dot_c);
                ui.text(&head_label).font_medium().text_size(14).w_fill();
                if !cur_seg_label.is_empty() {
                    ui.text(&cur_seg_label).text_size(12).text_color(theme.muted_foreground);
                }
            });
            let display_text = truncate_chars(&text, 120);
            ui.text(if display_text.is_empty() { "点正文句子可选中并翻译或朗读" } else { &display_text })
                .text_size(14).line_height(23).w_fill().text_color(theme.foreground);
            if ui.button("从选中句读").outline().small().disabled(self.selected_range.is_none())
                .tooltip("从当前选中的句子开始朗读").clicked()
            {
                self.start_reading_selected();
            }
        });

        // 2. 语音引擎与多角色开关（拨了立即生效；朗读途中切换平滑续读不跳段）
        let mut chosen_tts_mode = self.settings.tts_mode;
        ui.row().w_fill().items_center().justify_between().children(|ui| {
            ui.text("语音引擎").text_size(13).text_color(theme.foreground);
            ui.column().w(208.0).children(|ui| {
                ui.segmented(&mut chosen_tts_mode).w_fill().small().children(|g| {
                    g.item(crate::persist::TtsMode::EdgeOnline, "在线自然声");
                    g.item(crate::persist::TtsMode::System, "系统语音");
                });
            });
        });
        if chosen_tts_mode != self.settings.tts_mode {
            self.set_tts_mode(chosen_tts_mode);
        }

        ui.row().w_fill().items_center().children(|ui| {
            let mut m_on = self.settings.multi_role;
            let sw = ui.switch(&mut m_on, "有声书多角色").response();
            ui.tooltip(&sw, "开启后不同角色用不同声线朗读，朗读途中切换立即生效");
            if sw.changed() {
                self.set_multi_role(m_on);
            }
        });

        // 角色声线标题行 + 低频率操作按钮放右侧（重找角色 / 自动配声）
        ui.row().w_fill().items_center().justify_between().children(|ui| {
            ui.text("角色声线").font_medium().text_size(13).text_color(theme.foreground);
            ui.row().gap(6.0).items_center().children(|ui| {
                if ui.button("重找角色").outline().small().tooltip("重新识别书里出现的人物名字").clicked() {
                    self.rescan_speakers();
                }
                if ui.button("自动配声").outline().small().tooltip("按角色自动分配不同声线，误操作可点上方「撤销」恢复").clicked() {
                    self.reset_roles_auto();
                }
            });
        });

        if self.voices_cache.is_empty() {
            self.voices_cache = crate::tts::available_voices();
        }
        let voice_opts = self.voice_options_for_book();
        let mut role_rows = self.role_configs.clone();
        role_rows.sort_by_key(|c| {
            let is_narr = c.speaker == crate::casting::NARRATOR;
            let is_generic = c.speaker.starts_with("角色 ");
            let on_page = self.role_seg_counts.get(&c.speaker).copied().unwrap_or(0) > 0;
            let rank = if is_narr { 0u8 } else if !is_generic && on_page { 1u8 } else if !is_generic { 2u8 } else { 3u8 };
            (rank, usize::MAX - self.role_seg_counts.get(&c.speaker).copied().unwrap_or(0), c.color_index)
        });
        let role_list_h = (self.last_viewport.1 - 470.0).clamp(140.0, 380.0);
        if !role_rows.is_empty() {
            ui.scroll().w_fill().h(role_list_h).gap(6.0).children(|ui| {
                for cfg in &role_rows {
                    let is_exp = self.expanded_role.as_deref() == Some(cfg.speaker.as_str());
                    let rdot = role_dot_color(cfg.color_index);
                    let count_on_page = self.role_seg_counts.get(&cfg.speaker).copied().unwrap_or(0);
                    ui.column().w_fill().bg(muted.alpha(0.45)).rounded(9.0).p(10.0).gap(7.0).children(|ui| {
                        ui.row().w_fill().items_center().gap(7.0).children(|ui| {
                            crate::ui_kit::dot(ui, rdot);
                            ui.column().w_fill().gap(2.0).children(|ui| {
                                ui.text(&cfg.speaker).font_medium().text_size(13).w_fill().truncate();
                                let vshort = cfg.voice_label.split(" · ").next().unwrap_or(&cfg.voice_label).to_string();
                                let sub = if count_on_page > 0 {
                                    format!("{vshort} · 本页 {count_on_page} 段")
                                } else {
                                    vshort
                                };
                                ui.text(sub).text_size(12).muted().w_fill().truncate();
                            });
                            if ui.button("试听").outline().small()
                                .aria_label(format!("试听角色 {}", cfg.speaker)).clicked()
                            {
                                self.preview_role(&cfg.speaker);
                            }
                            let tog_label = if is_exp { "收起" } else { "微调" };
                            if ui.button(tog_label).ghost().small()
                                .aria_label(format!("微调角色 {}", cfg.speaker)).clicked()
                            {
                                self.expanded_role = if is_exp { None } else { Some(cfg.speaker.clone()) };
                            }
                        });
                        if is_exp {
                            let mut vid = cfg.voice_id.clone();
                            let vresp = ui.select(&mut vid, &voice_opts).w(290.0).small().response();
                            if vresp.changed() {
                                let mut c2 = cfg.clone();
                                c2.voice_id = vid.clone();
                                if let Some((_, lbl)) = voice_opts.iter().find(|(id, _)| *id == vid) {
                                    c2.voice_label = lbl.clone();
                                }
                                self.update_role_config(c2, true);
                            }
                            let mut rate_mul = (1.0 + cfg.rate_delta).clamp(0.7, 1.3);
                            ui.row().w_fill().items_center().justify_between().children(|ui| {
                                ui.text("角色语速").text_size(12).muted();
                                ui.text(format!("{rate_mul:.2}×")).text_size(12).muted();
                            });
                            let rrate = ui.slider(&mut rate_mul, 0.7..=1.3).step(0.05).response();
                            if rrate.changed() {
                                let mut c2 = cfg.clone();
                                c2.rate_delta = (rate_mul - 1.0).clamp(-0.3, 0.3);
                                self.update_role_config(c2, true);
                            }
                            let mut pitch_v = cfg.pitch.clamp(0.75, 1.25);
                            ui.row().w_fill().items_center().justify_between().children(|ui| {
                                ui.text("角色音调").text_size(12).muted();
                                ui.text(format!("{pitch_v:.2}")).text_size(12).muted();
                            });
                            let rpitch = ui.slider(&mut pitch_v, 0.75..=1.25).step(0.02).response();
                            if rpitch.changed() {
                                let mut c2 = cfg.clone();
                                c2.pitch = pitch_v;
                                self.update_role_config(c2, true);
                            }
                        }
                    });
                }
            });
        } else {
            ui.column().h(role_list_h).children(|_| {});
        }

        let mut s_idx = self.sleep_idx.min(SLEEP_OPTIONS.len() - 1);
        let s_opts: Vec<(usize, &str)> = (0..SLEEP_OPTIONS.len()).map(|i| (i, SLEEP_OPTIONS[i].1)).collect();
        ui.row().w_fill().items_center().justify_between().children(|ui| {
            ui.text("定时停止").text_size(13).text_color(theme.foreground);
            let r = ui.select(&mut s_idx, &s_opts).small().w(118.0).response();
            if r.changed() {
                self.set_sleep_option(s_idx);
            }
        });
        let _ = surf;
    }

    fn draw_translate_panel(&mut self, ui: &mut Ui<'_>) {
        let theme = ui.theme();
        let paper_bg = self.settings.paper_theme.card_bg();
        let mut settings_changed = false;
        let mut retry_focus = false;
        let mut copy_text_val: Option<String> = None;
        let mut speak_text_val: Option<String> = None;

        let engine_opts = [
            (TranslateEngine::OnlineAuto, "免配置在线"),
            (TranslateEngine::OpenAICompatible, "自定义模型"),
        ];
        let lang_opts = target_lang_options();

        ui.scroll().w_fill().h_fill().gap(10.0).children(|ui| {
            // 翻译服务 + 目标语言（所有模式统一一行折叠，选完自动收起；接口配置统一去「设置」）
            ui.row().w_fill().items_center().justify_between().children(|ui| {
                ui.text("翻译服务").text_size(13).text_color(theme.foreground);
                let mut eng = self.settings.translate.engine;
                if ui.select(&mut eng, &engine_opts).w(160.0).small().response().changed() {
                    self.settings.translate.engine = eng;
                    settings_changed = true;
                }
            });

            if self.settings.translate.engine == TranslateEngine::OpenAICompatible {
                let cfg_ok = crate::reading_focus::validate_translate_ready(true, &self.settings.translate.base_url, &self.settings.translate.model).is_ok();
                ui.row().w_fill().items_center().justify_between().children(|ui| {
                    if cfg_ok {
                        ui.text(format!("模型：{}", truncate_chars(&self.settings.translate.model, 16))).text_size(12).text_color(theme.muted_foreground).truncate();
                    } else {
                        ui.text("未填接口地址或模型").text_size(12).text_color(theme.foreground).truncate();
                    }
                    if ui.button("打开设置").outline().small().tooltip("翻译接口地址、模型和密钥统一在设置里修改").clicked() {
                        self.open_settings_page();
                    }
                });
            }

            let cur_lang_label = lang_opts.iter().find(|(c, _)| *c == self.settings.translate.target_lang)
                .map(|(_, l)| *l).unwrap_or("English");
            let mf_color = ui.theme().muted_foreground;
            ui.row().w_fill().items_center().justify_between().children(|ui| {
                ui.text(format!("目标语言：{cur_lang_label}")).text_size(12).text_color(mf_color);
                let t_lbl = if self.show_trans_lang_picker { "收起" } else { "更换" };
                if ui.button(t_lbl).outline().small().clicked() {
                    self.show_trans_lang_picker = !self.show_trans_lang_picker;
                }
            });
            let mut chosen_lang: Option<String> = None;
            if self.show_trans_lang_picker {
                for chunk in lang_opts.chunks(3) {
                    ui.row().w_fill().gap(6.0).children(|ui| {
                        for (code, label) in chunk {
                            let is_cur = self.settings.translate.target_lang == *code;
                            let btn = if is_cur {
                                ui.button(*label).primary().small().w(104.0)
                            } else {
                                ui.button(*label).outline().small().w(104.0)
                            };
                            if btn.aria_label(format!("目标语言 {}", label)).clicked() {
                                chosen_lang = Some(code.clone());
                            }
                        }
                    });
                }
            }
            if let Some(tl) = chosen_lang {
                if self.settings.translate.target_lang != tl {
                    self.settings.translate.target_lang = tl.clone();
                    self.show_trans_lang_picker = false;
                    settings_changed = true;
                    if self.focus_trans_key.as_ref().map(|k| k.target_lang != tl).unwrap_or(false) {
                        self.focus_trans_key = None;
                    }
                    if self.page_compare {
                        self.translate_whole_page_compare();
                    }
                }
            }

            // 主操作：译当前句（对照开关统一在副栏「翻译对照」，不在此重复）
            if ui.button("译当前句").primary().small().w_fill().clicked() {
                self.translate_current_focus_sentence();
            }

            self.draw_translate_status_line(ui, &mut retry_focus);
            if self.page_compare {
                let rows = self.current_page_compare_rows();
                let total = rows.len();
                let done = rows.iter().filter(|(_, _, p, _)| p.as_ref().map(|x| x.error.is_none() && !x.translated.is_empty()).unwrap_or(false)).count();
                ui.text(format!("对照已译 {done}/{total} 段")).text_size(12).muted();
            }

            // 当前译文卡（翻译中状态可见；失败说清楚原因与解决办法并给重试）
            let focus_snapshot = self.focused_translation().map(|(k, p)| (k.clone(), p.clone()));
            let focus_pending = self.is_focus_trans_pending();
            ui.column().w_fill().bg(paper_bg).rounded(10.0).p(12.0).gap(8.0).children(|ui| {
                section_label(ui, "当前译文");
                if focus_pending {
                    ui.row().gap(8.0).items_center().children(|ui| {
                        ui.spinner();
                        ui.text("正在翻译…").text_size(13).muted();
                    });
                } else if let Some((_, p)) = &focus_snapshot {
                    if let Some(err) = &p.error {
                        ui.text(crate::reading_focus::friendly_translate_error(err)).text_size(13).line_height(20).w_fill().text_color(theme.foreground);
                    } else {
                        ui.text(&p.translated).text_size(15).line_height(24).w_fill().text_color(theme.foreground);
                    }
                } else {
                    ui.text("点正文句子后点「译这句」，或直接在这里译当前句").text_size(12).line_height(19).text_color(theme.muted_foreground).w_fill();
                }
                if let Some((_, p)) = &focus_snapshot {
                    if p.error.is_some() {
                        if ui.button("重试翻译").outline().small().clicked() {
                            retry_focus = true;
                        }
                    } else if !p.translated.is_empty() {
                        ui.row().gap(8.0).children(|ui| {
                            if ui.button("复制译文").outline().small().clicked() {
                                copy_text_val = Some(p.translated.clone());
                            }
                            if ui.button("朗读译文").outline().small().clicked() {
                                speak_text_val = Some(p.translated.clone());
                            }
                        });
                    }
                }
            });

            if self.settings.translate.engine == TranslateEngine::OnlineAuto {
                muted_text(ui, "已开启译文缓存");
            }
        });

        if settings_changed {
            self.save_settings_now();
        }
        if retry_focus {
            if let Some(k) = self.focus_trans_key.clone() {
                self.tr_results.remove(&k);
                self.focus_trans_key = Some(k);
                self.translate_current_focus_sentence();
            }
        }
        if let Some(t) = copy_text_val {
            ui.copy_text(&t);
            self.toast("已复制译文");
        }
        if let Some(t) = speak_text_val {
            self.speak_translated_text(&t);
        }
    }

    fn draw_translate_status_line(&self, ui: &mut Ui<'_>, retry: &mut bool) {
        let theme = ui.theme();
        ui.row().w_fill().items_center().gap(6.0).children(|ui| {
            if self.is_focus_trans_pending() {
                ui.spinner();
                ui.text("翻译中").text_size(12).text_color(theme.muted_foreground);
            } else if let Some((_, p)) = self.focused_translation() {
                if p.error.is_some() {
                    ui.text("翻译失败").text_size(12).text_color(theme.foreground);
                    if ui.button("重试").outline().small().clicked() {
                        *retry = true;
                    }
                } else {
                    let lbl = if p.provider == "缓存译文" { "译文已就绪 · 本地缓存".to_string() } else { format!("译文已就绪 · {}", p.provider.replace(" 在线翻译", "")) };
                    ui.text(lbl).text_size(12).text_color(theme.muted_foreground).truncate();
                }
            } else if self.is_translating_any() {
                ui.spinner();
                ui.text("后台翻译队列运行中…").text_size(12).text_color(theme.muted_foreground);
            }
        });
    }
}


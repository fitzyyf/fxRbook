//! 统一「设置」页：把更新通道与检查更新、朗读默认设置、翻译接口与目标语言、iCloud 云同步与隐私、
//! Z-Library 站点/可用地址/账号集中放在一处管理；普通卡片行布局，低频选项默认收起，保持低文字密度。

use std::path::PathBuf;

use cpui::{Color, Ui};

use crate::persist::TtsMode;
use crate::state::ReaderApp;
use crate::translate::{target_lang_options, TranslateEngine};

impl ReaderApp {
    pub fn open_settings_page(&mut self) {
        self.capture_ad_filter_info();
        self.ad_words_input = self.settings.ad_custom_words.join("，");
        self.settings_page_open = true;
        self.book = None;
        self.zlib_page_open = false;
        self.sync_page_open = false;
        self.zlib_show_settings = false;
        self.zlib_show_sites = false;
        if self.zlib_custom_site_buf.trim().is_empty() {
            self.zlib_custom_site_buf = self.zlib_site.clone();
        }
        self.show_left = false;
    }

    pub(crate) fn draw_settings_page(&mut self, ui: &mut Ui<'_>) {
        let paper = self.settings.paper_theme;
        let bg = paper.paper_bg();
        let surf = ui.theme().surface;
        let fg = paper.text_fg();
        let muted_fg = paper.muted_fg();
        let accent = Color::hex(0x0F766E);

        let win_w = self.last_viewport.0.max(900.0);
        let win_h = self.last_viewport.1.max(640.0);
        let bar = ui.title_bar_insets();
        let left_pad = (bar.left + 18.0).max(44.0);
        let bar_top = bar.height.max(14.0);
        let header_h = bar_top + 42.0;

        let scroll_w = (win_w - 64.0).clamp(640.0, 760.0).floor();
        let banner_res = if self.update_state.kind != crate::updater::UpdateUiKind::Hidden { 48.0 } else { 0.0 };
        let scroll_h = (win_h - header_h - 14.0 - banner_res).max(300.0).floor();
        let col_w = (scroll_w - 20.0).floor();
        let label_w = 92.0;

        let cur_ver = env!("CARGO_PKG_VERSION");
        let mut save_settings = false;
        let mut open_dir: Option<PathBuf> = None;

        ui.column().w(win_w).h(win_h).bg(bg).children(|ui| {
            // 融合顶栏：单返回按钮 + 标题
            ui.row().w(win_w).h(header_h).pl(left_pad).pr(28.0).pt(bar_top).items_center().justify_between().drag_window().children(|ui| {
                ui.row().items_center().gap(10.0).children(|ui| {
                    if ui.button("返回书架").outline().small().clicked() {
                        self.settings_page_open = false;
                    }
                    ui.text("设置").font_bold().text_size(19).text_color(fg);
                });
                ui.text(format!("阅伴 v{cur_ver}")).text_size(12).text_color(muted_fg);
            });

            // 有可用更新时在这里也展示「立即升级」横幅，检查更新当场可升级
            self.draw_update_banner(ui);

            // 外层显式 Fixed 高度 scroll，内部卡片按内容自然高度排列（不会塌缩也不会卡片内空一大块）
            ui.row().w(win_w).h(scroll_h).justify_center().children(|ui| {
                ui.scroll().w(scroll_w).h(scroll_h).children(|ui| {
                    ui.column().w(col_w).gap(12.0).pb(16.0).children(|ui| {
                        // 1. 更新
                        ui.column().w(col_w).bg(surf).rounded(10).p(14).gap(10).children(|ui| {
                            ui.text("更新").font_medium().text_size(14).text_color(fg);
                            let st_kind = self.update_state.kind;
                            let target_v = self.update_state.target_version.clone();
                            let status_txt = self.update_state.status_text.clone();
                            ui.row().w(col_w - 28.0).items_center().gap(8.0).children(|ui| {
                                ui.text("版本与检查").text_size(13).text_color(muted_fg).w(label_w);
                                if (st_kind == crate::updater::UpdateUiKind::Available || st_kind == crate::updater::UpdateUiKind::Hidden) && !target_v.is_empty() {
                                    let b = if st_kind == crate::updater::UpdateUiKind::Available {
                                        ui.button(format!("升级 v{target_v}")).primary().small()
                                    } else {
                                        ui.button(format!("升级 v{target_v}")).outline().small()
                                    };
                                    if b.clicked() {
                                        self.start_update_download();
                                    }
                                } else {
                                    let lbl = if st_kind == crate::updater::UpdateUiKind::Checking { "检查中…" } else { "检查更新" };
                                    if ui.button(lbl).outline().small().disabled(st_kind == crate::updater::UpdateUiKind::Checking).clicked() {
                                        self.start_update_check(false);
                                    }
                                }
                                if !status_txt.is_empty() {
                                    ui.text(crate::ui_kit::truncate_chars(&status_txt, 26)).text_size(12).text_color(muted_fg).truncate();
                                }
                            });
                            ui.row().w(col_w - 28.0).items_center().gap(6.0).children(|ui| {
                                ui.text("更新通道").text_size(13).text_color(muted_fg).w(label_w);
                                for (on, label) in [(false, "稳定版"), (true, "含预览")] {
                                    let cur = self.settings.update_include_preview == on;
                                    let b = if cur { ui.button(label).primary().small() } else { ui.button(label).outline().small() };
                                    if b.clicked() && !cur {
                                        self.settings.update_include_preview = on;
                                        save_settings = true;
                                    }
                                }
                            });
                        });

                        // 2. 朗读默认项
                        ui.column().w(col_w).bg(surf).rounded(10).p(14).gap(10).children(|ui| {
                            ui.text("朗读").font_medium().text_size(14).text_color(fg);
                            ui.row().w(col_w - 28.0).items_center().gap(6.0).children(|ui| {
                                ui.text("默认语音").text_size(13).text_color(muted_fg).w(label_w);
                                for (m, label) in [(TtsMode::EdgeOnline, "在线自然声"), (TtsMode::System, "系统语音")] {
                                    let cur = self.settings.tts_mode == m;
                                    let b = if cur { ui.button(label).primary().small() } else { ui.button(label).outline().small() };
                                    if b.clicked() && !cur {
                                        self.settings.tts_mode = m;
                                        save_settings = true;
                                    }
                                }
                            });
                            ui.row().w(col_w - 28.0).items_center().gap(6.0).children(|ui| {
                                ui.text("多角色").text_size(13).text_color(muted_fg).w(label_w);
                                for (v, label) in [(true, "开"), (false, "关")] {
                                    let cur = self.settings.multi_role == v;
                                    let b = if cur { ui.button(label).primary().small().w(44.0) } else { ui.button(label).outline().small().w(44.0) };
                                    if b.clicked() && !cur {
                                        self.settings.multi_role = v;
                                        save_settings = true;
                                    }
                                }
                                ui.text("自动连读").text_size(13).text_color(muted_fg).ml(18.0);
                                for (v, label) in [(true, "开"), (false, "关")] {
                                    let cur = self.settings.auto_next_page == v;
                                    let b = if cur { ui.button(label).primary().small().w(44.0) } else { ui.button(label).outline().small().w(44.0) };
                                    if b.clicked() && !cur {
                                        self.settings.auto_next_page = v;
                                        save_settings = true;
                                    }
                                }
                            });
                        });

                        // 角色声线精细调整（收在设置页；阅读页气泡只保留快捷开关）
                        ui.column().w(col_w).bg(surf).rounded(10).p(14).gap(8).children(|ui| {
                            ui.row().w(col_w - 28.0).items_center().justify_between().children(|ui| {
                                ui.text("角色声线").font_medium().text_size(14).text_color(fg);
                                ui.row().items_center().gap(6.0).children(|ui| {
                                    if ui.button("重找角色").outline().small().tooltip("重新识别本书角色，不改动已设定的声线").clicked() {
                                        self.rescan_speakers();
                                    }
                                    if ui.button("自动配声").outline().small().tooltip("按角色自动分配不同声线").clicked() {
                                        self.reset_roles_auto();
                                    }
                                });
                            });

                            let mut role_rows = self.role_configs.clone();
                            role_rows.sort_by_key(|c| {
                                let is_narr = c.speaker == crate::casting::NARRATOR;
                                if is_narr { 0u8 } else { 1u8 }
                            });
                            if role_rows.is_empty() {
                                ui.text("打开一本书并开启有声书多角色后，可在此为每个角色微调声线。").text_size(12).text_color(muted_fg);
                            } else {
                                let mut role_pick: Option<(String, String)> = None;
                                for cfg in role_rows.iter().take(8) {
                                    let speaker = cfg.speaker.clone();
                                    let is_exp = self.expanded_role.as_deref() == Some(cfg.speaker.as_str());
                                    ui.column().w(col_w - 28.0).gap(4.0).children(|ui| {
                                        ui.row().w(col_w - 28.0).items_center().gap(6.0).children(|ui| {
                                            ui.text(&cfg.speaker).text_size(12).font_medium().text_color(fg).w(64.0).truncate();
                                            let sub = cfg.voice_label.split(" · ").next().unwrap_or(&cfg.voice_label).to_string();
                                            ui.text(crate::ui_kit::truncate_chars(&sub, 10)).text_size(12).text_color(muted_fg).w_fill().truncate();
                                            if ui.button("试听").outline().small().aria_label(format!("设置试听角色 {}", speaker)).clicked() {
                                                self.preview_role(&speaker);
                                            }
                                            let tl = if is_exp { "收起" } else { "微调" };
                                            if ui.button(tl).outline().small().aria_label(format!("设置微调角色 {}", speaker)).clicked() {
                                                self.expanded_role = if is_exp { None } else { Some(speaker.clone()) };
                                            }
                                        });
                                        if is_exp {
                                            let mut vid = cfg.voice_id.clone();
                                            let voice_opts = self.voice_options_for_book();
                                            if ui.select(&mut vid, &voice_opts).w(col_w - 56.0).small().response().changed() {
                                                role_pick = Some((speaker.clone(), vid));
                                            }
                                        }
                                    });
                                }
                                if let Some((sp, new_vid)) = role_pick {
                                    if let Some(mut c2) = self.role_configs.iter().find(|c| c.speaker == sp).cloned() {
                                        c2.voice_id = new_vid.clone();
                                        for (vid, lbl) in self.voice_options_for_book() {
                                            if vid == new_vid { c2.voice_label = lbl; break; }
                                        }
                                        self.update_role_config(c2, true);
                                    }
                                }
                            }
                        });

                        // 阅读排版：专注样式与书架视图
                        ui.column().w(col_w).bg(surf).rounded(10).p(14).gap(10).children(|ui| {
                            ui.text("阅读排版").font_medium().text_size(14).text_color(fg);
                            ui.row().w(col_w - 28.0).items_center().gap(6.0).children(|ui| {
                                ui.text("PDF 断行重排").text_size(13).text_color(muted_fg).w(label_w);
                                for on in [true, false] {
                                    let label = if on { "开" } else { "关" };
                                    let cur = self.settings.pdf_reflow == on;
                                    let b = if cur { ui.button(label).primary().small() } else { ui.button(label).outline().small() };
                                    if b.aria_label(format!("PDF重排开关 {label}")).clicked() && !cur {
                                        self.settings.pdf_reflow = on;
                                        save_settings = true;
                                        if let Some(bk) = &mut self.book {
                                            bk.set_pdf_reflow(on);
                                        }
                                        self.selected_range = None;
                                        self.dirty_page = true;
                                        self.dirty_cast = true;
                                        self.ensure_page_current();
                                    }
                                }
                            });
                            ui.row().w(col_w - 28.0).items_center().gap(6.0).children(|ui| {
                                ui.text("阅读字体").text_size(13).text_color(muted_fg).w(label_w);
                                for (key, label, tip) in crate::theme::READING_FONT_OPTIONS {
                                    let cur = self.settings.font_family == key;
                                    let b = if cur { ui.button(label).primary().small() } else { ui.button(label).outline().small() };
                                    if b.aria_label(format!("设置字体 {}", label)).tooltip(tip).clicked() && !cur {
                                        self.set_reading_font(key);
                                    }
                                }
                            });
                            ui.row().w(col_w - 28.0).items_center().gap(6.0).children(|ui| {
                                ui.text("阅读方式").text_size(13).text_color(muted_fg).w(label_w);
                                for (m, label) in [(0u8, "分页"), (1u8, "双栏"), (2u8, "滑动")] {
                                    let cur = self.settings.read_layout_mode == m;
                                    let b = if cur { ui.button(label).primary().small() } else { ui.button(label).outline().small() };
                                    if b.aria_label(format!("阅读方式 {label}")).clicked() && !cur {
                                        self.set_read_layout_mode(m);
                                    }
                                }
                                ui.text("快捷键 V 切换").text_size(11).text_color(muted_fg);
                            });
                            ui.row().w(col_w - 28.0).items_center().gap(6.0).children(|ui| {
                                ui.text("专注样式").text_size(13).text_color(muted_fg).w(label_w);
                                for (m, label) in [(0u8, "关闭"), (1u8, "周边淡化"), (2u8, "背景高亮")] {
                                    let cur = self.settings.focus_mode == m;
                                    let b = if cur { ui.button(label).primary().small() } else { ui.button(label).outline().small() };
                                    if b.clicked() && !cur {
                                        self.settings.focus_mode = m;
                                        save_settings = true;
                                    }
                                }
                            });
                            ui.row().w(col_w - 28.0).items_center().gap(6.0).children(|ui| {
                                ui.text("书架视图").text_size(13).text_color(muted_fg).w(label_w);
                                for (on, label) in [(false, "网格"), (true, "列表")] {
                                    let cur = self.settings.library_list_view == on;
                                    let b = if cur { ui.button(label).primary().small() } else { ui.button(label).outline().small() };
                                    if b.clicked() && !cur {
                                        self.settings.library_list_view = on;
                                        save_settings = true;
                                    }
                                }
                            });
                        });

                        // 3. 翻译（目标语言与引擎集中管理；仅自定义模型展开接口输入）
                        let mut settings_changed = false;
                        let lang_opts = target_lang_options();
                        ui.column().w(col_w).bg(surf).rounded(10).p(14).gap(10).children(|ui| {
                            ui.text("翻译").font_medium().text_size(14).text_color(fg);
                            ui.row().w(col_w - 28.0).items_center().gap(6.0).children(|ui| {
                                ui.text("翻译服务").text_size(13).text_color(muted_fg).w(label_w);
                                for (eng, label) in [(TranslateEngine::OnlineAuto, "免配置在线"), (TranslateEngine::OpenAICompatible, "自定义模型")] {
                                    let cur = self.settings.translate.engine == eng;
                                    let b = if cur { ui.button(label).primary().small() } else { ui.button(label).outline().small() };
                                    if b.clicked() && !cur {
                                        self.settings.translate.engine = eng;
                                        settings_changed = true;
                                    }
                                }
                            });
                            if self.settings.translate.engine == TranslateEngine::OpenAICompatible {
                                ui.row().w(col_w - 28.0).items_center().gap(8.0).children(|ui| {
                                    ui.text("接口地址").text_size(13).text_color(muted_fg).w(label_w);
                                    let r1 = ui.text_input(&mut self.settings.translate.base_url).placeholder("https://api.openai.com/v1").w(420.0).small().response();
                                    self.text_input_focused = self.text_input_focused || r1.focused();
                                });
                                ui.row().w(col_w - 28.0).items_center().gap(8.0).children(|ui| {
                                    ui.text("模型").text_size(13).text_color(muted_fg).w(label_w);
                                    let r2 = ui.text_input(&mut self.settings.translate.model).placeholder("gpt-4o-mini / qwen2.5").w(420.0).small().response();
                                    self.text_input_focused = self.text_input_focused || r2.focused();
                                });
                                ui.row().w(col_w - 28.0).items_center().gap(8.0).children(|ui| {
                                    ui.text("密钥").text_size(13).text_color(muted_fg).w(label_w);
                                    let r3 = ui.text_input(&mut self.settings.translate.api_key).placeholder("sk-…").password().revealable().w(380.0).small().response();
                                    self.text_input_focused = self.text_input_focused || r3.focused();
                                    if ui.button("保存配置").outline().small().clicked() {
                                        settings_changed = true;
                                        self.toast("翻译配置已保存");
                                    }
                                });
                            }

                            ui.row().w(col_w - 28.0).items_start().gap(8.0).children(|ui| {
                                ui.text("目标语言").text_size(13).text_color(muted_fg).w(label_w).mt(5.0);
                                ui.column().gap(6.0).children(|ui| {
                                    for chunk in lang_opts.chunks(3) {
                                        ui.row().gap(6.0).children(|ui| {
                                            for (code, label) in chunk {
                                                let is_cur = self.settings.translate.target_lang == *code;
                                                let btn = if is_cur {
                                                    ui.button(*label).primary().small().w(104.0)
                                                } else {
                                                    ui.button(*label).outline().small().w(104.0)
                                                };
                                                if btn.aria_label(format!("目标语言 {}", label)).clicked() && !is_cur {
                                                    self.settings.translate.target_lang = code.to_string();
                                                    settings_changed = true;
                                                    // 若当前正在对照页改语言，这里只更新默认目标语言并清掉旧语言焦点
                                                    if self.focus_trans_key.as_ref().map(|k| k.target_lang != self.settings.translate.target_lang).unwrap_or(false) {
                                                        self.focus_trans_key = None;
                                                    }
                                                }
                                            }
                                        });
                                    }
                                });
                            });
                        });
                        if settings_changed {
                            self.save_settings_now();
                        }

                        // 4. iCloud 云同步（按钮名与既有流程完全一致）
                        ui.column().w(col_w).bg(surf).rounded(10).p(14).gap(10).children(|ui| {
                            ui.row().w(col_w - 28.0).items_center().gap(8.0).children(|ui| {
                                ui.text("iCloud 云盘").font_medium().text_size(14).text_color(fg);
                                ui.text("●").text_size(11).text_color(if self.icloud_cfg.enabled { Color::hex(0x16A34A) } else { muted_fg });
                                let sub = if self.icloud_cfg.enabled { "已开启 · 配置和笔记自动同步" } else { "未开启 · 数据只存本机" };
                                ui.text(sub).text_size(12).text_color(muted_fg);
                            });
                            ui.row().w(col_w - 28.0).items_center().gap(8.0).children(|ui| {
                                ui.text("云同步").text_size(13).text_color(muted_fg).w(label_w);
                                if self.icloud_cfg.enabled {
                                    if ui.button("关闭同步").outline().small().tooltip("关闭后数据自动迁回本机目录").clicked() {
                                        self.disable_icloud_from_ui();
                                    }
                                } else if ui.button("开启 iCloud 同步").primary().small().clicked() {
                                    self.enable_icloud_from_ui();
                                }
                                if ui.button("打开云盘目录").outline().small().clicked() {
                                    let target = if self.icloud_cfg.cloud_dir.as_os_str().is_empty() {
                                        crate::icloud_store::default_icloud_root()
                                    } else {
                                        self.icloud_cfg.cloud_dir.clone()
                                    };
                                    let _ = std::fs::create_dir_all(&target);
                                    open_dir = Some(target);
                                }
                            });
                            if self.icloud_cfg.enabled {
                                let ck_lbl = if self.icloud_cfg.sync_cookie { "微信登录上云：开" } else { "微信登录上云：关" };
                                ui.row().w(col_w - 28.0).items_center().gap(8.0).children(|ui| {
                                    ui.text("隐私").text_size(13).text_color(muted_fg).w(label_w);
                                    if ui.button(ck_lbl).outline().small().tooltip("开启后微信登录信息也会存进你的 iCloud 云盘（默认关闭更安全）").clicked() {
                                        self.toggle_icloud_cookie_pref();
                                    }
                                });
                            }
                        });

                        // 5. Z-Library 站点与账号（可用地址和登录详情默认收起）
                        let card_inner_w = col_w - 28.0;
                        ui.column().w(col_w).bg(surf).rounded(10).p(14).gap(10).children(|ui| {
                            ui.row().w(card_inner_w).items_center().justify_between().children(|ui| {
                                ui.text("Z-Library 找书").font_medium().text_size(14).text_color(fg);
                                let ltxt = if self.zlib_logged_in { format!("已登录 · {}", crate::ui_kit::truncate_chars(&self.zlib_login_hint, 18)) } else { "未登录".to_string() };
                                ui.text(ltxt).text_size(12).text_color(muted_fg);
                            });
                            ui.row().w(card_inner_w).items_center().gap(8.0).children(|ui| {
                                ui.text("当前站点").text_size(13).text_color(muted_fg).w(label_w);
                                ui.text(self.zlib_site.clone()).text_size(13).text_color(accent).w(210.0).truncate();
                                if ui.button("检测可用地址").outline().small().disabled(self.zlib_probing_sites).clicked() {
                                    self.zlib_show_sites = true;
                                    self.start_zlib_probe_sites();
                                }
                                if ui.button("拉取官方最新地址").outline().small().disabled(self.zlib_probing_sites).clicked() {
                                    self.zlib_show_sites = true;
                                    self.start_zlib_official_sites();
                                }
                            });

                            if self.zlib_show_sites || self.zlib_probing_sites || !self.zlib_sites.is_empty() {
                                // 默认只要有探测结果就展示列表；点「收起地址」可折叠
                                if self.zlib_sites.is_empty() && self.zlib_probing_sites {
                                    ui.text("正在检测可用地址…").text_size(12).text_color(muted_fg);
                                } else if !self.zlib_sites.is_empty() {
                                    let ok_n = self.zlib_sites.iter().filter(|p| p.ok).count();
                                    ui.row().w(card_inner_w).items_center().justify_between().children(|ui| {
                                        ui.text(format!("可用地址（{ok_n} 个可用）")).text_size(12).font_medium().text_color(muted_fg);
                                        let lbl = if self.zlib_show_sites { "收起地址" } else { "展开地址" };
                                        if ui.button(lbl).ghost().small().clicked() {
                                            self.zlib_show_sites = !self.zlib_show_sites;
                                        }
                                    });
                                    if self.zlib_show_sites {
                                        let vis = self.zlib_sites.len().clamp(1, 6) as f32;
                                        let list_h = vis * 28.0 + (vis - 1.0).max(0.0) * 4.0 + 4.0;
                                        let row_w = (card_inner_w - 18.0).floor();
                                        ui.scroll().w(card_inner_w).h(list_h).children(|ui| {
                                            ui.column().w(row_w).gap(4.0).children(|ui| {
                                                let sites_snapshot = self.zlib_sites.clone();
                                                for p in &sites_snapshot {
                                                    let is_cur = p.site == self.zlib_site;
                                                    let dot_c = if p.ok { Color::hex(0x16A34A) } else { Color::hex(0xDC2626) };
                                                    ui.row().w(row_w).h(28.0).items_center().justify_between().children(|ui| {
                                                        ui.row().items_center().gap(10.0).children(|ui| {
                                                            ui.text("●").text_size(10).text_color(dot_c);
                                                            ui.text(p.site.clone()).text_size(12).text_color(fg).w(230.0).truncate();
                                                            let info = if p.ok { format!("可用 · {} ms", p.latency_ms) } else { crate::ui_kit::truncate_chars(&p.note, 16) };
                                                            ui.text(info).text_size(11).text_color(muted_fg).w(170.0).truncate();
                                                        });
                                                        if is_cur {
                                                            ui.row().w(64.0).justify_center().children(|ui| {
                                                                ui.text("当前使用").text_size(11).text_color(accent);
                                                            });
                                                        } else if ui.button("使用").outline().small().w(64.0).disabled(!p.ok).clicked() {
                                                            self.select_zlib_site(p.site.clone());
                                                        }
                                                    });
                                                }
                                            });
                                        });
                                    }
                                }
                            }

                            ui.row().w(card_inner_w).items_center().gap(8.0).children(|ui| {
                                ui.text("找书账号").text_size(13).text_color(muted_fg).w(label_w);
                                let toggle_lbl = if self.zlib_show_settings { "收起账号设置" } else { "登录 / 管理" };
                                if ui.button(toggle_lbl).outline().small().clicked() {
                                    self.zlib_show_settings = !self.zlib_show_settings;
                                    if self.zlib_show_settings {
                                        self.zlib_custom_site_buf = self.zlib_site.clone();
                                    }
                                }
                                if self.zlib_logged_in && ui.button("退出登录").outline().small().clicked() {
                                    self.start_zlib_logout();
                                }
                            });

                            if self.zlib_show_settings {
                                ui.row().w(card_inner_w).items_center().gap(8.0).children(|ui| {
                                    ui.text("自定义域名").text_size(13).text_color(muted_fg).w(label_w);
                                    let r0 = ui.text_input(&mut self.zlib_custom_site_buf).placeholder("https://libb.la").w(360.0).small().response();
                                    self.text_input_focused = self.text_input_focused || r0.focused();
                                    if ui.button("设为当前站点").outline().small().clicked() {
                                        self.use_custom_zlib_site();
                                    }
                                });
                                ui.row().w(card_inner_w).items_center().gap(8.0).children(|ui| {
                                    ui.text("登录").text_size(13).text_color(muted_fg).w(label_w);
                                    let e = ui.text_input(&mut self.zlib_email_buf).placeholder("Z-Library 账号邮箱").w(200.0).small().response();
                                    let p = ui.text_input(&mut self.zlib_password_buf).placeholder("密码").password().revealable().w(150.0).small().response();
                                    self.text_input_focused = self.text_input_focused || e.focused() || p.focused();
                                    if ui.button("账号登录").primary().small().disabled(self.zlib_searching).clicked() {
                                        self.start_zlib_login_password();
                                    }
                                    ui.text("密码不保存").text_size(11).text_color(muted_fg);
                                });
                                ui.row().w(card_inner_w).items_center().gap(8.0).children(|ui| {
                                    ui.text("Cookie 备选").text_size(13).text_color(muted_fg).w(label_w);
                                    let r = ui.text_input(&mut self.zlib_cookie_buf).placeholder("粘贴浏览器 Cookie").w(358.0).small().response();
                                    self.text_input_focused = self.text_input_focused || r.focused();
                                    if ui.button("Cookie 登录").outline().small().disabled(self.zlib_searching).clicked() {
                                        self.start_zlib_login_cookie();
                                    }
                                });
                            }
                        });
                    });
                });
            });
                        // 书源清理（独立白卡；过滤广告开关与上方「自动连读」一致用开/关小按钮；最多展示前 6 条不嵌套滚动）
                        let preview_box_bg = self.settings.paper_theme.card_bg();
                        ui.column().w(col_w).bg(surf).rounded(10).p(14).gap(9).children(|ui| {
                            ui.text("书源清理").font_medium().text_size(14).text_color(fg);
                            ui.row().w(col_w - 28.0).items_center().gap(6.0).children(|ui| {
                                ui.text("过滤广告").text_size(13).text_color(muted_fg).w(label_w);
                                for on in [true, false] {
                                    let label = if on { "开" } else { "关" };
                                    let b = if self.settings.ad_filter_enabled == on { ui.button(label).primary().small() } else { ui.button(label).outline().small() };
                                    if b.aria_label(format!("广告过滤开关 {label}")).clicked() && self.settings.ad_filter_enabled != on {
                                        self.settings.ad_filter_enabled = on;
                                        save_settings = true;
                                        self.apply_ad_filter_now();
                                    }
                                }
                            });
                            if self.settings.ad_filter_enabled {
                                ui.row().w(col_w - 28.0).items_center().gap(6.0).children(|ui| {
                                    ui.text("屏蔽词").text_size(13).text_color(muted_fg).w(label_w);
                                    let wr = ui.text_input(&mut self.ad_words_input).placeholder("某群号等，逗号分隔").w(214.0).response();
                                    self.text_input_focused = self.text_input_focused || wr.focused();
                                    if ui.button("应用").outline().small().tooltip("只过滤 160 字以内且含屏蔽词的短段，防误删长正文").clicked() {
                                        let words: Vec<String> = self.ad_words_input.split(['，', ',', '、', '\n'])
                                            .map(|w| w.trim().to_string())
                                            .filter(|w| w.chars().count() >= 2)
                                            .collect();
                                        self.settings.ad_custom_words = words;
                                        save_settings = true;
                                        self.apply_ad_filter_now();
                                        self.toast("已应用屏蔽词");
                                    }
                                });
                            }
                            ui.row().w(col_w - 28.0).items_center().justify_between().children(|ui| {
                                let info_txt = if !self.settings.ad_filter_enabled {
                                    "过滤已关 · 原文全部保留显示".to_string()
                                } else if self.last_ad_filter_info.1.is_empty() {
                                    "打开书后这里统计过滤结果".to_string()
                                } else {
                                    format!("《{}》已滤 {} 处", crate::ui_kit::truncate_chars(&self.last_ad_filter_info.1, 12), self.last_ad_filter_info.0)
                                };
                                ui.text(info_txt).text_size(12).text_color(muted_fg).truncate();
                                let pl = if self.settings_ad_preview_open { "收起" } else { "明细" };
                                if ui.button(pl).outline().small().aria_label(format!("广告过滤明细{pl}")).clicked() {
                                    self.settings_ad_preview_open = !self.settings_ad_preview_open;
                                }
                            });
                            if self.settings_ad_preview_open {
                                let samples = self.last_ad_filter_info.2.clone();
                                if samples.is_empty() {
                                    ui.text(if self.settings.ad_filter_enabled { "暂无过滤记录（先打开一本书）" } else { "已恢复原貌，重开过滤即可再次清理" })
                                        .text_size(12).text_color(muted_fg).w(col_w - 28.0);
                                } else {
                                    ui.column().w(col_w - 28.0).bg(preview_box_bg).rounded(8.0).p(8.0).gap(6.0).children(|ui| {
                                        for it in samples.iter().take(6) {
                                            ui.column().w(col_w - 44.0).gap(2.0).children(|ui| {
                                                ui.text(format!("{} · {}", it.reason, it.where_label)).text_size(11).text_color(muted_fg).truncate();
                                                ui.text(&it.excerpt).text_size(12).line_height(18).text_color(fg).w(col_w - 44.0);
                                            });
                                        }
                                        if samples.len() > 6 {
                                            ui.text(format!("… 另有 {} 处，共 {} 处", samples.len() - 6, samples.len())).text_size(11).text_color(muted_fg);
                                        }
                                    });
                                }
                            }
                            ui.row().w(col_w - 28.0).items_center().justify_between().children(|ui| {
                                ui.text("不改原文件，关闭过滤即还原").text_size(11).text_color(muted_fg);
                                if self.settings.ad_filter_enabled {
                                    if ui.button("关闭过滤还原原文").outline().small().clicked() {
                                        self.settings.ad_filter_enabled = false;
                                        save_settings = true;
                                        self.apply_ad_filter_now();
                                        self.toast("已关闭过滤，回书内即恢复原文");
                                    }
                                }
                            });
                        });

        });

        if save_settings {
            self.save_settings_now();
        }
        if let Some(d) = open_dir {
            let _ = std::process::Command::new("open").arg(d).spawn();
        }
    }
}

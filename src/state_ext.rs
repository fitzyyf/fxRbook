//! ReaderApp 的翻译、搜索与主循环 tick 部分实现（与 state.rs 同属一个类型的固有 impl）。

use std::sync::{Arc, atomic::AtomicBool};
use std::time::{Duration, Instant};

use crate::casting::{self, NARRATOR};
use crate::model::BookFormat;
use crate::persist::save_library;
use crate::pdf_ocr_bg::OcrJob;
use crate::state::{
    ReaderApp, RightTab, TransKey, TransPair, TrJob,
};

impl ReaderApp {
    pub(crate) fn enqueue_translation(&mut self, key: TransKey, text: String, source_lang: Option<String>) -> bool {
        self.enqueue_translation_inner(key, text, source_lang, false)
    }

    pub(crate) fn enqueue_translation_inner(&mut self, key: TransKey, text: String, source_lang: Option<String>, is_auto_prefetch: bool) -> bool {
        if text.trim().is_empty() {
            self.toast("没有可翻译的文字");
            return false;
        }
        if self.tr_results.get(&key).map(|p| p.error.is_none() && !p.translated.is_empty()).unwrap_or(false)
            || self.tr_staged.contains_key(&key)
            || self.tr_pending.values().any(|k| k == &key)
        {
            if !is_auto_prefetch {
                self.focus_trans_key = Some(key);
            }
            return true;
        }

        self.tr_req_counter += 1;
        let req_id = self.tr_req_counter;
        let cancel = Arc::new(AtomicBool::new(false));
        let settings = self.settings.translate.clone();
        let cache_dir = self.data_dir.join("tr_cache");
        let src_fp = crate::reading_focus::translation_fingerprint(&text);
        let job = TrJob {
            req_id,
            key: key.clone(),
            text,
            source_lang,
            settings,
            cache_dir,
            cancel: cancel.clone(),
        };
        if self.tr_tx.send(job).is_err() {
            self.toast("翻译后台线程异常，请重启应用");
            return false;
        }
        self.tr_cancels.insert(req_id, cancel);
        self.tr_pending.insert(req_id, key.clone());
        self.tr_req_fp.insert(req_id, src_fp);
        if is_auto_prefetch {
            self.tr_auto_prefetch.insert(req_id, key.page);
        } else {
            self.focus_trans_key = Some(key);
            self.right_tab = RightTab::Translate;
            self.show_right = true;
            self.settings.show_right_panel = true;
        }
        true
    }

    pub fn translate_current_focus_sentence(&mut self) {
        self.ensure_page_current();
        let range = self.selected_range.or_else(|| {
            if self.reading_session {
                if let Some((s, e)) = self.tts_snap.seg_global_range {
                    return Some((s, e));
                }
            }
            let (_, _, r) = self.companion_focus();
            r
        });
        let Some((s, e)) = range else {
            self.toast("请先在正文点选一句，或开始朗读");
            return;
        };
        let (page, text) = match &self.current_snap {
            Some(snap) => (snap.page_index, snap.text.get(s..e).map(|t| t.trim().to_string()).unwrap_or_default()),
            None => return,
        };
        if text.is_empty() {
            return;
        }
        if let Err(msg) = crate::reading_focus::validate_translate_ready(
            self.settings.translate.engine == crate::translate::TranslateEngine::OpenAICompatible,
            &self.settings.translate.base_url,
            &self.settings.translate.model,
        ) {
            self.toast(msg);
            return;
        }
        let key = TransKey { target_lang: self.settings.translate.target_lang.clone(), page, start: s, end: e };
        self.enqueue_translation(key, text, None);
    }

    pub fn translate_range(&mut self, start: usize, end: usize, page_idx: usize) {
        if let Some(snap) = &self.current_snap {
            if let Some(text) = snap.text.get(start..end).map(|t| t.trim().to_string()).filter(|t| !t.is_empty()) {
                let key = TransKey { target_lang: self.settings.translate.target_lang.clone(), page: page_idx, start, end };
                        self.enqueue_translation(key, text, None);
            }
        }
    }

    pub fn translate_whole_page_compare(&mut self) {
        self.ensure_page_current();
        if self.current_snap.is_none() {
            return;
        }
        self.page_compare = true;
        self.show_left = false; // 收起左目录，让原文/译文左右两栏更宽敞
        self.right_tab = RightTab::Translate;
        self.show_right = true;
        self.settings.show_right_panel = true;
        self.settings.show_left_toc = false;
        self.save_settings_now();

        let first_key = self.current_page_compare_rows().into_iter().next().map(|(k, _, _, _)| k);
        self.enqueue_parallel_page_now();
        self.last_parallel_page = Some(self.page_index);
        if let Some(fk) = first_key {
            if self.focus_trans_key.as_ref().map(|k| k.page != self.page_index).unwrap_or(true) {
                self.focus_trans_key = Some(fk);
            }
            self.toast("已开启左右对照，点击任意一段可高亮联动");
        } else {
            self.toast("本页没有可翻译的文字");
        }
    }

    pub fn close_parallel_compare(&mut self) {
        self.page_compare = false;
        self.last_parallel_page = None;
    }

    /// 翻页后的自动预取采用 200ms 停稳防抖：连续翻页只译最终停稳的那一页，避免旧页任务堵满单线程队列
    pub(crate) fn enqueue_parallel_page_quiet(&mut self) {
        self.tr_prefetch_target_page = self.page_index;
        self.tr_prefetch_deadline = Some(Instant::now() + Duration::from_millis(200));
    }

    /// 立即投递本页自动预取（不抢焦点、不强开面板），并取消其他页的未开始自动预取任务
    pub(crate) fn enqueue_parallel_page_now(&mut self) {
        self.tr_prefetch_deadline = None;
        let page = self.page_index;
        let target_lang = self.settings.translate.target_lang.clone();

        // 取消非当前页还在排队的自动预取任务（用户手动点击触发的任务保留不动）
        let stale: Vec<u64> = self.tr_auto_prefetch.iter()
            .filter(|(_, p)| **p != page)
            .map(|(rid, _)| *rid)
            .collect();
        for rid in stale {
            self.tr_auto_prefetch.remove(&rid);
            if let Some(cancel) = self.tr_cancels.remove(&rid) {
                cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            self.tr_pending.remove(&rid);
            self.tr_req_fp.remove(&rid);
        }

        let jobs: Vec<(TransKey, String)> = match &self.current_snap {
            Some(snap) if snap.page_index == page => snap.paras.iter().filter_map(|p| {
                let text = snap.text.get(p.start..p.end)?.to_string();
                if text.trim().chars().count() < 2 {
                    return None;
                }
                let key = TransKey { target_lang: target_lang.clone(), page, start: p.start, end: p.end };
                if self.tr_results.contains_key(&key) || self.tr_staged.contains_key(&key) {
                    return None;
                }
                Some((key, text))
            }).collect(),
            _ => Vec::new(),
        };
        for (key, text) in jobs {
            self.enqueue_translation_inner(key, text, None, true);
        }
    }

    pub fn retry_parallel_key(&mut self, key: &TransKey) {
        let text = self.current_snap.as_ref().and_then(|sn| sn.text.get(key.start..key.end)).map(|t| t.to_string()).unwrap_or_default();
        self.tr_results.remove(key);
        if text.trim().is_empty() {
            return;
        }
        self.enqueue_translation(key.clone(), text, None);
    }

    /// 只朗读当前选中的一段原文（不开启连续翻页），适合对照时听某一句。
    pub fn speak_range_once(&mut self, start: usize, end: usize) {
        self.ensure_page_current();
        let Some(snap) = &self.current_snap else { return };
        let Some(raw) = snap.text.get(start..end) else { return };
        let text = raw.trim().to_string();
        if text.is_empty() { return; }
        // 修正 trim 带来的起始字节偏移，避免段首换行/空格导致逐词高亮错位
        let lead_trim = raw.len() - raw.trim_start().len();
        let gs = start + lead_trim;
        let ge = gs + text.len();
        let speaker = self.speaker_at_offset(gs);
        let rc = self.role_configs.iter().find(|r| r.speaker == speaker).cloned()
            .or_else(|| self.role_configs.first().cloned());
        let pitch = rc.as_ref().map(|r| r.pitch).unwrap_or(1.0);
        let rate_delta = rc.as_ref().map(|r| r.rate_delta).unwrap_or(0.0);
        let voice_id = rc.as_ref().and_then(|r| if r.voice_id.is_empty() { None } else { Some(r.voice_id.clone()) });
        let item = crate::tts::SpeakItem {
            text: text.clone(),
            speaker,
            voice_id,
            fallback_lang: if self.book_lang_tag().starts_with("zh") { "zh-CN".into() } else { "en-US".into() },
            rate: (self.settings.speed_factor() * (1.0 + rate_delta)).clamp(0.5, 2.4),
            pitch,
            volume: if self.force_silent_tts { 0.0 } else { 1.0 },
            post_delay: 0.05,
            global_start: gs,
            global_end: ge,
        };
        self.execute_speak_items(vec![item], Some("朗读选中原文".to_string()), None, false);
        // 不开启连读翻页，但在当前页上绘制实时逐词与当前句高亮
        self.inline_page_highlight = true;
        self.reading_page_index = self.page_index;
    }

    pub fn is_translating_key(&self, key: &TransKey) -> bool {
        self.tr_pending.values().any(|k| k == key) || self.tr_staged.contains_key(key)
    }

    pub fn is_translating_any(&self) -> bool {
        !self.tr_pending.is_empty() || !self.tr_staged.is_empty()
    }

    /// 右侧面板「当前译文」优先跟随正在朗读的段落 -> 当前选中的行 -> 上次点选的行 -> 本页第一段（不再停留在旧段乱跳）
    /// 右侧面板「当前译文」查找 key：朗读播放中优先实时跟随当前朗读段落的精确 TransKey（查不到再退回显式焦点）；
    /// 非朗读时严格尊重用户显式选择的 focus_trans_key（点哪句看哪句，不劫持用户选择）。
    pub fn effective_focus_trans_key(&self) -> Option<TransKey> {
        if self.tts_snap.active {
            if let Some((s, e)) = self.current_active_seg_range() {
                let k = TransKey {
                    target_lang: self.settings.translate.target_lang.clone(),
                    page: self.page_index,
                    start: s,
                    end: e,
                };
                if self.tr_results.get(&k).map(|p| !p.translated.is_empty()).unwrap_or(false) || self.is_translating_key(&k) {
                    return Some(k);
                }
            }
            let cs = self.tts_snap.seg_global_range.unwrap_or((0, 0));
            if let Some(m) = self.trans_speak_map.iter().find(|m| m.global_range.0 < cs.1 && cs.0 < m.global_range.1) {
                if m.key.page == self.page_index {
                    return Some(m.key.clone());
                }
            }
        }
        self.focus_trans_key.clone()
    }

    /// 原子批量发布译文：用户正在输入或刚点选文字（250ms 内）时当前页暂缓上屏，其他已就绪结果一次性同帧提交；
    /// 离屏页译文立即入库缓存，翻回去立即可见。
    pub(crate) fn flush_staged_translations(&mut self) {
        if self.tr_staged.is_empty() {
            return;
        }
        let hold_current_page = self.text_input_focused
            || self.selection_changed_at.map(|t| t.elapsed() < Duration::from_millis(250)).unwrap_or(false);
        let cur_page = self.page_index;
        let keys: Vec<TransKey> = self.tr_staged.keys()
            .filter(|k| !(hold_current_page && k.page == cur_page))
            .cloned()
            .collect();
        for k in keys {
            if let Some(pair) = self.tr_staged.remove(&k) {
                self.tr_results.insert(k, pair);
            }
        }
    }

    pub fn focused_translation(&self) -> Option<(&TransKey, &TransPair)> {
        let k = self.effective_focus_trans_key()?;
        self.tr_results.get_key_value(&k).map(|(rk, p)| (rk, p))
    }

    pub fn is_focus_trans_pending(&self) -> bool {
        self.effective_focus_trans_key().map(|k| self.is_translating_key(&k)).unwrap_or(false)
    }

    pub fn current_page_compare_rows(&self) -> Vec<(TransKey, String, Option<TransPair>, bool)> {
        let target_lang = self.settings.translate.target_lang.clone();
        let Some(snap) = &self.current_snap else { return Vec::new() };
        let mut out = Vec::new();
        for p in &snap.paras {
            let source = snap.text[p.start..p.end].to_string();
            if source.trim().chars().count() < 2 {
                continue;
            }
            let key = TransKey { target_lang: target_lang.clone(), page: self.page_index, start: p.start, end: p.end };
            let pair = self.tr_results.get(&key).cloned();
            let pending = self.is_translating_key(&key);
            out.push((key, source, pair, pending));
        }
        out
    }

    pub fn run_search(&mut self) {
        self.search_hits.clear();
        self.search_cursor = 0;
        let q = self.search_query.trim().to_string();
        if q.is_empty() {
            self.search_active = false;
            self.search_auto_jump_pending = false;
            return;
        }
        // 识别优于回忆：记录最近搜索词（去重置顶，最多留 5 个并持久化）
        self.settings.recent_searches.retain(|s| s != &q);
        self.settings.recent_searches.insert(0, q.clone());
        self.settings.recent_searches.truncate(5);
        self.save_settings_now();

        self.ensure_page_current();
        match self.book.as_ref().map(|b| b.format) {
            Some(BookFormat::Epub) => {
                if let Some(session) = &mut self.book {
                    let pc = session.page_count();
                    let needle = q.as_bytes().to_ascii_lowercase();
                    for pi in 0..pc {
                        let t = session.text_of_page(pi);
                        for (s, e) in find_all_ci(&t, &needle) {
                            self.search_hits.push((pi, s, e));
                        }
                    }
                }
                self.search_active = false;
                self.finish_search_jump_if_needed();
            }
            Some(BookFormat::Pdf) => {
                self.search_active = true;
                self.search_scan_next = 0;
                self.search_auto_jump_pending = true;
            }
            None => {}
        }
    }

    pub fn step_search(&mut self, forward: bool) {
        if self.search_hits.is_empty() {
            return;
        }
        if forward {
            self.search_cursor = (self.search_cursor + 1) % self.search_hits.len();
        } else {
            self.search_cursor = if self.search_cursor == 0 { self.search_hits.len() - 1 } else { self.search_cursor - 1 };
        }
        self.jump_to_search_hit(self.search_cursor);
    }

    pub fn jump_to_search_hit(&mut self, idx: usize) {
        if idx >= self.search_hits.len() {
            return;
        }
        let (p, s, e) = self.search_hits[idx];
        self.search_cursor = idx;
        self.go_to_page(p, false);
        self.ensure_page_current();
        self.selected_range = Some(self.sentence_bounds_containing(s).unwrap_or((s, e)));
    }

    pub(crate) fn finish_search_jump_if_needed(&mut self) {
        if self.search_auto_jump_pending && !self.search_hits.is_empty() {
            self.search_auto_jump_pending = false;
            self.jump_to_search_hit(0);
            self.toast(format!("找到 {} 处匹配", self.search_hits.len()));
        }
    }

    pub fn search_hits_on_current_page(&self) -> Vec<(usize, usize)> {
        self.search_hits.iter().filter(|(p, _, _)| *p == self.page_index).map(|(_, s, e)| (*s, *e)).collect()
    }

    pub fn tick(&mut self, viewport_w: f32, viewport_h: f32) {
        self.last_viewport = (viewport_w, viewport_h);
        self.poll_update_events();
        self.poll_ext_events();
        self.poll_icloud_changes();
        self.poll_zlib_events();
        if !self.update_auto_checked && self.update_started_at.elapsed().as_millis() >= 5000 {
            self.update_auto_checked = true;
            self.start_update_check(true);
        }

        if self.book.is_some() {
            self.ensure_page_current();
            self.poll_speaker_scan();
            self.poll_search_scan();
        }

        if self.book.as_ref().map(|b| b.format == BookFormat::Pdf).unwrap_or(false) {
            self.pump_pdf_ocr();
            self.pump_pdf_prerender_and_request();
        }
        if (self.page_compare || self.settings.inline_bilingual) && self.book.is_some() && self.last_parallel_page != Some(self.page_index) {
            self.last_parallel_page = Some(self.page_index);
            self.enqueue_parallel_page_quiet();
        }

        if self.active_tts_is_edge {
            if let Some(e) = &mut self.edge {
                e.poll();
                self.tts_snap = e.snapshot();
            }
            if let Some(msg) = self.tts_snap.last_error.clone() {
                if self.reading_session {
                    // 在线播放中途网络异常：停在线，从当前位置用系统语音接着读，不中断阅读体验
                    let off = self.edge.as_ref().map(|e| e.next_unfinished_global_start()).or_else(|| self.tts_snap.seg_global_range.map(|(s, _)| s));
                    if let Some(e) = &mut self.edge {
                        e.stop();
                    }
                    self.active_tts_is_edge = false;
                    self.tts_error = None;
                    self.toast(format!("在线语音中断（{msg}），已切系统语音接着朗读"));
                    self.start_reading_from_internal(off, true);
                } else {
                    self.stop_reading();
                    self.toast(format!("在线语音播放失败：{msg}"));
                }
            }
        } else if self.tts.is_some() {
            if let Some(t) = &mut self.tts {
                t.poll();
                self.tts_snap = t.snapshot();
            }
            if let Some(err) = &self.tts_snap.last_error {
                if self.tts_error.as_deref() != Some(err.as_str()) {
                    self.tts_error = Some(err.clone());
                }
            }
        }

        if self.inline_page_highlight && !self.tts_snap.active {
            self.inline_page_highlight = false;
        }
        if self.tts.is_some() || self.active_tts_is_edge || self.reading_session || self.trans_tts_session {
            // 演员参数实时改配（防抖后从当前句重读）
            if let Some(due) = self.role_reload_after {
                if Instant::now() >= due {
                    self.role_reload_after = None;
                    if self.reading_session && self.tts_snap.active && !self.tts_snap.paused && self.reading_page_index == self.page_index {
                        let off = self.tts_snap.seg_global_range.map(|(s, _)| s);
                        self.start_reading_from(off);
                    }
                }
            }

            // 本页读完：连读开启则自动翻下一页继续
            if self.reading_session && self.tts_snap.all_finished && self.tts_snap.last_error.is_none() {
                self.reading_session = false;
                let pc = self.page_count();
                if self.settings.auto_next_page && self.preview_label.is_none() && self.page_index + 1 < pc {
                    let next_p = self.page_index + 1;
                    self.go_to_page(next_p, true);
                    self.start_reading_from(None);
                } else {
                    self.last_page_read_finished = true;
                }
            }

            // 连读译文读完一页：清映射并按 auto_next_page 续读下一页译文
            if self.trans_tts_session && self.tts_snap.all_finished && self.tts_snap.last_error.is_none() {
                self.trans_tts_session = false;
                self.trans_speak_map.clear();
                let pc = self.page_count();
                if self.settings.auto_next_page && self.page_index == self.trans_session_page && self.page_index + 1 < pc {
                    let next_p = self.page_index + 1;
                    self.go_to_page(next_p, true);
                    self.start_reading_page_translation();
                }
            }
        }

        if let Some(dl) = self.sleep_deadline {
            if Instant::now() >= dl {
                self.sleep_deadline = None;
                self.sleep_idx = 0;
                let was_speaking = self.tts_snap.active;
                self.stop_reading();
                if was_speaking {
                    self.toast("定时时间到，已停止朗读");
                }
            }
        }

        let mut received = Vec::new();
        while let Ok(res) = self.tr_rx.try_recv() {
            received.push(res);
        }
        for res in received {
            self.tr_pending.remove(&res.req_id);
            self.tr_cancels.remove(&res.req_id);
            self.tr_auto_prefetch.remove(&res.req_id);
            let expected_fp = self.tr_req_fp.remove(&res.req_id).unwrap_or_else(|| crate::reading_focus::translation_fingerprint(&res.source));
            let cur_slice = self.current_snap.as_ref().and_then(|sn| sn.text.get(res.key.start..res.key.end));
            if !crate::reading_focus::should_accept_translation(res.key.page, self.page_index, cur_slice, &res.source, expected_fp) {
                continue; // 过期或源文本已变化的结果直接丢弃，绝不覆盖新段
            }
            let pair = match res.outcome {
                Ok(o) => TransPair {
                    source: res.source,
                    translated: o.text,
                    provider: o.provider_label,
                    from_cache: o.from_cache,
                    error: None,
                },
                Err(e) => {
                    if e == "已取消" {
                        continue;
                    }
                    TransPair { source: res.source, translated: String::new(), provider: String::new(), from_cache: false, error: Some(e) }
                }
            };
            self.tr_staged.insert(res.key, pair);
        }
        self.flush_staged_translations();
        if let Some(deadline) = self.tr_prefetch_deadline {
            if Instant::now() >= deadline {
                let target = self.tr_prefetch_target_page;
                self.tr_prefetch_deadline = None;
                if self.page_index == target && (self.page_compare || self.settings.inline_bilingual) {
                    self.enqueue_parallel_page_now();
                }
            }
        }

        if let Some((_, at)) = &self.toast {
            if at.elapsed() > Duration::from_millis(3500) {
                self.toast = None;
            }
        }

        if self.book.is_some() && self.persist_dirty && self.last_persist_at.elapsed() > Duration::from_millis(600) {
            self.save_progress_now();
            save_library(&self.data_dir, &self.library).ok();
            self.last_persist_at = Instant::now();
            self.persist_dirty = false;
        }
    }

    pub(crate) fn poll_speaker_scan(&mut self) {
        if !self.speaker_scan_active {
            return;
        }
        let Some(session) = &mut self.book else {
            self.speaker_scan_active = false;
            return;
        };
        let pc = session.page_count();
        let limit = if session.format == BookFormat::Pdf { pc.min(120) } else { pc.min(300) };
        let batch = if session.format == BookFormat::Pdf { 6 } else { 10 };
        let end = (self.speaker_scan_cursor + batch).min(limit);
        let mut found_new = false;
        for p in self.speaker_scan_cursor..end {
            let txt = session.native_text_of_page(p);
            if txt.is_empty() {
                continue;
            }
            for seg in casting::cast_segments(&txt, true) {
                if seg.is_dialogue && seg.speaker != NARRATOR && !self.discovered_speakers.contains(&seg.speaker) {
                    self.discovered_speakers.push(seg.speaker.clone());
                    found_new = true;
                }
            }
        }
        self.speaker_scan_cursor = end;
        if found_new {
            let mut full_auto = self.auto_cast_for_mode(&self.discovered_speakers);
            self.apply_role_overrides(&mut full_auto);
            for new_c in full_auto {
                if new_c.speaker != NARRATOR && !self.role_configs.iter().any(|r| r.speaker == new_c.speaker) {
                    let mut c = new_c;
                    c.color_index = self.role_configs.len() % crate::model::ROLE_COLORS.len();
                    self.role_configs.push(c);
                }
            }
        }
        if self.speaker_scan_cursor >= limit || limit == 0 {
            self.speaker_scan_active = false;
        }
    }

    pub(crate) fn poll_search_scan(&mut self) {
        if !self.search_active {
            return;
        }
        let Some(session) = &mut self.book else {
            self.search_active = false;
            return;
        };
        let q = self.search_query.trim().as_bytes().to_ascii_lowercase();
        if q.is_empty() {
            self.search_active = false;
            return;
        }
        let pc = session.page_count();
        let end = (self.search_scan_next + 24).min(pc);
        for p in self.search_scan_next..end {
            let t = session.native_text_of_page(p);
            for (s, e) in find_all_ci(&t, &q) {
                self.search_hits.push((p, s, e));
            }
        }
        self.search_scan_next = end;
        if self.search_auto_jump_pending && !self.search_hits.is_empty() {
            self.finish_search_jump_if_needed();
        }
        if self.search_scan_next >= pc {
            self.search_active = false;
            self.search_auto_jump_pending = false;
            self.toast(format!("全书搜索完成：共 {} 处匹配", self.search_hits.len()));
        }
    }

    fn enqueue_ocr_page(&mut self, page: usize) {
        if page >= self.page_count() {
            return;
        }
        let (path, native_short, already_done) = {
            let Some(session) = &mut self.book else { return };
            if session.format != BookFormat::Pdf || session.has_ocr_text(page) {
                return;
            }
            let nt = session.native_text_of_page(page);
            let short = nt.chars().filter(|c| c.is_alphanumeric()).count() < 10;
            (session.path.clone(), short, false)
        };
        let _ = already_done;
        if !native_short {
            return;
        }
        let key = (path.clone(), page);
        if self.ocr_in_flight.contains(&key) {
            return;
        }
        if self.ocr_tx.try_send(OcrJob { path, page }).is_ok() {
            self.ocr_in_flight.insert(key);
        }
    }

    pub(crate) fn pump_pdf_ocr(&mut self) {
        let mut done_list = Vec::new();
        while let Ok(d) = self.ocr_rx.try_recv() {
            done_list.push(d);
        }
        for done in done_list {
            self.ocr_in_flight.remove(&(done.path.clone(), done.page));
            let mut matched_current_book = false;
            if let Some(session) = &mut self.book {
                if session.path == done.path {
                    matched_current_book = true;
                    if let Some(t) = &done.text {
                        session.apply_ocr_text(done.page, t.clone());
                    }
                }
            }
            if matched_current_book && done.page == self.page_index {
                self.dirty_page = true;
                self.ensure_page_current();
            }
            if self.pending_read_after_ocr_page == Some(done.page) {
                self.pending_read_after_ocr_page = None;
                if self.page_index == done.page {
                    if self.current_snap.as_ref().map(|sn| !sn.text.trim().is_empty()).unwrap_or(false) {
                        self.start_reading_from(None);
                    } else {
                        self.toast("本页未识别到可朗读文字");
                    }
                }
            }
        }

        // 当前页与后续两页后台预识别（只排文字极少的扫描页）
        if self.book.as_ref().map(|b| b.format == BookFormat::Pdf).unwrap_or(false) {
            let p = self.page_index;
            self.enqueue_ocr_page(p);
            self.enqueue_ocr_page(p + 1);
            self.enqueue_ocr_page(p + 2);
        }
        self.ocr_working = !self.ocr_in_flight.is_empty();
    }

}

pub fn find_all_ci(hay: &str, needle_lower: &[u8]) -> Vec<(usize, usize)> {
    if needle_lower.is_empty() || needle_lower.len() > hay.len() {
        return Vec::new();
    }
    let hb = hay.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + needle_lower.len() <= hb.len() {
        let window = &hb[i..i + needle_lower.len()];
        if window.eq_ignore_ascii_case(needle_lower) && hay.is_char_boundary(i) && hay.is_char_boundary(i + needle_lower.len()) {
            out.push((i, i + needle_lower.len()));
            i += needle_lower.len();
            continue;
        }
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn reader_lifecycle_roles_bookmarks_search_and_translation_worker() {
        let dir = std::env::temp_dir().join(format!("fxr_state_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut app = ReaderApp::new(dir.clone(), true, None);

        assert!(app.library.len() >= 3, "内置示例书应已进书架");
        assert!(app.book.is_some(), "首次启动应自动打开第一本示例书");
        for _ in 0..8 {
            app.tick(1360.0, 880.0);
        }
        let roles: Vec<&str> = app.role_configs.iter().map(|r| r.speaker.as_str()).collect();
        assert!(roles.contains(&"旁白") && roles.contains(&"林晚"), "演员表应有旁白和林晚：{roles:?}");
        assert!(app.current_snap.is_some() && !app.page_segments.is_empty());

        // 书签与进度持久化
        app.go_to_page(1, false);
        app.tick(1360.0, 880.0);
        app.toggle_bookmark_current_page();
        assert!(app.is_bookmarked_current_page());
        app.save_progress_now();
        app.save_library_now();

        // 点选与多角色开关
        let first_seg = app.page_segments[0].clone();
        app.select_range(first_seg.start, first_seg.end);
        assert!(app.selected_text().is_some());
        app.set_multi_role(false);
        assert!(app.page_segments.iter().all(|s| s.speaker == NARRATOR));
        app.set_multi_role(true);

        // 全书搜索（EPUB 同步）
        app.search_query = "灯塔".to_string();
        app.run_search();
        assert!(app.search_hits.len() >= 3, "「灯塔」应在示例书里有多处匹配");

        // 角色配音记忆持久化
        let mut nar = app.role_configs[0].clone();
        nar.pitch = 1.12;
        app.update_role_config(nar, true);

        // 本地 mock OpenAI 接口验证后台翻译线程闭环（不依赖外网）
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_c = stop.clone();
        std::thread::spawn(move || {
            listener.set_nonblocking(true).unwrap();
            while !stop_c.load(std::sync::atomic::Ordering::Relaxed) {
                if let Ok((mut stream, _)) = listener.accept() {
                    stream.set_nonblocking(false).unwrap();
                    stream.set_read_timeout(Some(Duration::from_secs(2))).ok();
                    let mut acc = Vec::new();
                    let mut buf = [0u8; 4096];
                    loop {
                        let n = stream.read(&mut buf).unwrap_or(0);
                        if n == 0 { break; }
                        acc.extend_from_slice(&buf[..n]);
                        if let Some(hp) = find_subslice_pos(&acc, b"\r\n\r\n") {
                            let hs = String::from_utf8_lossy(&acc[..hp]);
                            let cl: usize = hs.lines().filter_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").and_then(|v| v.trim().parse().ok())).next().unwrap_or(0);
                            if acc.len() >= hp + 4 + cl { break; }
                        }
                    }
                    let body = "{\"choices\":[{\"message\":{\"role\":\"assistant\",\"content\":\"后台译文：一切顺利。\"}}]}";
                    let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body);
                    let _ = stream.write_all(resp.as_bytes());
                } else {
                    std::thread::sleep(Duration::from_millis(8));
                }
            }
        });
        app.settings.translate.engine = crate::translate::TranslateEngine::OpenAICompatible;
        app.settings.translate.base_url = format!("http://{addr}/v1");
        app.settings.translate.model = "mock".to_string();
        app.select_range(first_seg.start, first_seg.end);
        app.translate_current_focus_sentence();
        assert_eq!(app.right_tab, RightTab::Translate);
        assert!(app.is_translating_any() || app.focused_translation().is_some());

        let start = Instant::now();
        let mut got_ok = false;
        while start.elapsed() < Duration::from_secs(6) {
            app.tick(1360.0, 880.0);
            if let Some((_, pair)) = app.focused_translation() {
                if pair.error.is_some() {
                    panic!("mock 翻译意外失败：{:?}", pair.error);
                }
                assert!(pair.translated.contains("一切顺利"), "{}", pair.translated);
                assert_eq!(pair.source, app.selected_text().unwrap_or_default().trim());
                got_ok = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(got_ok, "6 秒内未收到 mock 翻译结果");

        // 重新打开实例验证持久化设置与角色记忆被读回
        app.save_settings_now();
        let app2 = ReaderApp::new(dir.clone(), false, None);
        assert!(app2.settings.role_voices.get("旁白").map(|c| (c.pitch - 1.12).abs() < 0.001).unwrap_or(false), "旁白自定义音调应持久化");
        assert!(app2.library.iter().any(|e| e.total_pages > 0 && !e.bookmarks.is_empty()), "书签与总页数应持久化");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn find_subslice_pos(hay: &[u8], needle: &[u8]) -> Option<usize> {
        hay.windows(needle.len()).position(|w| w == needle)
    }

    #[test]
    fn pdf_book_session_and_incremental_search() {
        let dir = std::env::temp_dir().join(format!("fxr_state_pdf_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = crate::samples::ensure_sample_books(&dir);
        let mut app = ReaderApp::new(dir.clone(), false, Some(paths[1].clone()));
        assert_eq!(app.book.as_ref().unwrap().format, BookFormat::Pdf);
        app.go_to_page(1, false);
        app.tick(1360.0, 880.0);
        let seg = app.page_segments.iter().find(|s| s.end > s.start + 6).unwrap().clone();
        let rects = app.book.as_ref().unwrap().pdf_highlight_rects(1, seg.start, seg.end, 900);
        assert!(!rects.is_empty(), "PDF 当前页片段应能算出原生高亮框");

        app.search_query = "雨".to_string();
        app.run_search();
        for _ in 0..20 {
            app.tick(1360.0, 880.0);
            if !app.search_active { break; }
        }
        assert!(!app.search_active, "PDF 增量搜索应在有限 tick 内完成");
        assert!(!app.search_hits.is_empty(), "PDF 搜索「雨」应找到匹配");
        let _ = std::fs::remove_dir_all(&dir);
    }

}

impl ReaderApp {
    pub fn update_is_busy(&self) -> bool {
        matches!(
            self.update_state.kind,
            crate::updater::UpdateUiKind::Checking | crate::updater::UpdateUiKind::Running
        ) || (!self.update_auto_checked && self.update_started_at.elapsed().as_secs() < 6)
    }

    fn ensure_update_worker(&mut self) {
        if self.update_cmd_tx.is_some() {
            return;
        }
        let h = crate::updater::spawn_update_worker(self.data_dir.clone());
        self.update_cmd_tx = Some(h.cmd_tx);
        self.update_event_rx = Some(h.event_rx);
    }

    pub fn start_update_check(&mut self, silent: bool) {
        self.ensure_update_worker();
        if !silent {
            self.update_manual_check = true;
            self.update_state.kind = crate::updater::UpdateUiKind::Checking;
            self.update_state.status_text = "正在检查更新…".to_string();
            self.update_state.pct = 0;
        }
        if let Some(tx) = &self.update_cmd_tx {
            let _ = tx.send(crate::updater::UpdateCommand::Check { silent, include_preview: self.settings.update_include_preview });
        }
    }

    pub fn toggle_update_channel(&mut self) {
        self.settings.update_include_preview = !self.settings.update_include_preview;
        self.save_settings_now();
        self.update_state.target_version.clear();
        self.update_state.summary.clear();
        self.update_state.kind = crate::updater::UpdateUiKind::Hidden;
        self.start_update_check(false);
    }

    pub fn start_update_download(&mut self) {
        self.ensure_update_worker();
        self.update_state.kind = crate::updater::UpdateUiKind::Running;
        self.update_state.status_text = "准备下载升级包…".to_string();
        self.update_state.pct = 1;
        if let Some(tx) = &self.update_cmd_tx {
            let _ = tx.send(crate::updater::UpdateCommand::StartUpgrade);
        }
        self.toast("开始升级：优先增量包，增量不行自动改用完整包");
    }

    pub fn poll_update_events(&mut self) {
        let mut pending = Vec::new();
        if let Some(rx) = &self.update_event_rx {
            for ev in rx.try_iter() {
                pending.push(ev);
            }
        }
        for ev in pending {
            self.apply_update_event(ev);
        }
    }

    pub fn apply_update_event(&mut self, ev: crate::updater::UpdateEvent) {
        use crate::updater::{UpdateEvent, UpdateUiKind};
        match ev {
            UpdateEvent::Checking { silent } => {
                if !silent {
                    self.update_state.kind = UpdateUiKind::Checking;
                    self.update_state.status_text = "正在检查更新…".to_string();
                }
            }
            UpdateEvent::UpToDate { silent, .. } => {
                if !self.update_manual_check {
                    // 静默检查保持隐身
                }
                if !silent || self.update_manual_check {
                    if self.update_state.kind == UpdateUiKind::Checking || self.update_manual_check {
                        self.toast("当前已是最新版本");
                    }
                    self.update_manual_check = false;
                }
                self.update_state.kind = UpdateUiKind::Hidden;
            }
            UpdateEvent::Available { version, summary, .. } => {
                self.update_manual_check = false;
                self.update_state.kind = UpdateUiKind::Available;
                self.update_state.target_version = version.clone();
                self.update_state.summary = summary.clone();
                self.update_state.status_text = format!("新版本 v{version} · {summary}");
                self.update_state.pct = 0;
            }
            UpdateEvent::Progress { stage, pct } => {
                self.update_state.kind = UpdateUiKind::Running;
                self.update_state.status_text = format!("{stage} {pct}%");
                self.update_state.pct = pct;
            }
            UpdateEvent::Notice { text } => {
                self.toast(&text);
            }
            UpdateEvent::ReadyRestart { version, app_path, used_full, bytes_downloaded } => {
                self.update_manual_check = false;
                self.update_state.kind = UpdateUiKind::ReadyRestart;
                self.update_state.target_version = version.clone();
                self.update_state.app_path = Some(app_path);
                let way = if used_full { "完整包" } else { "增量" };
                let sz = if bytes_downloaded > 0 { format!(" · {}", crate::updater::fmt_size(bytes_downloaded)) } else { String::new() };
                self.update_state.status_text = format!("v{version} 已就绪（{way}{sz}）");
                self.toast("新版本已校验并换入，点击「重启并升级」即可生效");
            }
            UpdateEvent::Failed { message, silent } => {
                self.update_manual_check = false;
                if silent {
                    return;
                }
                self.update_state.kind = UpdateUiKind::Failed;
                self.update_state.status_text = format!("升级未完成：{message}");
            }
        }
    }

    pub fn restart_to_updated_app(&mut self) {
        if let Some(path) = self.update_state.app_path.clone() {
            self.close_cleanup();
            crate::updater::spawn_new_binary_after_exit(&path);
            std::process::exit(0);
        }
    }
}


impl ReaderApp {
    /// 选中句就地翻译：在正文中该句下方直接出译文小卡，不强制弹开右侧面板把正文挤窄
    pub fn translate_selected_inline(&mut self) {
        self.ensure_page_current();
        let Some((s, e)) = self.selected_range else {
            self.toast("先点选一句再翻译");
            return;
        };
        if let Err(msg) = crate::reading_focus::validate_translate_ready(
            self.settings.translate.engine == crate::translate::TranslateEngine::OpenAICompatible,
            &self.settings.translate.base_url,
            &self.settings.translate.model,
        ) {
            self.toast(msg);
            return;
        }
        let Some(snap) = &self.current_snap else { return };
        let text = snap.text.get(s..e).unwrap_or("").trim().to_string();
        if text.is_empty() {
            return;
        }
        let key = TransKey { target_lang: self.settings.translate.target_lang.clone(), page: snap.page_index, start: s, end: e };
        self.focus_trans_key = Some(key.clone());
        // 复用静默投递通道（不强开右面板、不覆盖刚设的 focus_trans_key）
        self.enqueue_translation_inner(key, text, None, true);
    }
}

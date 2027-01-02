#![allow(deprecated)]
//! 多角色有声朗读引擎：基于 macOS NSSpeechSynthesizer（objc2-app-kit 官方生成协议绑定，纯 Rust 无 Swift）。
//! 采用「逐段串行 + 段间微停顿」队列驱动：每个 utterance（句/角色段）可独立指定声线、语速（WPM）、
//! 音调（NSSpeechPitchBaseProperty）、音量；Delegate 逐词回调驱动伴读字幕与正文高亮。

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly, DefinedClass, define_class, msg_send};
use objc2_app_kit::{
    NSVoiceLocaleIdentifier, NSVoiceName, NSSpeechBoundary, NSSpeechPitchBaseProperty,
    NSSpeechSynthesizer, NSSpeechSynthesizerDelegate, NSSpeechSynthesizerVoiceName,
};
use objc2_foundation::{
    NSDate, NSDefaultRunLoopMode, NSDictionary, NSNumber, NSRange, NSObject, NSObjectProtocol,
    NSRunLoop, NSString,
};

use crate::casting::{NARRATOR, TextLang, utf16_to_byte};
use crate::model::RoleConfig;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceInfo {
    pub id: String,       // NSSpeech voice identifier（可直接传给 setVoice）
    pub name: String,     // 展示名（如“婷婷”、“Samantha”）
    pub language: String, // 语言标签（zh-CN / en-US）
    pub quality: i64,
}

#[derive(Debug, Clone)]
pub struct SpeakItem {
    /// 必须等于原页面字符串中 [global_start, global_end) 的切片（保证 UTF-16 回调精确映射）
    pub text: String,
    pub speaker: String,
    pub voice_id: Option<String>,
    pub fallback_lang: String,
    /// 相对语速倍率，1.0 为系统默认语速。
    pub rate: f32,
    /// 音调倍率，1.0 为系统默认音调基准。
    pub pitch: f32,
    pub volume: f32,
    pub post_delay: f64,
    pub global_start: usize,
    pub global_end: usize,
}

#[derive(Debug, Clone)]
pub struct TtsSnapshot {
    pub active: bool,
    pub paused: bool,
    pub all_finished: bool,
    /// 当前高亮段（batch 内下标）
    pub active_seg: Option<usize>,
    pub seg_count: usize,
    pub finished_count: usize,
    pub started_count: usize,
    pub seg_global_range: Option<(usize, usize)>,
    pub word_global_range: Option<(usize, usize)>,
    pub stalled: bool,
    pub last_error: Option<String>,
}

impl Default for TtsSnapshot {
    fn default() -> Self {
        Self {
            active: false,
            paused: false,
            all_finished: false,
            active_seg: None,
            seg_count: 0,
            finished_count: 0,
            started_count: 0,
            seg_global_range: None,
            word_global_range: None,
            stalled: false,
            last_error: None,
        }
    }
}

struct TtsShared {
    speaking_started_at: Option<Instant>,
    start_fail_count: u32,
    active: bool,
    paused: bool,
    all_finished: bool,
    active_seg: Option<usize>,
    playing: Option<usize>,
    next_batch_idx: usize,
    started_set: HashSet<usize>,
    finished_set: HashSet<usize>,
    seg_count: usize,
    seg_global_ranges: Vec<(usize, usize)>,
    seg_texts: Vec<String>,
    seg_post_delays: Vec<f64>,
    word_local: HashMap<usize, Range<usize>>,
    next_not_before: Option<Instant>,
    last_event: Instant,
    last_error: Option<String>,
}

impl Default for TtsShared {
    fn default() -> Self {
        Self {
            active: false,
            paused: false,
            all_finished: false,
            active_seg: None,
            playing: None,
            next_batch_idx: 0,
            started_set: HashSet::new(),
            finished_set: HashSet::new(),
            seg_count: 0,
            seg_global_ranges: Vec::new(),
            seg_texts: Vec::new(),
            seg_post_delays: Vec::new(),
            word_local: HashMap::new(),
            speaking_started_at: None,
            start_fail_count: 0,
            next_not_before: None,
            last_event: Instant::now(),
            last_error: None,
        }
    }
}

impl TtsShared {
    fn snapshot(&self) -> TtsSnapshot {
        let seg_global_range = self.active_seg.and_then(|i| self.seg_global_ranges.get(i).copied());
        let word_global_range = self.active_seg.and_then(|i| {
            let seg_start = self.seg_global_ranges.get(i)?.0;
            let local = self.word_local.get(&i)?;
            if local.end <= self.seg_texts.get(i).map(|s| s.len()).unwrap_or(0) {
                Some((seg_start + local.start, seg_start + local.end))
            } else {
                None
            }
        });
        TtsSnapshot {
            active: self.active,
            paused: self.paused,
            all_finished: self.all_finished,
            active_seg: self.active_seg,
            seg_count: self.seg_count,
            finished_count: self.finished_set.len(),
            started_count: self.started_set.len(),
            seg_global_range,
            word_global_range,
            stalled: self.active && !self.paused && self.last_error.is_some() == false && self.last_event.elapsed() > Duration::from_secs(35),
            last_error: self.last_error.clone(),
        }
    }
}

struct TtsIvars {
    shared: Arc<Mutex<TtsShared>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "FxRbookNssSpeechDelegate"]
    #[ivars = TtsIvars]
    struct TtsDelegate;

    unsafe impl NSObjectProtocol for TtsDelegate {}

    #[allow(deprecated, non_snake_case)]
    unsafe impl NSSpeechSynthesizerDelegate for TtsDelegate {
        #[unsafe(method(speechSynthesizer:didFinishSpeaking:))]
        fn speechSynthesizer_didFinishSpeaking(&self, sender: &NSSpeechSynthesizer, finished_speaking: bool) {
            let synth_is_speaking = sender.isSpeaking();
            if let Ok(mut g) = self.ivars().shared.lock() {
                let elapsed_ms = g.speaking_started_at.map(|s| s.elapsed().as_millis() as u64).unwrap_or(0);
                if !should_accept_finish_event(g.active, g.paused, g.playing.is_some(), finished_speaking, synth_is_speaking, elapsed_ms) {
                    // 旧段迟到的完成/打断回调：不取走 playing、不写 finished_set，让当前新段继续自然播完
                    return;
                }
                g.last_event = Instant::now();
                if let Some(idx) = g.playing.take() {
                    // 手动暂停在词边界不会触发 didFinish；若 finished_speaking=false 且非手动 stop，说明被中断/出错
                    if finished_speaking || !g.paused {
                        g.finished_set.insert(idx);
                        g.started_set.insert(idx);
                    }
                    if g.finished_set.len() >= g.seg_count && g.seg_count > 0 {
                        g.all_finished = true;
                        g.active = false;
                        g.paused = false;
                        g.next_not_before = None;
                    } else {
                        let delay = g.seg_post_delays.get(idx).copied().unwrap_or(0.08);
                        g.next_not_before = Some(Instant::now() + Duration::from_secs_f64(delay.clamp(0.0, 1.5)));
                    }
                }
            }
        }

        #[unsafe(method(speechSynthesizer:willSpeakWord:ofString:))]
        fn speechSynthesizer_willSpeakWord_ofString(&self, _sender: &NSSpeechSynthesizer, character_range: NSRange, _string: &NSString) {
            if let Ok(mut g) = self.ivars().shared.lock() {
                if !g.active {
                    return;
                }
                g.last_event = Instant::now();
                if let Some(idx) = g.playing {
                    g.active_seg = Some(idx);
                    if let Some(txt) = g.seg_texts.get(idx) {
                        let b0 = utf16_to_byte(txt, character_range.location);
                        let b1 = utf16_to_byte(txt, character_range.location.saturating_add(character_range.length));
                        if b1 >= b0 {
                            g.word_local.insert(idx, b0..b1);
                        }
                    }
                }
            }
        }

        #[unsafe(method(speechSynthesizer:didEncounterErrorAtIndex:ofString:message:))]
        fn speechSynthesizer_didEncounterError(&self, _sender: &NSSpeechSynthesizer, _idx: usize, _string: &NSString, message: &NSString) {
            if let Ok(mut g) = self.ivars().shared.lock() {
                g.last_error = Some(message.to_string());
                g.last_event = Instant::now();
                if let Some(idx) = g.playing.take() {
                    g.finished_set.insert(idx);
                    if g.finished_set.len() >= g.seg_count && g.seg_count > 0 {
                        g.all_finished = true;
                        g.active = false;
                    } else {
                        g.next_not_before = Some(Instant::now());
                    }
                }
            }
        }
    }
);

impl TtsDelegate {
    fn create(shared: Arc<Mutex<TtsShared>>, mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(TtsIvars { shared });
        unsafe { msg_send![super(this), init] }
    }
}

/// 判断 didFinishSpeaking 回调是否属于当前正在播的那一段（纯函数，可在任意线程单测）。
pub fn should_accept_finish_event(
    active: bool,
    paused: bool,
    playing_some: bool,
    finished_speaking: bool,
    synth_is_speaking: bool,
    speaking_elapsed_ms: u64,
) -> bool {
    if !active || paused || !playing_some {
        return false;
    }
    if synth_is_speaking || !finished_speaking {
        return false;
    }
    if speaking_elapsed_ms < 200 {
        return false;
    }
    true
}

pub struct TtsEngine {
    #[allow(deprecated)]
    synth: Retained<NSSpeechSynthesizer>,
    _delegate: Retained<TtsDelegate>,
    shared: Arc<Mutex<TtsShared>>,
    batch: Vec<SpeakItem>,
    default_rate: f32,
    default_pitch_base: f32,
}

#[allow(deprecated)]
impl TtsEngine {
    pub fn new() -> Result<Self, String> {
        let mtm = MainThreadMarker::new().ok_or_else(|| "语音引擎必须在主线程创建".to_string())?;
        let synth = NSSpeechSynthesizer::initWithVoice(NSSpeechSynthesizer::alloc(), None)
            .ok_or_else(|| "无法初始化系统语音合成器".to_string())?;
        let default_rate = synth.rate();
        let default_pitch_base = unsafe {
            synth
                .objectForProperty_error(NSSpeechPitchBaseProperty)
                .ok()
                .and_then(|o| {
                    let p = Retained::as_ptr(&o) as *const NSNumber;
                    p.as_ref().map(|n| n.floatValue())
                })
                .unwrap_or(1.0)
        };
        let default_pitch_base = if default_pitch_base.is_finite() && default_pitch_base > 0.05 {
            default_pitch_base
        } else {
            1.0
        };

        let shared = Arc::new(Mutex::new(TtsShared::default()));
        let delegate = TtsDelegate::create(shared.clone(), mtm);
        let proto_ptr = Retained::as_ptr(&delegate) as *const ProtocolObject<dyn NSSpeechSynthesizerDelegate>;
        synth.setDelegate(Some(unsafe { &*proto_ptr }));

        Ok(Self {
            synth,
            _delegate: delegate,
            shared,
            batch: Vec::new(),
            default_rate: if default_rate > 40.0 { default_rate } else { 180.0 },
            default_pitch_base,
        })
    }

    pub fn snapshot(&self) -> TtsSnapshot {
        self.shared.lock().map(|g| g.snapshot()).unwrap_or_default()
    }

    /// 朗读一组页面片段（batch 按顺序串行播放，每段可用不同角色声线）。
    pub fn speak(&mut self, items: Vec<SpeakItem>) -> Result<(), String> {
        if items.is_empty() {
            return Err("当前页没有可朗读的内容（可能是纯图片页）".to_string());
        }
        let mtm = MainThreadMarker::new().ok_or("需在主线程调用")?;
        unsafe { self.stop_on_main(mtm) };

        {
            let mut g = self.shared.lock().map_err(|_| "语音状态锁异常")?;
            *g = TtsShared::default();
            g.seg_count = items.len();
            g.seg_global_ranges = items.iter().map(|i| (i.global_start, i.global_end)).collect();
            g.seg_texts = items.iter().map(|i| i.text.clone()).collect();
            g.seg_post_delays = items.iter().map(|i| i.post_delay).collect();
            g.active = true;
            g.last_event = Instant::now();
        }
        self.batch = items;
        // 立即启动第一段
        self.try_start_next_segment();
        Ok(())
    }

    pub fn pause(&mut self) {
        {
            if let Ok(mut g) = self.shared.lock() {
                if !g.active || g.paused {
                    return;
                }
                g.paused = true;
            }
        }
        let playing = self.shared.lock().ok().and_then(|g| g.playing).is_some();
        if playing {
            self.synth.pauseSpeakingAtBoundary(NSSpeechBoundary::ImmediateBoundary);
        }
    }

    pub fn resume(&mut self) {
        let in_flight = {
            if let Ok(mut g) = self.shared.lock() {
                if !g.active || !g.paused {
                    return;
                }
                g.paused = false;
                g.last_event = Instant::now();
                g.playing.is_some()
            } else {
                false
            }
        };
        if in_flight {
            self.synth.continueSpeaking();
        }
        // 非段中暂停（段间等待）由下一轮 poll 自动推进
    }

    pub fn stop(&mut self) {
        if let Some(mtm) = MainThreadMarker::new() {
            unsafe { self.stop_on_main(mtm) };
        }
    }

    unsafe fn stop_on_main(&mut self, _mtm: MainThreadMarker) {
        // 先置 active=false，避免 stopSpeaking 同步触发 didFinishSpeaking(false) 时误推进下一段
        if let Ok(mut g) = self.shared.lock() {
            g.active = false;
            g.paused = false;
        }
        self.synth.stopSpeaking();
        self.batch.clear();
        if let Ok(mut g) = self.shared.lock() {
            *g = TtsShared::default();
        }
    }

    fn try_start_next_segment(&mut self) {
        // 每次最多尝试启动一段（去掉同步 loop，杜绝启动 false 时一口气把整页标完成的级联 bug）
        let next_idx = {
            let mut g = match self.shared.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            if !g.active || g.paused || g.playing.is_some() {
                return;
            }
            if let Some(t) = g.next_not_before {
                if Instant::now() < t {
                    return;
                }
            }
            if g.next_batch_idx >= self.batch.len() {
                g.all_finished = true;
                g.active = false;
                g.paused = false;
                return;
            }
            g.next_batch_idx
        };

        // 底层合成器还没停干净（stopSpeaking 异步停止中）：等 60ms 再试，绝不在还在发声时抢跑 startSpeakingString
        if self.synth.isSpeaking() {
            if let Ok(mut g) = self.shared.lock() {
                g.next_not_before = Some(Instant::now() + Duration::from_millis(60));
            }
            return;
        }

        let (idx, item) = {
            let mut g = match self.shared.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            if !g.active || g.paused || g.playing.is_some() || g.next_batch_idx >= self.batch.len() {
                return;
            }
            g.active_seg = Some(next_idx);
            g.playing = Some(next_idx);
            (next_idx, self.batch[next_idx].clone())
        };

        let mut voice_set = false;
        if let Some(vid) = &item.voice_id {
            if !vid.is_empty() {
                let vname = NSSpeechSynthesizerVoiceName::from_str(vid);
                voice_set = self.synth.setVoice(Some(&vname));
            }
        }
        if !voice_set {
            let def = NSSpeechSynthesizer::defaultVoice();
            let _: bool = self.synth.setVoice(Some(&def));
        }
        let wpm = (self.default_rate * item.rate.clamp(0.45, 2.6)).clamp(70.0, 520.0);
        self.synth.setRate(wpm);
        self.synth.setVolume(item.volume.clamp(0.0, 1.0));
        let target_pitch = (self.default_pitch_base * item.pitch).clamp(10.0, 120.0);
        let num = NSNumber::numberWithFloat(target_pitch);
        let _: Result<(), _> = unsafe {
            self.synth.setObject_forProperty_error(
                Some(&*(Retained::as_ptr(&num) as *const AnyObject)),
                NSSpeechPitchBaseProperty,
            )
        };

        let ns_text = NSString::from_str(&item.text);
        let ok = self.synth.startSpeakingString(&ns_text);
        if ok {
            if let Ok(mut g) = self.shared.lock() {
                g.next_batch_idx += 1;
                g.start_fail_count = 0;
                g.started_set.insert(idx);
                g.speaking_started_at = Some(Instant::now());
                g.last_event = Instant::now();
                g.next_not_before = None;
            }
        } else {
            // 启动返回 false：回滚 playing，绝不标完成不前进游标，退避后重试同一段；连续失败过多如实报错
            if let Ok(mut g) = self.shared.lock() {
                g.playing = None;
                g.start_fail_count = g.start_fail_count.saturating_add(1);
                if g.start_fail_count >= 40 {
                    g.last_error = Some("系统语音多次启动失败，请在伴读面板换一个声线或切换在线自然声".to_string());
                    g.active = false;
                    return;
                }
                let backoff_ms = (80 + (g.start_fail_count as u64) * 20).min(400);
                g.next_not_before = Some(Instant::now() + Duration::from_millis(backoff_ms));
            }
        }
    }

    /// 主线程每帧（或定时 40ms）调用：推进段间队列并做停滞看门狗保护。
    pub fn poll(&mut self) {
        if MainThreadMarker::new().is_none() {
            return;
        }

        // 看门狗：若 playing 中有段但引擎已静默超过 4 秒（既无词回调也未结束回调），自动跳过该段防卡死
        let need_recover = {
            if let Ok(mut g) = self.shared.lock() {
                if g.active && !g.paused && g.playing.is_some() {
                    let silent_long = !self.synth.isSpeaking() && g.last_event.elapsed() > Duration::from_millis(1600);
                    if silent_long {
                        if let Some(idx) = g.playing.take() {
                            g.finished_set.insert(idx);
                            g.next_not_before = Some(Instant::now());
                            if g.finished_set.len() >= g.seg_count && g.seg_count > 0 {
                                g.all_finished = true;
                                g.active = false;
                            }
                        }
                    }
                }
                false
            } else {
                false
            }
        };
        let _ = need_recover;
        self.try_start_next_segment();
    }
}

impl Drop for TtsEngine {
    fn drop(&mut self) {
        self.stop();
    }
}

#[allow(deprecated)]
pub fn available_voices() -> Vec<VoiceInfo> {
    let mut out = Vec::new();
    let arr = NSSpeechSynthesizer::availableVoices();
    for i in 0..arr.count() {
        let vname: Retained<NSSpeechSynthesizerVoiceName> = arr.objectAtIndex(i);
        let id = vname.to_string();
        let attrs: Retained<NSDictionary<objc2_app_kit::NSVoiceAttributeKey, AnyObject>> =
            NSSpeechSynthesizer::attributesForVoice(&vname);

        let read_str = |key: &objc2_app_kit::NSVoiceAttributeKey| -> String {
            unsafe {
                let obj: Option<Retained<NSString>> = msg_send![&*attrs, objectForKey: key];
                obj.map(|ns| ns.to_string()).unwrap_or_default()
            }
        };
        let raw_name = unsafe { read_str(NSVoiceName) };
        let lang_raw = unsafe { read_str(NSVoiceLocaleIdentifier) }.replace('_', "-");
        if id.is_empty() {
            continue;
        }
        let name = if raw_name.is_empty() {
            id.rsplit('.').next().unwrap_or(&id).to_string()
        } else {
            clean_voice_display_name(&raw_name, &id)
        };
        let quality = if id.contains("compact") || id.contains("eloquence") { 1 } else { 2 };
        out.push(VoiceInfo { id, name, language: lang_raw, quality });
    }
    out
}

fn clean_voice_display_name(raw: &str, id: &str) -> String {
    let base = raw.split(" (").next().unwrap_or(raw).trim().to_string();
    if !base.is_empty() {
        return base;
    }
    id.rsplit('.').next().unwrap_or(id).to_string()
}

const NOVELTY_NAMES: &[&str] = &[
    "Albert", "Bad News", "Bahh", "Bells", "Boing", "Bubbles", "Cellos", "Wobble", "Jester", "Junior",
    "Organ", "Superstar", "Zarvox", "Trinoids", "Whisper", "Deranged", "Hysterical", "Pipe Organ",
    "Eddy", "Flo", "Grandma", "Grandpa", "Rocko", "Reed", "Sandy",
];

pub fn is_novelty_voice(v: &VoiceInfo) -> bool {
    let lower_name = v.name.to_ascii_lowercase();
    NOVELTY_NAMES.iter().any(|n| lower_name == n.to_ascii_lowercase())
}

pub fn curated_voices_from_list(lang_prefix: &str, all: &[VoiceInfo]) -> Vec<VoiceInfo> {
    let pref = lang_prefix.to_ascii_lowercase();
    let mut pool: Vec<VoiceInfo> = all
        .iter()
        .filter(|v| {
            let lang_l = v.language.to_ascii_lowercase().replace('_', "-");
            lang_l.starts_with(&pref) && !is_novelty_voice(v)
        })
        .cloned()
        .collect();
    pool.sort_by(|a, b| b.quality.cmp(&a.quality).then(a.name.cmp(&b.name)));
    let mut seen = HashSet::new();
    pool.retain(|v| seen.insert(v.name.to_ascii_lowercase()));
    if pool.is_empty() && lang_prefix != "en" {
        return curated_voices_from_list("en", all);
    }
    pool
}

fn voice_lang_tag(lang: &str) -> &'static str {
    if lang.starts_with("zh") {
        "zh-CN"
    } else if lang.starts_with("ja") {
        "ja-JP"
    } else if lang.starts_with("ko") {
        "ko-KR"
    } else if lang.starts_with("fr") {
        "fr-FR"
    } else {
        "en-US"
    }
}

fn preferred_lang_prefix(book_lang: &str) -> &'static str {
    if book_lang.starts_with("zh") {
        "zh"
    } else if book_lang.starts_with("ja") {
        "ja"
    } else if book_lang.starts_with("ko") {
        "ko"
    } else {
        "en"
    }
}

fn pick_narrator_voice(pool: &[VoiceInfo], prefix: &str) -> Option<VoiceInfo> {
    if pool.is_empty() {
        return None;
    }
    let prefer_names: &[&str] = if prefix == "zh" {
        &["婷婷", "Tingting", "美佳", "Meijia", "思琪"]
    } else {
        &["Samantha", "Daniel", "Alex", "Karen", "Serena"]
    };
    for want in prefer_names {
        if let Some(v) = pool.iter().find(|v| v.name.eq_ignore_ascii_case(want)) {
            return Some(v.clone());
        }
    }
    let loc = voice_lang_tag(if prefix == "zh" { "zh-CN" } else { "en-US" });
    pool.iter()
        .find(|v| v.language.eq_ignore_ascii_case(loc))
        .cloned()
        .or_else(|| pool.first().cloned())
}

pub fn auto_role_configs(speakers: &[String], book_lang: &str) -> Vec<RoleConfig> {
    let all = available_voices();
    auto_role_configs_from_voices(speakers, book_lang, &all)
}

pub fn auto_role_configs_from_voices(speakers: &[String], book_lang: &str, all: &[VoiceInfo]) -> Vec<RoleConfig> {
    let prefix = preferred_lang_prefix(book_lang);
    let pool = curated_voices_from_list(prefix, all);
    let loc_tag = voice_lang_tag(book_lang);

    let mut ordered: Vec<String> = vec![NARRATOR.to_string()];
    for s in speakers {
        if s != NARRATOR && !ordered.contains(s) {
            ordered.push(s.clone());
        }
    }

    let narrator_voice = pick_narrator_voice(&pool, prefix);
    let (nar_id, nar_label) = narrator_voice
        .as_ref()
        .map(|v| (v.id.clone(), format!("{} · {}", v.name, v.language)))
        .unwrap_or_else(|| (String::new(), loc_tag.to_string()));

    let mut out = vec![RoleConfig::narrator(nar_id, nar_label)];
    let non_nar_pool: Vec<&VoiceInfo> = pool
        .iter()
        .filter(|v| narrator_voice.as_ref().map(|nv| nv.id.as_str()) != Some(v.id.as_str()))
        .collect();

    let persona_pitch = [1.08, 0.88, 1.16, 0.94, 1.22, 0.82];
    let persona_rate = [0.0, -0.04, 0.05, -0.02, 0.08, -0.06];

    for (i, name) in ordered.iter().enumerate().skip(1) {
        let idx0 = i - 1;
        let chosen: Option<VoiceInfo> = if non_nar_pool.is_empty() {
            pool.get(idx0 % pool.len().max(1)).cloned()
        } else {
            non_nar_pool.get(idx0 % non_nar_pool.len()).map(|v| (*v).clone())
        };
        let (vid, vlabel) = chosen
            .as_ref()
            .map(|v| (v.id.clone(), format!("{} · {}", v.name, v.language)))
            .unwrap_or_else(|| (String::new(), loc_tag.to_string()));
        let cycle = if non_nar_pool.is_empty() {
            idx0 / pool.len().max(1)
        } else {
            idx0 / non_nar_pool.len()
        };
        let cycle_pitch_shift = [0.0f32, -0.08, 0.08][cycle % 3];

        out.push(RoleConfig {
            speaker: name.clone(),
            voice_id: vid,
            voice_label: vlabel,
            pitch: (persona_pitch[idx0 % persona_pitch.len()] + cycle_pitch_shift).clamp(0.7, 1.35),
            rate_delta: persona_rate[idx0 % persona_rate.len()],
            color_index: i % crate::model::ROLE_COLORS.len(),
        });
    }
    out
}

pub fn voice_language_for(voice_id: &str, fallback_book_lang: &str) -> String {
    if !voice_id.is_empty() {
        for v in available_voices() {
            if v.id == voice_id {
                return v.language;
            }
        }
    }
    voice_lang_tag(fallback_book_lang).to_string()
}

pub fn text_lang_code(l: TextLang) -> &'static str {
    match l {
        TextLang::Zh => "zh-CN",
        TextLang::En => "en-US",
        TextLang::Ja => "ja-JP",
        TextLang::Ko => "ko-KR",
        TextLang::Unknown => "zh-CN",
    }
}

pub fn pump_main_runloop(seconds: f64) {
    let rl = NSRunLoop::mainRunLoop();
    let deadline = Instant::now() + Duration::from_secs_f64(seconds);
    while Instant::now() < deadline {
        let d = NSDate::dateWithTimeIntervalSinceNow(0.04);
        unsafe {
            rl.runMode_beforeDate(NSDefaultRunLoopMode, &d);
        }
        std::thread::sleep(Duration::from_millis(8));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_voice(name: &str, lang: &str, q: i64) -> VoiceInfo {
        VoiceInfo { id: format!("test.{name}.{lang}"), name: name.to_string(), language: lang.to_string(), quality: q }
    }

    #[test]
    fn novelty_voices_excluded_and_deduped() {
        let all = vec![
            fake_voice("Eddy", "zh_CN", 1),
            fake_voice("婷婷", "zh-CN", 1),
            fake_voice("美佳", "zh-TW", 1),
            fake_voice("Bad News", "en_US", 1),
        ];
        let pool = curated_voices_from_list("zh", &all);
        assert_eq!(pool.len(), 2);
        assert!(pool.iter().all(|v| v.name != "Eddy"));
    }

    #[test]
    fn auto_cast_distinct_roles_and_fallback_when_pool_small() {
        let roles: Vec<String> = [NARRATOR, "林晚", "陈默", "苏离", "老王", "小孩", "路人"].iter().map(|s| s.to_string()).collect();
        let all = vec![
            fake_voice("婷婷", "zh-CN", 1),
            fake_voice("美佳", "zh-TW", 1),
            fake_voice("思琪", "zh-CN", 2),
        ];
        let cfg = auto_role_configs_from_voices(&roles, "zh-CN", &all);
        assert_eq!(cfg.len(), 7);
        assert_eq!(cfg[0].speaker, NARRATOR);
        let mut keys = HashSet::new();
        for c in &cfg {
            keys.insert((c.voice_id.clone(), (c.pitch * 100.0) as i32));
        }
        assert_eq!(keys.len(), 7);
        assert!(cfg.iter().all(|c| c.pitch >= 0.7 && c.pitch <= 1.35));
    }
}


#[cfg(test)]
mod tts_race_gate_tests {
    use super::should_accept_finish_event;

    #[test]
    fn stale_finish_callback_while_new_speech_playing_is_ignored() {
        assert!(!should_accept_finish_event(true, false, true, true, true, 30));
        assert!(!should_accept_finish_event(true, false, true, false, true, 30));
    }

    #[test]
    fn external_interrupt_and_early_start_finish_not_marked_done() {
        assert!(!should_accept_finish_event(true, false, true, false, false, 3000));
        assert!(!should_accept_finish_event(true, false, true, true, false, 120));
        assert!(!should_accept_finish_event(true, true, true, true, false, 3000));
        assert!(!should_accept_finish_event(false, false, false, true, false, 3000));
    }

    #[test]
    fn genuine_natural_finish_is_accepted() {
        assert!(should_accept_finish_event(true, false, true, true, false, 2400));
    }
}

//! Edge 在线神经网络 TTS 引擎（纯 Rust 实现）：
//! - 后台工作线程持有持久 WebSocket（tungstenite + rustls），按 v2 Sec-MS-GEC 令牌鉴权；
//! - 逐段串行预合成（当前句播放时后台已合成后续句），MP3 + 逐词时间戳落盘缓存，二次播放零网络秒开；
//! - 主线程用原生 AVAudioPlayer 播放 MP3，按 currentTime 与词边界精确映射正文逐词高亮；
//! - 与系统 TtsEngine 接口形状一致，共用 TtsSnapshot，由 ReaderApp 负责异常时的系统语音自动回退。

use std::collections::{HashMap, HashSet};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crossbeam_channel::{Receiver, Sender, unbounded};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{msg_send};
use objc2_foundation::{NSURL, NSString};
use serde::{Deserialize, Serialize};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

use crate::edge_drm::generate_sec_ms_gec_with_skew;
use crate::tts::{SpeakItem, TtsSnapshot};

#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {}

const EDGE_WS_BASE: &str = "wss://speech.platform.bing.com/consumer/speech/synthesize/readaloud/edge/v1";
const SEC_MS_GEC_VERSION: &str = "2-143.0.3650.75";
const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36 Edg/143.0.0.0";

// ---------------- AVAudioPlayer 原生包装 ----------------

struct Mp3Player(Retained<AnyObject>);

impl Mp3Player {
    fn new(path: &Path, volume: f32) -> Option<Self> {
        unsafe {
            let cls = AnyClass::get(c"AVAudioPlayer")?;
            let obj: *mut AnyObject = msg_send![cls, alloc];
            let pstr = NSString::from_str(&path.to_string_lossy());
            let url = NSURL::fileURLWithPath(&pstr);
            let mut err: *mut AnyObject = std::ptr::null_mut();
            let init_obj: *mut AnyObject = msg_send![obj, initWithContentsOfURL: &*url, error: &mut err];
            if init_obj.is_null() {
                return None;
            }
            let ret = Retained::retain(init_obj)?;
            let _: bool = msg_send![&*ret, prepareToPlay];
            let vol: f32 = volume.clamp(0.0, 1.0);
            let _: () = msg_send![&*ret, setVolume: vol];
            Some(Self(ret))
        }
    }

    fn play(&self) -> bool {
        unsafe { msg_send![&*self.0, play] }
    }
    fn pause(&self) {
        unsafe { let _: () = msg_send![&*self.0, pause]; }
    }
    fn stop(&self) {
        unsafe { let _: () = msg_send![&*self.0, stop]; }
    }
    fn is_playing(&self) -> bool {
        unsafe { msg_send![&*self.0, isPlaying] }
    }
    fn current_time(&self) -> f64 {
        unsafe { msg_send![&*self.0, currentTime] }
    }
    fn duration(&self) -> f64 {
        unsafe { msg_send![&*self.0, duration] }
    }
}

// ---------------- 后台合成任务与事件 ----------------

#[derive(Debug, Clone)]
struct WorkerSeg {
    text: String,
    voice_id: String,
    rate_pct: i32,
    pitch_hz: i32,
}

enum EdgeCmd {
    Speak { batch_id: u64, items: Vec<WorkerSeg>, cache_dir: PathBuf },
    Cancel,
}

enum EdgeEvent {
    Ready { batch_id: u64, index: usize, mp3_path: PathBuf, words: Vec<RawWord> },
    Failed { batch_id: u64, message: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RawWord {
    offset_ticks: u64,
    duration_ticks: u64,
    text: String,
}

#[derive(Debug, Clone)]
struct LocalWord {
    start_sec: f64,
    end_sec: f64,
    b0: usize,
    b1: usize,
}

struct ReadyAudio {
    mp3_path: PathBuf,
    words: Vec<LocalWord>,
    last_word_end: f64,
}

fn now_unix() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// 与 Edge 服务端对齐的 UTC 时间字符串（如 "Wed Dec 31 2026 00:00:00 GMT+0000 (Coordinated Universal Time)"）。
fn edge_timestamp_str(unix_secs: f64) -> String {
    let days_total = unix_secs.div_euclid(86400.0) as i64;
    let secs_of_day = unix_secs.rem_euclid(86400.0);
    let hour = (secs_of_day / 3600.0) as u32;
    let minute = ((secs_of_day % 3600.0) / 60.0) as u32;
    let second = (secs_of_day % 60.0) as u32;

    // Howard Hinnant civil_from_days
    let z = days_total + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = if month <= 2 { y + 1 } else { y };

    const WEEKDAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let wd = WEEKDAYS[days_total.rem_euclid(7) as usize];
    let mo = MONTHS[(month.saturating_sub(1).min(11)) as usize];
    format!("{wd} {mo} {day:02} {year:04} {hour:02}:{minute:02}:{second:02} GMT+0000 (Coordinated Universal Time)")
}

fn parse_http_date_unix(s: &str) -> Option<f64> {
    // RFC2616: "Wed, 30 Dec 2026 23:48:13 GMT"
    let parts: Vec<&str> = s.trim().split_whitespace().collect();
    if parts.len() < 5 {
        return None;
    }
    let day: i64 = parts[1].parse().ok()?;
    let month: i64 = match parts[2] {
        "Jan" => 1, "Feb" => 2, "Mar" => 3, "Apr" => 4, "May" => 5, "Jun" => 6,
        "Jul" => 7, "Aug" => 8, "Sep" => 9, "Oct" => 10, "Nov" => 11, "Dec" => 12,
        _ => return None,
    };
    let year: i64 = parts[3].parse().ok()?;
    let hms: Vec<u32> = parts[4].split(':').filter_map(|v| v.parse().ok()).collect();
    if hms.len() < 3 {
        return None;
    }
    // days_from_civil
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m_prime = if month > 2 { month - 3 } else { month + 9 } as u64;
    let doy = (153 * m_prime + 2) / 5 + day as u64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe as i64 - 719_468;
    let secs = days * 86_400 + (hms[0] as i64) * 3600 + (hms[1] as i64) * 60 + hms[2] as i64;
    Some(secs as f64)
}

fn random_hex16() -> String {
    let k = tungstenite::handshake::client::generate_key();
    // generate_key 返回 base64，仅取字符过滤出 hex 不够随机；直接用时间纳秒 + pid + 计数器哈希填充 32 hex
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let c = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0);
    let mix = nanos ^ (std::process::id() as u64).wrapping_mul(0x9E3779B97F4A7C15) ^ c.wrapping_mul(0xBF58476D1CE4E5B9) ^ (k.bytes().fold(0u64, |a, b| a.wrapping_mul(31).wrapping_add(b as u64)));
    let a = mix.rotate_left(17) ^ 0xA5A5A5A5A5A5A5A5;
    let b = nanos.wrapping_mul(0x517CC1B727220A95) ^ c.rotate_left(33);
    format!("{a:016X}{b:016X}")
}

fn xml_escape_ssml(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn build_ssml(voice_id: &str, text: &str, rate_pct: i32, pitch_hz: i32) -> String {
    format!(
        "<speak version='1.0' xmlns='http://www.w3.org/2001/10/synthesis' xml:lang='en-US'><voice name='{voice_id}'><prosody pitch='{pitch_hz:+}Hz' rate='{rate_pct:+}%' volume='+0%'>{}</prosody></voice></speak>",
        xml_escape_ssml(text)
    )
}

fn set_tcp_read_timeout(ws: &mut WebSocket<MaybeTlsStream<TcpStream>>, dur: Option<Duration>) {
    match ws.get_mut() {
        MaybeTlsStream::Plain(tcp) => {
            let _ = tcp.set_read_timeout(dur);
        }
        MaybeTlsStream::Rustls(stream) => {
            let _ = stream.sock.set_read_timeout(dur);
        }
        _ => {}
    }
}

struct EdgeWorker {
    ws: Option<WebSocket<MaybeTlsStream<TcpStream>>>,
    clock_skew: f64,
}

impl EdgeWorker {
    fn new() -> Self {
        Self { ws: None, clock_skew: 0.0 }
    }

    fn connect_once(&mut self) -> Result<WebSocket<MaybeTlsStream<TcpStream>>, String> {
        let token = generate_sec_ms_gec_with_skew(now_unix(), self.clock_skew);
        let conn_id = random_hex16();
        let url = format!(
            "{EDGE_WS_BASE}?TrustedClientToken={}&ConnectionId={}&Sec-MS-GEC={}&Sec-MS-GEC-Version={}",
            crate::edge_drm::trusted_client_token(),
            conn_id,
            token,
            SEC_MS_GEC_VERSION
        );
        let muid = random_hex16();
        let req = tungstenite::http::Request::builder()
            .method("GET")
            .uri(url)
            .header("Host", "speech.platform.bing.com")
            .header("Connection", "Upgrade")
            .header("Upgrade", "websocket")
            .header("Sec-WebSocket-Version", "13")
            .header("Sec-WebSocket-Key", tungstenite::handshake::client::generate_key())
            .header("Origin", "chrome-extension://jdiccldimpdaibmpdkjnbmckianbfold")
            .header("User-Agent", USER_AGENT)
            .header("Pragma", "no-cache")
            .header("Cache-Control", "no-cache")
            .header("Accept-Language", "en-US,en;q=0.9")
            .header("Cookie", format!("muid={muid};"))
            .body(())
            .map_err(|e| format!("构建语音请求失败：{e}"))?;

        match tungstenite::connect(req) {
            Ok((mut ws, _resp)) => {
                set_tcp_read_timeout(&mut ws, Some(Duration::from_millis(250)));
                let cfg_body = "{\"context\":{\"synthesis\":{\"audio\":{\"metadataoptions\":{\"sentenceBoundaryEnabled\":\"false\",\"wordBoundaryEnabled\":\"true\"},\"outputFormat\":\"audio-24khz-48kbitrate-mono-mp3\"}}}}";
                let ts = edge_timestamp_str(now_unix() + self.clock_skew);
                let msg = format!("X-Timestamp:{ts}\r\nContent-Type:application/json; charset=utf-8\r\nPath:speech.config\r\n\r\n{cfg_body}");
                ws.send(Message::Text(msg)).map_err(|e| format!("发送语音配置失败：{e}"))?;
                Ok(ws)
            }
            Err(tungstenite::Error::Http(resp)) => {
                let status = resp.status().as_u16();
                if let Some(dv) = resp.headers().get("Date") {
                    if let Ok(ds) = dv.to_str() {
                        if let Some(server_ts) = parse_http_date_unix(ds) {
                            self.clock_skew = server_ts - now_unix();
                        }
                    }
                }
                Err(format!("在线语音握手被拒绝（HTTP {status}）"))
            }
            Err(e) => Err(format!("在线语音连接失败：{e}")),
        }
    }

    fn ensure_ws(&mut self) -> Result<(), String> {
        if self.ws.is_some() {
            return Ok(());
        }
        match self.connect_once() {
            Ok(ws) => {
                self.ws = Some(ws);
                Ok(())
            }
            Err(first_err) => {
                // 时钟偏移已在 connect_once 内部修正，立刻重试一次
                match self.connect_once() {
                    Ok(ws) => {
                        self.ws = Some(ws);
                        Ok(())
                    }
                    Err(_) => Err(first_err),
                }
            }
        }
    }

    fn synthesize_one(&mut self, seg: &WorkerSeg, batch_id: u64, shared_gen: &Arc<AtomicU64>, cache_dir: &Path) -> Result<(PathBuf, Vec<RawWord>), String> {
        let key = format!("{}|{}|{}|{}", seg.voice_id, seg.rate_pct, seg.pitch_hz, seg.text);
        let hash = crate::persist::fnv1a_hex(&key);
        let _ = std::fs::create_dir_all(cache_dir);
        let mp3_path = cache_dir.join(format!("{hash}.mp3"));
        let meta_path = cache_dir.join(format!("{hash}.json"));

        // 磁盘缓存命中（MP3 + 词边界）-> 零网络秒回
        if mp3_path.exists() && meta_path.exists() {
            if let (Ok(bytes), Ok(meta_bytes)) = (std::fs::read(&mp3_path), std::fs::read(&meta_path)) {
                if bytes.len() > 200 {
                    if let Ok(words) = serde_json::from_slice::<Vec<RawWord>>(&meta_bytes) {
                        if !words.is_empty() {
                            return Ok((mp3_path, words));
                        }
                    }
                }
            }
        }

        self.ensure_ws()?;
        let ssml = build_ssml(&seg.voice_id, &seg.text, seg.rate_pct, seg.pitch_hz);
        let req_id = random_hex16().to_lowercase();
        let ts = edge_timestamp_str(now_unix() + self.clock_skew);
        let payload = format!("X-RequestId:{req_id}\r\nContent-Type:application/ssml+xml\r\nX-Timestamp:{ts}\r\nPath:ssml\r\n\r\n{ssml}");
        if let Some(ws) = self.ws.as_mut() {
            if let Err(e) = ws.send(Message::Text(payload)) {
                self.ws = None;
                return Err(format!("发送朗读文本失败：{e}"));
            }
        }

        let mut mp3: Vec<u8> = Vec::new();
        let mut words: Vec<RawWord> = Vec::new();
        let start = Instant::now();
        let mut turn_end = false;

        while !turn_end && start.elapsed() < Duration::from_secs(25) {
            if shared_gen.load(Ordering::Relaxed) != batch_id {
                return Err("已取消".to_string());
            }
            let read_res = match self.ws.as_mut() {
                Some(ws) => ws.read(),
                None => return Err("语音连接未建立".to_string()),
            };
            match read_res {
                Ok(Message::Text(txt)) => {
                    let (head, body) = txt.split_once("\r\n\r\n").unwrap_or(("", txt.as_str()));
                    if !header_req_matches(head, &req_id) {
                        continue;
                    }
                    if head.contains("Path:audio.metadata") {
                        if let Ok(val) = serde_json::from_str::<serde_json::Value>(body.trim()) {
                            if let Some(arr) = val.get("Metadata").and_then(|m| m.as_array()) {
                                for m in arr {
                                    let mtype = m.get("Type").and_then(|t| t.as_str()).unwrap_or("");
                                    if mtype == "WordBoundary" {
                                        if let Some(d) = m.get("Data") {
                                            let off = d.get("Offset").and_then(|v| v.as_u64()).unwrap_or(0);
                                            let dur = d.get("Duration").and_then(|v| v.as_u64()).unwrap_or(0);
                                            let wtxt = d.get("text").and_then(|t| t.get("Text")).and_then(|t| t.as_str()).unwrap_or("");
                                            if !wtxt.is_empty() {
                                                words.push(RawWord { offset_ticks: off, duration_ticks: dur, text: wtxt.to_string() });
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    } else if head.contains("Path:turn.end") {
                        turn_end = true;
                    }
                }
                Ok(Message::Binary(bin)) => {
                    if bin.len() >= 2 {
                        let hlen = u16::from_be_bytes([bin[0], bin[1]]) as usize;
                        if bin.len() >= 2 + hlen {
                            let headers = String::from_utf8_lossy(&bin[2..2 + hlen]);
                            if !header_req_matches(&headers, &req_id) {
                                continue;
                            }
                            if headers.contains("Path:audio") {
                                mp3.extend_from_slice(&bin[2 + hlen..]);
                            }
                        }
                    }
                }
                Ok(Message::Ping(_)) => {
                    if let Some(ws) = self.ws.as_mut() {
                        let _ = ws.flush();
                    }
                }
                Ok(Message::Close(_)) => {
                    self.ws = None;
                    return Err("在线语音服务关闭了连接".to_string());
                }
                Ok(_) => {}
                Err(tungstenite::Error::Io(ref io_err))
                    if io_err.kind() == std::io::ErrorKind::WouldBlock || io_err.kind() == std::io::ErrorKind::TimedOut =>
                {
                    // 读超时用于周期检查取消标志，继续等待
                    if let Some(ws) = self.ws.as_mut() {
                        let _ = ws.flush();
                    }
                }
                Err(e) => {
                    self.ws = None;
                    return Err(format!("在线语音接收异常：{e}"));
                }
            }
        }

        if !turn_end {
            self.ws = None;
            return Err("在线语音合成超时".to_string());
        }
        if mp3.len() < 200 {
            return Err("在线语音未返回有效音频".to_string());
        }

        let _ = std::fs::write(&mp3_path, &mp3);
        if let Ok(js) = serde_json::to_vec(&words) {
            let _ = std::fs::write(&meta_path, js);
        }
        Ok((mp3_path, words))
    }
}

/// 校验服务端帧头里的 X-RequestId 是否属于当前请求（缺失时兼容放行，不匹配则拦截防串包）
fn header_req_matches(headers: &str, req_id: &str) -> bool {
    let lower = headers.to_ascii_lowercase();
    let want = req_id.to_ascii_lowercase();
    for line in lower.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("x-requestid:") {
            return rest.trim() == want;
        }
    }
    true
}

fn run_worker(cmd_rx: Receiver<EdgeCmd>, ev_tx: Sender<EdgeEvent>, shared_gen: Arc<AtomicU64>) {
    let mut worker = EdgeWorker::new();
    while let Ok(cmd) = cmd_rx.recv() {
        match cmd {
            EdgeCmd::Cancel => {
                // 打断时直接丢弃当前 WebSocket：TCP 关闭即可确保残留的旧音频帧和 turn.end 不流入下一轮
                worker.ws = None;
            }
            EdgeCmd::Speak { batch_id, items, cache_dir } => {
                // 开启全新朗读批次前重建干净连接，防止上一批取消后残留在 socket 缓冲里的帧串包
                worker.ws = None;
                for (idx, seg) in items.iter().enumerate() {
                    if shared_gen.load(Ordering::Relaxed) != batch_id {
                        break;
                    }
                    match worker.synthesize_one(seg, batch_id, &shared_gen, &cache_dir) {
                        Ok((path, words)) => {
                            if shared_gen.load(Ordering::Relaxed) != batch_id {
                                break;
                            }
                            if ev_tx.send(EdgeEvent::Ready { batch_id, index: idx, mp3_path: path, words }).is_err() {
                                return;
                            }
                        }
                        Err(e) => {
                            if e == "已取消" || shared_gen.load(Ordering::Relaxed) != batch_id {
                                break;
                            }
                            let _ = ev_tx.send(EdgeEvent::Failed { batch_id, message: e });
                            break;
                        }
                    }
                }
            }
        }
    }
}

/// 将服务端词文本按顺序映射回段文本的 UTF-8 字节区间（忽略服务端省略的标点空白差异）。
fn map_words_to_bytes(seg_text: &str, raw_words: &[RawWord]) -> Vec<LocalWord> {
    let mut cursor = 0usize;
    let mut out = Vec::with_capacity(raw_words.len());
    for w in raw_words {
        let word = w.text.trim();
        let start_sec = w.offset_ticks as f64 / 10_000_000.0;
        let dur_sec = w.duration_ticks as f64 / 10_000_000.0;
        if word.is_empty() {
            continue;
        }
        if cursor <= seg_text.len() {
            if let Some(pos) = seg_text[cursor..].find(word) {
                let b0 = cursor + pos;
                let b1 = b0 + word.len();
                cursor = b1;
                out.push(LocalWord { start_sec, end_sec: start_sec + dur_sec.max(0.02), b0, b1 });
                continue;
            }
            // 英文大小写差异兜底
            let lower_seg = seg_text[cursor..].to_lowercase();
            if let Some(pos) = lower_seg.find(&word.to_lowercase()) {
                let mut b0 = cursor + pos;
                let mut b1 = (b0 + word.len()).min(seg_text.len());
                while b0 > 0 && !seg_text.is_char_boundary(b0) { b0 -= 1; }
                while b1 < seg_text.len() && !seg_text.is_char_boundary(b1) { b1 += 1; }
                cursor = b1;
                out.push(LocalWord { start_sec, end_sec: start_sec + dur_sec.max(0.02), b0, b1 });
            }
        }
    }
    // 兜底：服务端把数字/缩写归一化（如 1 -> One）导致字面匹配失败时，按真实词时间戳映射到段落字符边界，保证跟读高亮不丢失
    if out.is_empty() && !raw_words.is_empty() && !seg_text.trim().is_empty() {
        let char_starts: Vec<usize> = seg_text.char_indices().map(|(i, _)| i).chain(std::iter::once(seg_text.len())).collect();
        let n_chars = char_starts.len() - 1;
        let total_ticks: u64 = raw_words.iter().map(|w| (w.duration_ticks as u64).max(1)).sum::<u64>().max(1);
        let mut cum_ticks: u64 = 0;
        let mut valid_words: Vec<&RawWord> = raw_words.iter().collect();
        valid_words.sort_by_key(|w| w.offset_ticks);
        for w in valid_words {
            let start_sec = w.offset_ticks as f64 / 10_000_000.0;
            let dur_sec = w.duration_ticks as f64 / 10_000_000.0;
            cum_ticks += (w.duration_ticks as u64).max(1);
            let frac = (cum_ticks as f64 / total_ticks as f64).clamp(0.0, 1.0);
            let end_idx = ((frac * n_chars as f64).round() as usize).min(n_chars);
            let b1 = char_starts[end_idx];
            if cursor < b1 {
                out.push(LocalWord { start_sec, end_sec: start_sec + dur_sec.max(0.02), b0: cursor, b1 });
                cursor = b1;
            }
        }
        if out.is_empty() {
            let b1 = char_starts[n_chars];
            if b1 > 0 {
                out.push(LocalWord { start_sec: 0.0, end_sec: 1.0, b0: 0, b1 });
            }
        }
    }
    out
}

pub struct EdgeTtsEngine {
    cmd_tx: Sender<EdgeCmd>,
    ev_rx: Receiver<EdgeEvent>,
    shared_gen: Arc<AtomicU64>,
    batch_id: u64,
    cache_dir: PathBuf,
    volume: f32,

    batch: Vec<SpeakItem>,
    ready: HashMap<usize, ReadyAudio>,
    playing_seg: Option<usize>,
    last_shown_seg: Option<usize>,
    next_to_play: usize,
    finished_set: HashSet<usize>,
    active: bool,
    paused: bool,
    all_finished: bool,
    error: Option<String>,
    last_event: Instant,
    player: Option<Mp3Player>,
    player_started: Option<Instant>,
    active_words: Vec<(f64, f64, usize, usize)>, // (start_sec, end_sec, global_b0, global_b1) 已乘时长比例
    next_start_at: Option<Instant>,
}

impl EdgeTtsEngine {
    pub fn new(cache_dir: PathBuf) -> Result<Self, String> {
        let (cmd_tx, cmd_rx) = unbounded::<EdgeCmd>();
        let (ev_tx, ev_rx) = unbounded::<EdgeEvent>();
        let shared_gen = Arc::new(AtomicU64::new(0));
        let sg = shared_gen.clone();
        std::thread::Builder::new()
            .name("fxrbook-edge-tts".to_string())
            .spawn(move || run_worker(cmd_rx, ev_tx, sg))
            .map_err(|e| format!("启动在线语音线程失败：{e}"))?;
        Ok(Self {
            cmd_tx,
            ev_rx,
            shared_gen,
            batch_id: 0,
            cache_dir,
            volume: 1.0,
            batch: Vec::new(),
            ready: HashMap::new(),
            playing_seg: None,
            last_shown_seg: None,
            next_to_play: 0,
            finished_set: HashSet::new(),
            active: false,
            paused: false,
            all_finished: false,
            error: None,
            last_event: Instant::now(),
            player: None,
            player_started: None,
            active_words: Vec::new(),
            next_start_at: None,
        })
    }

    pub fn snapshot(&self) -> TtsSnapshot {
        let shown = self.playing_seg.or(self.last_shown_seg);
        let seg_global_range = shown.and_then(|i| self.batch.get(i).map(|it| (it.global_start, it.global_end)));
        TtsSnapshot {
            active: self.active,
            paused: self.paused,
            all_finished: self.all_finished,
            active_seg: shown,
            seg_count: self.batch.len(),
            finished_count: self.finished_set.len(),
            started_count: self.next_to_play,
            seg_global_range,
            word_global_range: if self.playing_seg.is_some() { self.compute_current_word_range() } else { None },
            stalled: false,
            last_error: self.error.clone(),
        }
    }

    fn compute_current_word_range(&self) -> Option<(usize, usize)> {
        let p = self.player.as_ref()?;
        let t = p.current_time();
        if t <= 0.0 || self.active_words.is_empty() {
            return None;
        }
        // 词开始前 20ms 提前亮，词间空隙保持上一词或下一词
        for &(s, e, b0, b1) in &self.active_words {
            if t >= s - 0.02 && t < e + 0.04 {
                return Some((b0, b1));
            }
        }
        let mut chosen = self.active_words[0];
        for w in &self.active_words {
            if w.0 <= t {
                chosen = *w;
            }
        }
        Some((chosen.2, chosen.3))
    }

    pub fn is_synthesizing_pending(&self) -> bool {
        self.active && !self.paused && self.playing_seg.is_none() && self.next_to_play < self.batch.len() && !self.ready.contains_key(&self.next_to_play)
    }

    pub fn next_unfinished_global_start(&self) -> usize {
        // 供在线故障回退系统语音时从当前位置接着读
        if let Some(p) = &self.player {
            let _ = p;
        }
        if let Some(i) = self.playing_seg {
            return self.batch.get(i).map(|b| b.global_start).unwrap_or(0);
        }
        self.batch.get(self.next_to_play).map(|b| b.global_start).unwrap_or(0)
    }

    pub fn speak(&mut self, items: Vec<SpeakItem>) -> Result<(), String> {
        if items.is_empty() {
            return Err("没有可朗读的内容".to_string());
        }
        self.stop();
        self.batch_id = self.batch_id.wrapping_add(1).max(1);
        self.shared_gen.store(self.batch_id, Ordering::Relaxed);
        self.next_to_play = 0;
        self.finished_set.clear();
        self.volume = items.first().map(|i| i.volume).unwrap_or(1.0);
        self.batch = items.clone();
        let worker_items: Vec<WorkerSeg> = items
            .iter()
            .map(|it| {
                let rate_factor = it.rate.clamp(0.5, 2.2);
                let rate_pct = ((rate_factor - 1.0) * 100.0).round().clamp(-35.0, 80.0) as i32;
                let pitch_hz = ((it.pitch - 1.0) * 24.0).round().clamp(-12.0, 12.0) as i32;
                WorkerSeg {
                    text: it.text.clone(),
                    voice_id: it.voice_id.clone().unwrap_or_else(|| "zh-CN-XiaoxiaoNeural".to_string()),
                    rate_pct,
                    pitch_hz,
                }
            })
            .collect();

        self.active = true;
        self.paused = false;
        self.all_finished = false;
        self.error = None;
        self.last_event = Instant::now();
        self.next_start_at = Some(Instant::now());

        self.cmd_tx.send(EdgeCmd::Speak { batch_id: self.batch_id, items: worker_items, cache_dir: self.cache_dir.clone() })
            .map_err(|_| "在线语音线程已退出".to_string())?;
        Ok(())
    }

    pub fn pause(&mut self) {
        if !self.active || self.paused {
            return;
        }
        if let Some(p) = &self.player {
            p.pause();
        }
        self.paused = true;
    }

    pub fn resume(&mut self) {
        if !self.active || !self.paused {
            return;
        }
        self.paused = false;
        self.last_event = Instant::now();
        if self.player.is_some() {
            if let Some(p) = &self.player {
                p.play();
            }
        } else {
            self.next_start_at = Some(Instant::now());
        }
    }

    pub fn stop(&mut self) {
        self.batch_id += 1;
        self.shared_gen.store(self.batch_id, Ordering::Relaxed);
        let _ = self.cmd_tx.send(EdgeCmd::Cancel);
        if let Some(p) = self.player.take() {
            p.stop();
        }
        self.active = false;
        self.paused = false;
        self.all_finished = false;
        self.playing_seg = None;
        self.last_shown_seg = None;
        self.next_to_play = 0;
        self.finished_set.clear();
        self.active_words.clear();
        self.ready.clear();
        self.batch.clear();
    }

    pub fn poll(&mut self) {
        // 收取预合成结果（只保留当前会话的结果）
        loop {
            match self.ev_rx.try_recv() {
                Ok(EdgeEvent::Ready { batch_id, index, mp3_path, words }) => {
                    if batch_id != self.batch_id {
                        continue;
                    }
                    self.last_event = Instant::now();
                    if let Some(item) = self.batch.get(index) {
                        let local = map_words_to_bytes(&item.text, &words);
                        let last_end = local.last().map(|w| w.end_sec).unwrap_or(0.0);
                        self.ready.insert(index, ReadyAudio { mp3_path, words: local, last_word_end: last_end });
                    }
                }
                Ok(EdgeEvent::Failed { batch_id, message }) => {
                    if batch_id != self.batch_id || !self.active {
                        continue;
                    }
                    self.error = Some(message);
                    self.active = false;
                    return;
                }
                Err(_) => break,
            }
        }

        if !self.active || self.paused {
            return;
        }

        // 检查当前正在播放的段
        if let Some(idx) = self.playing_seg {
            let mut done = false;
            if let Some(p) = &self.player {
                let cur = p.current_time();
                let dur = p.duration();
                let elapsed = self.player_started.map(|t| t.elapsed().as_secs_f64()).unwrap_or(0.0);
                if elapsed > 0.3 && (!p.is_playing() || (dur > 0.2 && cur >= dur - 0.05)) {
                    done = true;
                }
            } else {
                done = true;
            }

            if done {
                self.finished_set.insert(idx);
                self.playing_seg = None;
                if let Some(p) = self.player.take() {
                    p.stop();
                }
                self.active_words.clear();
                self.last_event = Instant::now();
                if self.finished_set.len() >= self.batch.len() {
                    self.all_finished = true;
                    self.active = false;
                    return;
                }
                self.next_start_at = Some(Instant::now() + Duration::from_millis(65));
            } else if let Some(p) = &self.player {
                // 播放中定期确认推进，避免音频驱动偶发无回调
                let _ = p.current_time();
            }
        }

        // 尝试启动下一段（若后台已预合成好）
        if self.playing_seg.is_none() {
            if let Some(t) = self.next_start_at {
                if Instant::now() < t {
                    return;
                }
            }
            if self.next_to_play >= self.batch.len() {
                // 所有段都已开始且上一段也已结束
                if self.finished_set.len() >= self.batch.len() {
                    self.all_finished = true;
                    self.active = false;
                }
                return;
            }
            let next_idx = self.next_to_play;
            if let Some(ready) = self.ready.get(&next_idx) {
                let path = ready.mp3_path.clone();
                let words_local: Vec<LocalWord> = ready.words.clone();
                let last_end = ready.last_word_end;

                if let Some(player) = Mp3Player::new(&path, self.volume) {
                    if player.play() {
                        let dur = player.duration();
                        let scale = if last_end > 0.3 && dur > 0.3 { (dur / last_end).clamp(0.85, 1.2) } else { 1.0 };
                        if let Some(item) = self.batch.get(next_idx) {
                            let gs = item.global_start;
                            self.active_words = words_local
                                .into_iter()
                                .map(|w| (w.start_sec * scale, w.end_sec * scale, gs + w.b0, gs + w.b1))
                                .collect();
                        }
                        self.player = Some(player);
                        self.player_started = Some(Instant::now());
                        self.playing_seg = Some(next_idx);
                        self.last_shown_seg = Some(next_idx);
                        self.next_to_play += 1;
                        self.last_event = Instant::now();
                    }
                }
            } else {
                // 看门狗：后台超过 18 秒没产出新段（正常网络一般 0.5s 内产出），判超时触发上层回退
                if self.last_event.elapsed() > Duration::from_secs(18) {
                    self.error = Some("在线语音长时间未响应".to_string());
                    self.active = false;
                }
            }
        }
    }
}

impl Drop for EdgeTtsEngine {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssml_escapes_special_characters_and_formats_prosody() {
        let s = build_ssml("zh-CN-XiaoxiaoNeural", "A & B <tag> \"好\"", 8, -3);
        assert!(s.contains("pitch='-3Hz' rate='+8%'"), "{s}");
        assert!(s.contains("A &amp; B &lt;tag&gt; \"好\""), "{s}");
        assert!(!s.contains("<tag>"), "原文尖括号必须被转义");
    }

    #[test]
    fn word_mapping_handles_punctuation_and_cjk_boundaries() {
        let text = "「林晚」笑着说，Clara left.";
        let raw = vec![
            RawWord { offset_ticks: 1_000_000, duration_ticks: 2_000_000, text: "林晚".into() },
            RawWord { offset_ticks: 4_000_000, duration_ticks: 1_500_000, text: "笑着".into() },
            RawWord { offset_ticks: 7_000_000, duration_ticks: 1_000_000, text: "Clara".into() },
            RawWord { offset_ticks: 9_000_000, duration_ticks: 1_000_000, text: "left".into() },
        ];
        let mapped = map_words_to_bytes(text, &raw);
        assert_eq!(mapped.len(), 4);
        assert_eq!(&text[mapped[0].b0..mapped[0].b1], "林晚");
        assert_eq!(&text[mapped[1].b0..mapped[1].b1], "笑着");
        assert_eq!(&text[mapped[2].b0..mapped[2].b1], "Clara");
        assert_eq!(&text[mapped[3].b0..mapped[3].b1], "left");
    }

    #[test]
    fn request_id_filter_and_normalized_word_fallback() {
        assert!(header_req_matches("X-RequestId:ABCD\r\nPath:audio.metadata", "abcd"));
        assert!(!header_req_matches("x-requestid:1111\r\nPath:turn.end", "2222"));
        assert!(header_req_matches("Path:turn.end", "abcd"), "缺少 X-RequestId 的帧兼容放行");

        // 原文 "1 2"，服务端词边界归一化成 "One Two" 字面找不到 -> 兜底仍产生非空字符边界安全区间
        let raw = vec![
            RawWord { offset_ticks: 0, duration_ticks: 5_000_000, text: "One".into() },
            RawWord { offset_ticks: 5_000_000, duration_ticks: 5_000_000, text: "Two".into() },
        ];
        let mapped = map_words_to_bytes("1 2", &raw);
        assert!(!mapped.is_empty(), "归一化文本兜底后不能丢逐词区间");
        for w in &mapped {
            assert!(w.b0 < w.b1);
        }
        let last_b1 = mapped.last().unwrap().b1;
        assert!(last_b1 <= 3);
    }

    #[test]
    fn http_date_roundtrip_matches_edge_timestamp_format() {
        let ts = now_unix();
        let formatted = edge_timestamp_str(ts);
        assert!(formatted.ends_with("GMT+0000 (Coordinated Universal Time)"), "{formatted}");
        assert!(parse_http_date_unix("Wed, 30 Dec 2026 23:48:13 GMT").is_some());
    }
}

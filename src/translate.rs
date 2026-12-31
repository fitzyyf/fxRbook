//! 翻译引擎：免配置在线翻译（Bing 网页翻译优先 + MyMemory 自动故障兜底）+ OpenAI 兼容自定义大模型。
//! 含无损分块、磁盘缓存、取消标志、防接口错误串冒充译文、会话令牌自动刷新。

use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock, atomic::AtomicBool};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const BROWSER_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TranslateEngine {
    /// 免配置在线：Bing 优先，失败自动切 MyMemory。
    OnlineAuto,
    /// 自定义 OpenAI 兼容大模型（OpenAI / DeepSeek / 通义 / Kimi / 本地 Ollama 等）。
    OpenAICompatible,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranslateSettings {
    pub engine: TranslateEngine,
    pub target_lang: String,
    pub base_url: String,
    pub model: String,
    pub api_key: String,
}

impl Default for TranslateSettings {
    fn default() -> Self {
        Self {
            engine: TranslateEngine::OnlineAuto,
            target_lang: "zh-Hans".to_string(),
            base_url: "https://api.openai.com/v1".to_string(),
            model: "gpt-4o-mini".to_string(),
            api_key: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TranslateOutcome {
    pub text: String,
    pub provider_label: String,
    pub from_cache: bool,
    pub detected_source: Option<String>,
}

pub fn target_lang_options() -> Vec<(String, &'static str)> {
    vec![
        ("zh-Hans".into(), "简体中文"),
        ("zh-Hant".into(), "繁體中文"),
        ("en".into(), "English"),
        ("ja".into(), "日本語"),
        ("ko".into(), "한국어"),
        ("fr".into(), "Français"),
        ("de".into(), "Deutsch"),
        ("es".into(), "Español"),
        ("ru".into(), "Русский"),
    ]
}

pub fn target_lang_display(code: &str) -> &str {
    for (c, label) in target_lang_options() {
        if c == code {
            return label;
        }
    }
    code
}

fn bing_to_mymemory_lang(code: &str) -> String {
    match code {
        "zh-Hans" => "zh-CN".to_string(),
        "zh-Hant" => "zh-TW".to_string(),
        other => other.split('-').next().unwrap_or(other).to_string(),
    }
}

fn lang_human_name(code: &str) -> String {
    match code {
        "zh-CN" | "zh-Hans" | "zh" => "简体中文".to_string(),
        "zh-TW" | "zh-Hant" => "繁體中文".to_string(),
        "en" => "英语".to_string(),
        "ja" => "日语".to_string(),
        "ko" => "韩语".to_string(),
        "fr" => "法语".to_string(),
        "de" => "德语".to_string(),
        "es" => "西班牙语".to_string(),
        "ru" => "俄语".to_string(),
        other => other.to_string(),
    }
}

/// 用于 MyMemory 回退或提示的粗略源语言判断（Bing 用 auto-detect 自带识别）。
pub fn detect_source_lang(text: &str) -> &'static str {
    let mut kana = 0usize;
    let mut hangul = 0usize;
    let mut han = 0usize;
    for c in text.chars() {
        let u = c as u32;
        if (0x3040..=0x30FF).contains(&u) {
            kana += 1;
        } else if (0xAC00..=0xD7AF).contains(&u) {
            hangul += 1;
        } else if (0x4E00..=0x9FFF).contains(&u) {
            han += 1;
        }
    }
    if kana >= 3 {
        return "ja";
    }
    if hangul >= 3 {
        return "ko";
    }
    if han >= 4 {
        return "zh-CN";
    }
    let lower = format!(" {} ", text.to_lowercase());
    let score = |words: &[&str]| words.iter().filter(|w| lower.contains(**w)).count();
    let fr = score(&[" le ", " la ", " les ", " des ", " et ", " est ", " bonjour", " je ", " vous "]);
    let de = score(&[" der ", " die ", " das ", " und ", " ist ", " nicht ", " ein "]);
    let es = score(&[" el ", " los ", " que ", " para ", " hola", " una "]);
    if fr >= 2 && fr > de && fr > es {
        "fr"
    } else if de >= 2 && de > fr && de > es {
        "de"
    } else if es >= 2 && es > fr && es > de {
        "es"
    } else {
        "en"
    }
}

pub fn chat_completions_url(base: &str) -> String {
    let b = base.trim().trim_end_matches('/');
    if b.is_empty() {
        return String::new();
    }
    if b.ends_with("/chat/completions") {
        b.to_string()
    } else if b.ends_with("/v1") {
        format!("{b}/chat/completions")
    } else {
        format!("{b}/v1/chat/completions")
    }
}

/// 无损分块：每块 <= max_bytes（max_bytes >= 64 时），且 chunks.concat() == 原文（UTF-8 边界对齐）。
/// 优先在换行、句末标点、逗号、空格之后断开。
pub fn chunk_text(text: &str, max_bytes: usize) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    let max_b = max_bytes.max(4);
    let mut chunks = Vec::new();
    let mut pos = 0usize;

    while pos < text.len() {
        if text.len() - pos <= max_b {
            chunks.push(text[pos..].to_string());
            break;
        }
        let mut hard_end = pos + max_b;
        while hard_end > pos && !text.is_char_boundary(hard_end) {
            hard_end -= 1;
        }
        if hard_end <= pos {
            // 单字符超 max_b 兜底（max_b >= 4 对 UTF-8 足够，不会到这里）
            hard_end = pos + text[pos..].chars().next().unwrap().len_utf8();
        }
        // 在窗口后半段优先找优雅断点
        let window = &text[pos..hard_end];
        let soft_min = pos + (hard_end - pos) / 2;
        let mut best: Option<usize> = None;
        let mut score_best = 0u32;
        for (off, ch) in window.char_indices() {
            let abs = pos + off + ch.len_utf8();
            if abs < soft_min {
                continue;
            }
            let score: u32 = match ch {
                '\n' => 100,
                '。' | '！' | '？' | '.' | '!' | '?' => 80,
                '；' | ';' | '，' | ',' => 60,
                ' ' => 40,
                _ => 0,
            };
            if score > 0 && score >= score_best {
                score_best = score;
                best = Some(abs);
            }
        }
        let cut = best.unwrap_or(hard_end);
        chunks.push(text[pos..cut].to_string());
        pos = cut;
    }
    chunks
}

fn make_agent(timeout_secs: u64, connect_secs: u64) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(connect_secs))
        .timeout(Duration::from_secs(timeout_secs))
        .user_agent(BROWSER_UA)
        .build()
}

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(*b as char),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

fn extract_between(hay: &str, prefix: &str, suffix: &str) -> Option<String> {
    let start = hay.find(prefix)? + prefix.len();
    let end = hay[start..].find(suffix)? + start;
    Some(hay[start..end].to_string())
}

#[derive(Clone)]
struct BingSession {
    ig: String,
    key: String,
    token: String,
    iid: String,
    cookie: String,
    fetched: Instant,
}

fn bing_cache() -> &'static Mutex<Option<BingSession>> {
    static CACHE: OnceLock<Mutex<Option<BingSession>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

fn fetch_bing_session(agent: &ureq::Agent) -> Result<BingSession, String> {
    let resp = agent
        .get("https://www.bing.com/translator")
        .call()
        .map_err(|e| format!("无法连接 Bing 翻译页面：{e}"))?;
    let mut cookies = Vec::new();
    for sc in resp.all("set-cookie") {
        if let Some(first) = sc.split(';').next() {
            cookies.push(first.to_string());
        }
    }
    let cookie = cookies.join("; ");
    let html = resp.into_string().map_err(|e| format!("读取 Bing 页面失败：{e}"))?;
    let ig = extract_between(&html, "IG:\"", "\"")
        .ok_or_else(|| "Bing 页面缺少 IG 参数".to_string())?;
    // 必须精确锚定赋值表达式，避免匹配到脚本里的 typeof 引用
    let assign_pos = html
        .find("params_AbusePreventionHelper = [")
        .map(|p| p + "params_AbusePreventionHelper = [".len())
        .or_else(|| html.find("params_AbusePreventionHelper=[").map(|p| p + "params_AbusePreventionHelper=[".len()))
        .ok_or_else(|| "Bing 页面缺少令牌赋值字段".to_string())?;
    let after_lb = &html[assign_pos..];
    let end_bracket = after_lb.find(']').unwrap_or(after_lb.len());
    let inside = &after_lb[..end_bracket];
    let mut parts = inside.split(',');
    let key = parts.next().unwrap_or("").trim().to_string();
    let token = parts
        .next()
        .unwrap_or("")
        .trim()
        .trim_matches('"')
        .trim_matches('\'')
        .to_string();
    if key.is_empty() || token.is_empty() || !key.chars().all(|c| c.is_ascii_digit()) {
        return Err("Bing 令牌解析异常".to_string());
    }
    let iid = extract_between(&html, "data-iid=\"", "\"")
        .unwrap_or_else(|| "translator.5023".to_string());
    Ok(BingSession { ig, key, token, iid, cookie, fetched: Instant::now() })
}

fn bing_translate_once(
    agent: &ureq::Agent,
    text: &str,
    source_lang: &str,
    target_lang: &str,
    session: &BingSession,
) -> Result<(String, Option<String>), String> {
    // 固定打 cn.bing.com 避免国内网络 POST www.bing.com 发生 302 跳转丢 body
    let url = format!(
        "https://cn.bing.com/ttranslatev3?isVertical=1&&IG={}&IID={}",
        session.ig, session.iid
    );
    let resp = agent
        .post(&url)
        .set("Content-Type", "application/x-www-form-urlencoded")
        .set("Origin", "https://cn.bing.com")
        .set("Referer", "https://cn.bing.com/translator");
    let resp = if session.cookie.is_empty() {
        resp.send_form(&[
            ("fromLang", source_lang),
            ("to", target_lang),
            ("text", text),
            ("token", &session.token),
            ("key", &session.key),
        ])
    } else {
        resp.set("Cookie", &session.cookie).send_form(&[
            ("fromLang", source_lang),
            ("to", target_lang),
            ("text", text),
            ("token", &session.token),
            ("key", &session.key),
        ])
    };
    let resp = match resp {
        Ok(r) => r,
        Err(ureq::Error::Status(code, r)) => {
            let body = r.into_string().unwrap_or_default();
            return Err(format!("Bing HTTP {code}：{}", body.chars().take(80).collect::<String>()));
        }
        Err(e) => return Err(format!("Bing 请求失败：{e}")),
    };
    let body = resp.into_string().map_err(|e| format!("读取 Bing 响应失败：{e}"))?;
    if body.trim().is_empty() {
        return Err("Bing 返回空响应".to_string());
    }
    let v: Value = serde_json::from_str(&body).map_err(|_| format!("Bing 返回非 JSON：{}", body.chars().take(80).collect::<String>()))?;
    let first = if let Some(arr) = v.as_array() {
        arr.first().cloned()
    } else if v.get("translations").is_some() {
        Some(v.clone())
    } else {
        None
    };
    let first = first.ok_or_else(|| {
        let code = v.get("statusCode").and_then(|c| c.as_i64()).unwrap_or(-1);
        format!("Bing 响应未含译文（statusCode={code}，令牌可能需刷新）")
    })?;
    let detected = first
        .get("detectedLanguage")
        .and_then(|d| d.get("language"))
        .and_then(|s| s.as_str())
        .map(|s| s.to_string());
    let tr = first
        .get("translations")
        .and_then(|t| t.as_array())
        .and_then(|a| a.first())
        .and_then(|t| t.get("text"))
        .and_then(|t| t.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Bing 返回空译文".to_string())?;
    Ok((tr, detected))
}

fn mymemory_translate(agent: &ureq::Agent, text: &str, source_lang: &str, target_lang: &str) -> Result<String, String> {
    let mm_src = bing_to_mymemory_lang(source_lang);
    let mm_tgt = bing_to_mymemory_lang(target_lang);
    let chunks = chunk_text(text, 450);
    let mut parts = Vec::new();
    for ch in chunks {
        let langpair = format!("{mm_src}|{mm_tgt}");
        let url = format!(
            "https://api.mymemory.translated.net/get?q={}&langpair={}",
            percent_encode(&ch),
            percent_encode(&langpair)
        );
        let resp = agent.get(&url).call().map_err(|e| format!("MyMemory 网络错误：{e}"))?;
        let body = resp.into_string().map_err(|e| format!("MyMemory 读取失败：{e}"))?;
        let v: Value = serde_json::from_str(&body).map_err(|_| "MyMemory 返回非 JSON".to_string())?;
        let status_ok = match v.get("responseStatus") {
            Some(Value::Number(n)) => n.as_i64() == Some(200),
            Some(Value::String(s)) => s == "200",
            _ => false,
        };
        let txt = v
            .get("responseData")
            .and_then(|d| d.get("translatedText"))
            .and_then(|t| t.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let upper = txt.to_uppercase();
        if !status_ok
            || txt.is_empty()
            || upper.contains("MYMEMORY WARNING")
            || upper.contains("QUERY LENGTH LIMIT")
            || upper.contains("INVALID SOURCE LANGUAGE")
            || upper.contains("INVALID TARGET LANGUAGE")
        {
            return Err(format!("MyMemory 暂不可用（{status}）：{}", txt.chars().take(60).collect::<String>(), status = if status_ok { 200 } else { -1 }));
        }
        parts.push(txt);
    }
    Ok(parts.join(""))
}

fn translate_online_agent(
    agent: &ureq::Agent,
    text: &str,
    source_lang: &str,
    target_lang: &str,
    cancel: Option<&AtomicBool>,
) -> Result<TranslateOutcome, String> {
    let bing_src = if source_lang.is_empty() || source_lang == "auto" { "auto-detect" } else { source_lang };
    let chunks = chunk_text(text, 1800);
    let cached_sess = bing_cache().lock().ok().and_then(|g| g.clone()).filter(|s| s.fetched.elapsed() < Duration::from_secs(900));

    let run_bing = |force_refresh: bool| -> Result<(String, Option<String>), String> {
        let mut sess = if force_refresh { None } else { cached_sess.clone() };
        if sess.is_none() {
            let fresh = fetch_bing_session(agent)?;
            if let Ok(mut g) = bing_cache().lock() {
                *g = Some(fresh.clone());
            }
            sess = Some(fresh);
        }
        let sess = sess.unwrap();
        let mut out_parts = Vec::new();
        let mut detected: Option<String> = None;
        for (idx, ch) in chunks.iter().enumerate() {
            if let Some(c) = cancel {
                if c.load(std::sync::atomic::Ordering::Relaxed) {
                    return Err("已取消".to_string());
                }
            }
            let (t, det) = bing_translate_once(agent, ch, bing_src, target_lang, &sess)?;
            if idx == 0 {
                detected = det;
            }
            let mut trimmed = t.trim().to_string();
            if ch.ends_with('\n') {
                trimmed.push('\n');
            }
            out_parts.push(trimmed);
        }
        Ok((out_parts.join(""), detected))
    };

    match run_bing(false) {
        Ok((t, det)) => {
            return Ok(TranslateOutcome {
                text: t,
                provider_label: "Bing 在线翻译".to_string(),
                from_cache: false,
                detected_source: det,
            });
        }
        Err(_) => {
            // 令牌失效则强制刷新重试一次
            if let Ok(mut g) = bing_cache().lock() {
                *g = None;
            }
            if let Ok((t, det)) = run_bing(true) {
                return Ok(TranslateOutcome {
                    text: t,
                    provider_label: "Bing 在线翻译".to_string(),
                    from_cache: false,
                    detected_source: det,
                });
            }
        }
    }

    // 故障兜底：MyMemory
    if let Some(c) = cancel {
        if c.load(std::sync::atomic::Ordering::Relaxed) {
            return Err("已取消".to_string());
        }
    }
    let fallback_src = if source_lang.is_empty() || source_lang == "auto" { detect_source_lang(text) } else { source_lang };
    let txt = mymemory_translate(agent, text, fallback_src, target_lang)
        .map_err(|e| format!("在线翻译暂时繁忙（Bing 与备用通道均未成功），可稍后重试或切换「自定义模型」。详情：{e}"))?;
    Ok(TranslateOutcome {
        text: txt,
        provider_label: "在线备用通道".to_string(),
        from_cache: false,
        detected_source: Some(fallback_src.to_string()),
    })
}

fn translate_openai(
    agent: &ureq::Agent,
    text: &str,
    source_lang: &str,
    settings: &TranslateSettings,
    cancel: Option<&AtomicBool>,
) -> Result<String, String> {
    let url = chat_completions_url(&settings.base_url);
    if url.is_empty() {
        return Err("请填写模型接口地址（Base URL）".to_string());
    }
    if settings.model.trim().is_empty() {
        return Err("请填写模型名称（Model）".to_string());
    }
    let src_desc = if source_lang.is_empty() || source_lang == "auto" {
        "原文语种".to_string()
    } else {
        lang_human_name(source_lang)
    };
    let tgt_desc = lang_human_name(&settings.target_lang);
    let chunks = chunk_text(text, 6000);
    let mut out_parts = Vec::new();

    for ch in &chunks {
        if let Some(c) = cancel {
            if c.load(std::sync::atomic::Ordering::Relaxed) {
                return Err("已取消".to_string());
            }
        }
        let user_prompt = format!("请将以下{src_desc}内容翻译成{tgt_desc}，保留原有段落与标点风格，只输出译文：\n\n{ch}");
        let body = json!({
            "model": settings.model.trim(),
            "temperature": 0.2,
            "messages": [
                {"role": "system", "content": "你是专业图书翻译，擅长文学与非虚构书籍翻译。忠实通顺、术语一致、不解释、不添加注释，只输出译文本身。"},
                {"role": "user", "content": user_prompt}
            ]
        });
        let mut req = agent
            .post(&url)
            .set("Content-Type", "application/json");
        let key = settings.api_key.trim();
        if !key.is_empty() {
            req = req.set("Authorization", &format!("Bearer {key}"));
        }
        let resp = req.send_json(body);
        let resp = match resp {
            Ok(r) => r,
            Err(ureq::Error::Status(code, r)) => {
                let raw = r.into_string().unwrap_or_default();
                let detail = serde_json::from_str::<Value>(&raw)
                    .ok()
                    .and_then(|v| v.get("error").and_then(|e| e.get("message")).and_then(|m| m.as_str()).map(|s| s.to_string()))
                    .unwrap_or_else(|| raw.chars().take(160).collect::<String>());
                return Err(format!("模型接口返回 {code}：{detail}"));
            }
            Err(e) => return Err(format!("无法连接模型接口：{e}")),
        };
        let raw = resp.into_string().map_err(|e| format!("读取模型响应失败：{e}"))?;
        let v: Value = serde_json::from_str(&raw).map_err(|_| format!("模型响应不是有效 JSON：{}", raw.chars().take(160).collect::<String>()))?;
        let content = v
            .get("choices")
            .and_then(|c| c.as_array())
            .and_then(|arr| arr.first())
            .and_then(|ch| ch.get("message"))
            .and_then(|m| m.get("content"))
            .and_then(|c| c.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                let err_msg = v.get("error").and_then(|e| e.get("message")).and_then(|m| m.as_str()).unwrap_or("");
                if err_msg.is_empty() {
                    "模型响应中缺少 choices[0].message.content".to_string()
                } else {
                    format!("模型接口报错：{err_msg}")
                }
            })?;
        let mut part = content;
        if ch.ends_with('\n') {
            part.push('\n');
        }
        out_parts.push(part);
    }
    Ok(out_parts.join(""))
}

fn cache_key(engine: TranslateEngine, src: &str, settings: &TranslateSettings, text: &str) -> String {
    let raw = format!(
        "v1|{:?}|{}|{}|{}|{}|{}",
        engine, settings.base_url, settings.model, src, settings.target_lang, text
    );
    // FNV-1a 64-bit（跨进程稳定，不受 DefaultHasher 随机种子影响）
    let mut h: u64 = 0xcbf29ce484222325;
    for b in raw.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}.txt")
}

/// 完整翻译（带元信息：通道、是否命中缓存、检测到的源语言）。
pub fn translate_text_detailed(
    text: &str,
    source_lang: Option<&str>,
    settings: &TranslateSettings,
    cache_dir: Option<&Path>,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<TranslateOutcome, String> {
    if text.trim().is_empty() {
        return Ok(TranslateOutcome {
            text: String::new(),
            provider_label: String::new(),
            from_cache: true,
            detected_source: None,
        });
    }
    let cancel_owned;
    let cancel_ref: Option<&AtomicBool> = match cancel {
        Some(a) => Some(a.as_ref()),
        None => {
            cancel_owned = Arc::new(AtomicBool::new(false));
            Some(cancel_owned.as_ref())
        }
    };

    let src = source_lang.unwrap_or("auto");
    let key_name = cache_key(settings.engine, src, settings, text);
    if let Some(dir) = cache_dir {
        let p = dir.join(&key_name);
        if let Ok(cached) = std::fs::read_to_string(&p) {
            if !cached.trim().is_empty() {
                return Ok(TranslateOutcome {
                    text: cached,
                    provider_label: match settings.engine {
                        TranslateEngine::OnlineAuto => "缓存译文".to_string(),
                        TranslateEngine::OpenAICompatible => "缓存译文".to_string(),
                    },
                    from_cache: true,
                    detected_source: if src == "auto" { None } else { Some(src.to_string()) },
                });
            }
        }
    }

    let timeout = if settings.engine == TranslateEngine::OnlineAuto { 25 } else { 60 };
    let agent = make_agent(timeout, 10);

    let mut outcome = match settings.engine {
        TranslateEngine::OnlineAuto => translate_online_agent(&agent, text, src, &settings.target_lang, cancel_ref)?,
        TranslateEngine::OpenAICompatible => TranslateOutcome {
            text: translate_openai(&agent, text, src, settings, cancel_ref)?,
            provider_label: format!("模型 {}", settings.model.trim()),
            from_cache: false,
            detected_source: None,
        },
    };

    // 写入缓存（原子临时文件 + rename）
    if let Some(dir) = cache_dir {
        if std::fs::create_dir_all(dir).is_ok() {
            let tmp = dir.join(format!(".tmp-{}-{}.txt", std::process::id(), key_name));
            if std::fs::write(&tmp, outcome.text.as_bytes()).is_ok() {
                let _ = std::fs::rename(&tmp, dir.join(&key_name));
            } else {
                let _ = std::fs::remove_file(&tmp);
            }
        }
    }
    if outcome.provider_label.starts_with("模型") {
        // 保持简洁标签
        outcome.provider_label = "模型翻译".to_string();
    }
    Ok(outcome)
}

pub fn translate_text(
    text: &str,
    source_lang: Option<&str>,
    settings: &TranslateSettings,
    cache_dir: Option<&Path>,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<String, String> {
    translate_text_detailed(text, source_lang, settings, cache_dir, cancel).map(|o| o.text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::Ordering;

    #[test]
    fn chunk_lossless_and_bounded() {
        let text = "第一章 开始。The quick brown fox jumps over the lazy dog.\n\n".repeat(40) + "🎉 结尾。";
        for &max_b in &[64usize, 120, 450, 1800] {
            let chunks = chunk_text(&text, max_b);
            assert_eq!(chunks.concat(), text, "分块必须无损还原原文");
            for c in &chunks {
                assert!(c.len() <= max_b, "块长 {} 超过 {}", c.len(), max_b);
            }
        }
        assert_eq!(chunk_text("", 450), Vec::<String>::new());
    }

    #[test]
    fn url_and_lang_helpers() {
        assert_eq!(chat_completions_url("https://api.openai.com/v1"), "https://api.openai.com/v1/chat/completions");
        assert_eq!(chat_completions_url("http://127.0.0.1:11434/v1/"), "http://127.0.0.1:11434/v1/chat/completions");
        assert_eq!(chat_completions_url("http://localhost:1234"), "http://localhost:1234/v1/chat/completions");
        assert_eq!(chat_completions_url("https://x.com/v1/chat/completions"), "https://x.com/v1/chat/completions");
        assert_eq!(detect_source_lang("林晚推开咖啡馆的门。"), "zh-CN");
        assert_eq!(detect_source_lang("Bonjour, le monde est beau et je vous aime"), "fr");
        assert_eq!(detect_source_lang("Hello world, this is a book."), "en");
    }

    fn spawn_mock_openai(mode: &'static str, api_key_expected: Option<&'static str>) -> (String, Arc<AtomicBool>) {
        use std::io::{BufRead, BufReader};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_c = stop.clone();
        std::thread::spawn(move || {
            listener.set_nonblocking(true).unwrap();
            let mut handled = 0;
            while !stop_c.load(Ordering::Relaxed) && handled < 6 {
                match listener.accept() {
                    Ok((stream, _)) => {
                        stream.set_nonblocking(false).ok();
                        stream.set_read_timeout(Some(Duration::from_secs(8))).ok();
                        stream.set_write_timeout(Some(Duration::from_secs(8))).ok();
                        let mut reader = BufReader::new(stream);
                        let mut request_line = String::new();
                        if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
                            continue;
                        }
                        let mut content_length = 0usize;
                        let mut auth_hdr = String::new();
                        loop {
                            let mut line = String::new();
                            let n = reader.read_line(&mut line).unwrap_or(0);
                            if n == 0 || line == "\r\n" || line == "\n" {
                                break;
                            }
                            if line.to_ascii_lowercase().starts_with("content-length:") {
                                content_length = line[15..].trim().parse().unwrap_or(0);
                            } else if line.to_ascii_lowercase().starts_with("authorization:") {
                                auth_hdr = line[14..].trim().to_string();
                            }
                        }
                        let mut body_bytes = vec![0u8; content_length];
                        if content_length > 0 {
                            if reader.read_exact(&mut body_bytes).is_err() {
                                continue;
                            }
                        }
                        handled += 1;
                        let stream = reader.get_mut();
                        if mode == "unauthorized" {
                            let body = r#"{"error":{"message":"Invalid API key provided"}}"#;
                            let resp = format!("HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body);
                            let _ = stream.write_all(resp.as_bytes());
                            let _ = stream.flush();
                            continue;
                        }
                        let body_str = String::from_utf8_lossy(&body_bytes).to_string();
                        if let Some(k) = api_key_expected {
                            assert_eq!(auth_hdr, format!("Bearer {k}"), "Authorization header 不匹配");
                        }
                        if let Ok(v) = serde_json::from_str::<Value>(&body_str) {
                            assert_eq!(v["model"], "test-model");
                            let content = "mock 译文：知识就是力量。";
                            let out = format!("{{\"choices\":[{{\"message\":{{\"role\":\"assistant\",\"content\":\"{}\"}}}}]}}", content);
                            let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", out.len(), out);
                            let _ = stream.write_all(resp.as_bytes());
                            let _ = stream.flush();
                        }
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(15)),
                }
            }
        });
        (format!("http://{addr}/v1"), stop)
    }

    #[test]
    fn openai_end_to_end_auth_cache_and_error() {
        let dir = std::env::temp_dir().join(format!("fxr_tr_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // 1. 成功路径 + 缓存落盘（第二次 server 已关，仍从缓存读出）
        let (base, stop) = spawn_mock_openai("ok", Some("sk-secret-test-123"));
        let settings = TranslateSettings {
            engine: TranslateEngine::OpenAICompatible,
            target_lang: "zh-Hans".into(),
            base_url: base.clone(),
            model: "test-model".into(),
            api_key: "sk-secret-test-123".into(),
        };
        let out1 = translate_text_detailed("Knowledge is power.", None, &settings, Some(&dir), None).unwrap();
        assert!(out1.text.contains("知识就是力量"), "{out1:?}");
        assert!(!out1.from_cache);
        stop.store(true, Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(60));
        let out2 = translate_text_detailed("Knowledge is power.", None, &settings, Some(&dir), None).unwrap();
        assert!(out2.from_cache, "第二次必须命中磁盘缓存");

        // 2. 401 报错且不泄漏 api_key
        let (base2, stop2) = spawn_mock_openai("unauthorized", None);
        let s_bad = TranslateSettings { base_url: base2, api_key: "sk-super-secret-999".into(), ..settings.clone() };
        let err = translate_text("Should fail.", None, &s_bad, None, None).unwrap_err();
        assert!(err.contains("401") && err.contains("Invalid API key"), "{err}");
        assert!(!err.contains("sk-super-secret-999"), "错误信息绝不能泄漏 api_key：{err}");
        stop2.store(true, Ordering::Relaxed);

        // 3. 取消立即返回
        let cancel = Arc::new(AtomicBool::new(true));
        let err_c = translate_text("Hello", None, &settings, None, Some(&cancel)).unwrap_err();
        assert_eq!(err_c, "已取消");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore]
    fn live_bing_translation_smoke() {
        let settings = TranslateSettings::default();
        let out = translate_text_detailed(
            "\"The stars are bright tonight,\" said Lin Wan. Knowledge is power.",
            None,
            &settings,
            None,
            None,
        )
        .expect("在线翻译冒烟失败");
        println!("LIVE outcome: {out:?}");
        assert!(!out.text.contains("MYMEMORY WARNING"));
        assert!(out.text.contains("林") || out.text.contains("知识"), "{}", out.text);
    }
}



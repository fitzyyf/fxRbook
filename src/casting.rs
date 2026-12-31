//! 多角色有声书配音解析：分句、对话引号识别、说话人归属（中/英）、回合制兜底与 UTF-16 转换。
//! 纯 std 实现，可独立 rustc --test 测试。

pub const NARRATOR: &str = "旁白";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextLang {
    Zh,
    En,
    Ja,
    Ko,
    Unknown,
}

pub fn detect_language(text: &str) -> TextLang {
    let mut han = 0usize;
    let mut kana = 0usize;
    let mut hangul = 0usize;
    let mut latin = 0usize;
    for c in text.chars() {
        let u = c as u32;
        if (0x4E00..=0x9FFF).contains(&u) || (0x3400..=0x4DBF).contains(&u) {
            han += 1;
        } else if (0x3040..=0x30FF).contains(&u) {
            kana += 1;
        } else if (0xAC00..=0xD7AF).contains(&u) || (0x1100..=0x11FF).contains(&u) {
            hangul += 1;
        } else if c.is_ascii_alphabetic() {
            latin += 1;
        }
    }
    if kana >= 6 && kana >= hangul {
        TextLang::Ja
    } else if hangul >= 6 && hangul >= han {
        TextLang::Ko
    } else if han >= 10 || (han >= 4 && han * 3 >= latin) {
        TextLang::Zh
    } else if latin >= 6 {
        TextLang::En
    } else if han >= 2 {
        TextLang::Zh
    } else {
        TextLang::Unknown
    }
}

pub fn contains_speakable(text: &str) -> bool {
    text.chars().any(|c| {
        let u = c as u32;
        c.is_alphanumeric()
            || (0x3040..=0x30FF).contains(&u)
            || (0xAC00..=0xD7AF).contains(&u)
            || (0x4E00..=0x9FFF).contains(&u)
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentenceSpan {
    pub start: usize,
    pub end: usize,
}

fn is_closing_punct(c: char) -> bool {
    matches!(c, '”' | '’' | '"' | '\'' | '」' | '』' | '）' | ')' | '】' | ']' | '》' | '〉')
}

const ABBREVS: &[&str] = &[
    "mr", "mrs", "ms", "dr", "prof", "sr", "jr", "st", "vs", "etc", "eg", "ie", "no", "fig", "vol",
    "pp", "ed", "eds", "al", "inc", "ltd", "corp", "jan", "feb", "mar", "apr", "jun", "jul", "aug",
    "sep", "sept", "oct", "nov", "dec",
];

fn is_abbrev_at(text: &str, dot_byte: usize) -> bool {
    let before = &text[..dot_byte];
    let mut word_start = before.len();
    for (i, c) in before.char_indices().rev() {
        if c.is_ascii_alphabetic() {
            word_start = i;
        } else {
            break;
        }
    }
    let word = &before[word_start..dot_byte];
    if word.is_empty() {
        return false;
    }
    let lower = word.to_ascii_lowercase();
    if ABBREVS.contains(&lower.as_str()) {
        return true;
    }
    // 单个大写字母缩写，如 J. K. Rowling
    if word.len() == 1 && word.chars().next().unwrap().is_ascii_uppercase() {
        return true;
    }
    // U.S. 之类含点的缩写：回看前一个字符是否也是 '.'
    let prev_non_dot = before[..word_start].trim_end_matches('.');
    if before[..word_start].ends_with('.') && prev_non_dot.chars().last().map(|c| c.is_ascii_alphabetic()).unwrap_or(false) {
        return true;
    }
    false
}

/// 把文本切分成句子（UTF-8 字节范围，忽略纯空白间隔，句末闭合引号归前句）。
pub fn split_sentences(text: &str) -> Vec<SentenceSpan> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut spans = Vec::new();
    let mut cur_start: Option<usize> = None;
    let mut i = 0usize;

    let flush = |spans: &mut Vec<SentenceSpan>, start: &mut Option<usize>, end: usize| {
        if let Some(mut s) = start.take() {
            let mut e = end.min(text.len());
            while s < e {
                let ch = text[s..e].chars().next().unwrap();
                if ch.is_whitespace() {
                    s += ch.len_utf8();
                } else {
                    break;
                }
            }
            while e > s {
                let ch = text[s..e].chars().next_back().unwrap();
                if ch.is_whitespace() {
                    e -= ch.len_utf8();
                } else {
                    break;
                }
            }
            if e > s && contains_speakable(&text[s..e]) {
                spans.push(SentenceSpan { start: s, end: e });
            }
        }
    };

    while i < chars.len() {
        let (b, ch) = chars[i];
        let next_b = chars.get(i + 1).map(|p| p.0).unwrap_or(text.len());

        if cur_start.is_none() {
            if ch.is_whitespace() {
                i += 1;
                continue;
            }
            cur_start = Some(b);
        }

        // 段落分隔 \n\n 强制断句（避免 PDF 单行换行误断，但 EPUB 段落边界清晰）
        if ch == '\n' && i + 1 < chars.len() {
            let mut j = i + 1;
            while j < chars.len() && (chars[j].1 == ' ' || chars[j].1 == '\t' || chars[j].1 == '\r') {
                j += 1;
            }
            if j < chars.len() && chars[j].1 == '\n' {
                flush(&mut spans, &mut cur_start, b);
                while j < chars.len() && chars[j].1 == '\n' {
                    j += 1;
                }
                i = j;
                continue;
            }
        }

        let is_term = match ch {
            '。' | '！' | '？' | '!' | '?' | '…' => true,
            '.' => {
                let prev_c = text[..b].chars().next_back();
                let next_non_ws = text[next_b..].chars().find(|c| !c.is_whitespace());
                let prev_digit = prev_c.map(|c| c.is_ascii_digit()).unwrap_or(false);
                let next_digit = next_non_ws.map(|c| c.is_ascii_digit()).unwrap_or(false);
                // 连续省略号
                let is_ellipsis = text[..b].ends_with("..") || text[next_b..].starts_with("..");
                !(prev_digit && next_digit) && !is_ellipsis && !is_abbrev_at(text, b)
            }
            _ => false,
        };

        let mut seg_end = next_b;
        i += 1;

        if is_term {
            // 吸收连续的 !? / ？！ / …… / … 等组合标点
            while i < chars.len() {
                let (cb, cc) = chars[i];
                if matches!(cc, '。' | '！' | '？' | '!' | '?' | '…' | '.') && !cc.is_whitespace() {
                    // 但如果 '.' 属于下一个新句子开头的小数或缩写则停（句末连续标点通常就是一串）
                    if cc == '.' && (text[..cb].ends_with('。') || text[..cb].ends_with('！') || text[..cb].ends_with('？')) {
                        seg_end = cb + cc.len_utf8();
                        i += 1;
                        continue;
                    }
                    seg_end = cb + cc.len_utf8();
                    i += 1;
                } else {
                    break;
                }
            }
            // 吸收紧随的闭合引号与括号
            while i < chars.len() && is_closing_punct(chars[i].1) {
                seg_end = chars[i].0 + chars[i].1.len_utf8();
                i += 1;
            }
            flush(&mut spans, &mut cur_start, seg_end);
        }
    }
    flush(&mut spans, &mut cur_start, text.len());
    spans
}

#[derive(Debug, Clone, PartialEq)]
pub struct CastSegment {
    pub start: usize,
    pub end: usize,
    pub speaker: String,
    pub is_dialogue: bool,
}

const SPEAK_VERBS_ZH: &[&str] = &[
    "压低声音说", "压低声音道", "压低嗓门说", "提高声音说", "提高嗓门说", "大声说道", "轻声说道",
    "低声说道", "沉声说道", "笑着说道", "平静地说道", "自言自语地说", "自言自语道", "低声说", "低声道", "轻声说", "轻声道", "沉声道", "冷笑道", "开口道", "继续道",
    "解释道", "补充道", "提议道", "回应道", "叮嘱道", "安慰道", "催促道", "呵斥道", "嘀咕道",
    "喃喃道", "笑着说", "笑着道", "说道", "笑道", "问道", "答道", "喊道", "叫道", "叹道", "骂道",
    "反驳道", "回答说", "回答道", "说", "道", "问", "答", "喊", "叫", "笑",
];

const SPEAK_VERBS_EN: &[&str] = &[
    "said", "asked", "replied", "answered", "whispered", "shouted", "cried", "laughed", "sighed",
    "continued", "added", "exclaimed", "muttered", "remarked", "offered", "insisted", "murmured",
    "called", "agreed", "promised", "wondered",
];

const ADVERBS_ZH: &[&str] = &[
    "笑着", "低声", "轻声", "沉声", "急忙", "连忙", "赶紧", "慢慢", "冷冷", "淡淡", "平静地", "激动",
    "笑着又", "又", "又低声", "接着",
];

const BAD_NAMES_ZH: &[&str] = &[
    "我", "你", "他", "她", "它", "他们", "她们", "我们", "你们", "大家", "众人", "有人", "有人道",
    "声音", "一个声音", "只听", "只听见", "这时", "忽然", "突然", "只见", "门外", "屋里", "旁边",
];

fn trim_right_chars<'a>(mut s: &'a str, delims: &str) -> &'a str {
    loop {
        let t = s.trim_end_matches(|c: char| c.is_whitespace() || delims.contains(c));
        if t.len() == s.len() {
            return s;
        }
        s = t;
    }
}


const COMMON_SURNAMES_ZH: &str = "林陈苏周王李张刘杨黄吴赵徐孙马朱胡郭何高罗郑梁谢宋唐许韩冯邓曹彭曾萧田董袁潘于蒋蔡余杜叶程魏吕丁任沈姚卢姜崔钟谭陆汪范金石廖贾夏韦付方白邹孟熊秦邱江尹薛闫段雷侯龙史陶黎贺顾毛郝龚邵万钱严覃武戴莫孔向汤";

fn is_common_surname(ch: char) -> bool {
    COMMON_SURNAMES_ZH.contains(ch)
}

fn leading_subject_from_clause(raw: &str) -> Option<String> {
    let s = raw.trim_matches(|c: char| c.is_whitespace() || matches!(c, '“' | '"' | '「' | '『'));
    let chars: Vec<char> = s.chars().collect();
    if chars.len() < 2 {
        return None;
    }
    for three in ["老船长", "守塔人", "小姑娘", "老先生", "年轻人", "管理员", "负责人", "驾驶员"] {
        let tc: Vec<char> = three.chars().collect();
        if chars.len() >= 3 && chars[0] == tc[0] && chars[1] == tc[1] && chars[2] == tc[2] {
            return Some(three.to_string());
        }
    }
    let two: String = chars[0..2].iter().collect();
    if BAD_NAMES_ZH.contains(&two.as_str()) {
        return None;
    }
    if chars.len() == 2 {
        return if is_common_surname(chars[0]) { Some(two) } else { None };
    }
    let third = chars[2];
    let verb_like = matches!(
        third,
        '从' | '走' | '推' | '拿' | '回' | '抬' | '低' | '笑' | '摇' | '点' | '站' | '坐' | '看' | '听'
            | '把' | '将' | '向' | '对' | '穿' | '提' | '停' | '伸' | '揉' | '叹' | '皱' | '挑' | '撇'
            | '轻' | '沉' | '连' | '急' | '慢' | '淡' | '又' | '也' | '却' | '便' | '就' | '正' | '忽' | '不' | '合' | '端' | '递' | '收' | '掏' | '取' | '拆' | '握' | '拉' | '关'
    );
    if is_common_surname(chars[0]) && (verb_like || chars.len() <= 3) {
        return Some(two);
    }
    None
}

const ALLOWED_ROLE_NOUNS: &[&str] = &[
    "少年", "少女", "老人", "男孩", "女孩", "孩子", "医生", "船长", "老船长", "守塔人", "水手", "老板",
    "伙计", "客人", "警察", "先生", "女士", "军官", "士兵", "司机", "老头", "老婆婆", "小姑娘", "小伙子",
];

const BAD_TWO_OR_THREE_WORDS: &[&str] = &[
    "小声", "低声", "高声", "大声", "轻声", "点头", "摇头", "低头", "抬头", "回头", "转身", "微笑",
    "笑着", "叹气", "认真", "不解", "只是", "忽然", "突然", "此时", "这时", "现在", "大家", "有人",
    "众人", "别人", "自己", "旁边", "门口", "窗外", "桌上", "手里", "声音", "脚步", "灯光", "海风",
    "雨点", "海浪", "沉声", "轻声", "急忙", "连忙", "若有所思", "认真地", "不由得", "忍不住",
];

fn is_plausible_cjk_name(s: &str) -> bool {
    let chars: Vec<char> = s.chars().collect();
    if chars.is_empty() || chars.len() > 5 {
        return false;
    }
    if s.ends_with('地') || s.ends_with('着') || s.ends_with('了') {
        return false;
    }
    // 尾字是说话或动作动词
    let last = chars[chars.len() - 1];
    if matches!(last, '说' | '道' | '问' | '答' | '喊' | '叫' | '笑' | '哭' | '叹' | '喝' | '骂' | '嚷' | '吃' | '走' | '看' | '听') {
        return false;
    }
    // 首字是代词（如“她微”）
    if matches!(chars[0], '我' | '你' | '他' | '她' | '它') {
        return false;
    }
    if BAD_NAMES_ZH.contains(&s) || BAD_TWO_OR_THREE_WORDS.contains(&s) || s.contains("声音") {
        return false;
    }
    true
}

fn clean_name_candidate(raw: &str) -> Option<String> {
    // 先修剪外层冒号逗号，再取逗号后的非空从句（避免“人名动作，”被裁掉逗号后混入动作词）
    let trimmed_outer = trim_right_chars(raw, ",:：，");
    let mut s = trimmed_outer;
    if let Some((_, last_clause)) = trimmed_outer.rsplit_once(|c: char| c == '，' || c == ',') {
        if !last_clause.trim().is_empty() {
            s = last_clause.trim();
        }
    }
    // 去掉名字末尾常见的伴随副词（如“林晚笑着” -> “林晚”）
    loop {
        let mut changed = false;
        for adv in ADVERBS_ZH {
            if let Some(rest) = s.strip_suffix(adv) {
                if !rest.is_empty() {
                    s = rest.trim_end();
                    changed = true;
                    break;
                }
            }
        }
        if !changed {
            break;
        }
    }
    s = trim_right_chars(s, ",:：，");
    if s.is_empty() {
        return None;
    }
    // 若取子串时仍混入句子分隔符，只取最后一段
    if let Some((_, tail)) = s.rsplit_once(|c: char| {
        matches!(c, '，' | '。' | '！' | '？' | '；' | '：' | ',' | '.' | '!' | '?' | ';' | ':' | '\n' | '“' | '”' | '「' | '」' | '『' | '』' | '（' | '(' | '）' | ')')
    }) {
        s = tail.trim();
    }
    if s.is_empty() {
        return None;
    }
    // 中文名字：1~5 个汉字；若前面混入了汉字动词残留则截最后 1..4 字保守处理
    if s.chars().all(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)) {
        if !is_plausible_cjk_name(s) {
            // 长复合短语走主语抽取；短碎片直接拒绝
            let n = s.chars().count();
            if n >= 4 && n <= 14 {
                if let Some(subj) = leading_subject_from_clause(s) {
                    if is_plausible_cjk_name(&subj) {
                        return Some(subj);
                    }
                }
            }
            return None;
        }
        let chars: Vec<char> = s.chars().collect();
        let n = chars.len();
        if n <= 3 {
            return Some(s.to_string());
        }
        if n <= 5 {
            // 4~5 字若是“姓氏开头+名字”且整体像姓名（不含动作词根）才直接收，否则抽主语
            if ALLOWED_ROLE_NOUNS.contains(&s) {
                return Some(s.to_string());
            }
            if is_common_surname(chars[0]) && !chars[2..].iter().any(|c| matches!(c, '推' | '走' | '拿' | '看' | '笑' | '点' | '摇' | '站' | '坐' | '抬' | '低')) {
                return Some(s.to_string());
            }
            if let Some(subj) = leading_subject_from_clause(s) {
                if is_plausible_cjk_name(&subj) {
                    return Some(subj);
                }
            }
            return None;
        }
        return None;
    }
    // 英文名字：1~3 个以大写字母开头的单词（允许 Mr. / O'Connor / Mary-Anne）
    let words: Vec<&str> = s.split_whitespace().collect();
    if words.is_empty() || words.len() > 3 {
        return None;
    }
    for w in &words {
        let clean = w.trim_matches(|c: char| c == ',' || c == ':');
        let first = clean.chars().next()?;
        if !first.is_ascii_uppercase() {
            return None;
        }
        if !clean.chars().all(|c| c.is_ascii_alphabetic() || matches!(c, '.' | '\'' | '-')) {
            return None;
        }
        let low = clean.trim_end_matches('.').to_ascii_lowercase();
        if SPEAK_VERBS_EN.contains(&low.as_str()) || matches!(low.as_str(), "the" | "a" | "he" | "she" | "i" | "you" | "they") {
            return None;
        }
    }
    Some(words.join(" "))
}


fn last_clause(s: &str) -> &str {
    let mut start = 0usize;
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'.' {
            if !is_abbrev_at(s, i) {
                // 小数点跳过
                let prev_digit = i > 0 && bytes[i - 1].is_ascii_digit();
                let next_digit = i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit();
                if !(prev_digit && next_digit) {
                    start = i + 1;
                }
            }
        } else if b >= 0x80 {
            let ch = s[i..].chars().next().unwrap();
            if matches!(ch, '。' | '！' | '？') {
                start = i + ch.len_utf8();
            }
            i += ch.len_utf8();
            continue;
        } else if b == b'!' || b == b'?' {
            start = i + 1;
        }
        i += 1;
    }
    &s[start..]
}

fn first_clause(s: &str) -> &str {
    let mut i = 0usize;
    let bytes = s.as_bytes();
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'.' {
            if !is_abbrev_at(s, i) {
                let prev_digit = i > 0 && bytes[i - 1].is_ascii_digit();
                let next_digit = i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit();
                if !(prev_digit && next_digit) {
                    return &s[..i + 1];
                }
            }
        } else if b >= 0x80 {
            let ch = s[i..].chars().next().unwrap();
            if matches!(ch, '。' | '！' | '？') {
                return &s[..i + ch.len_utf8()];
            }
            i += ch.len_utf8();
            continue;
        } else if b == b'!' || b == b'?' {
            return &s[..i + 1];
        }
        i += 1;
    }
    s
}

fn match_zh_before(prefix: &str) -> Option<String> {
    let raw_trim = prefix.trim_end_matches(|c: char| c.is_whitespace() || c == '：' || c == ':');
    let had_comma_tail = raw_trim.ends_with('，') || raw_trim.ends_with(',');
    let p = trim_right_chars(prefix, ",:：，");
    // 在所有能匹配后缀的动词中优先最长的一个
    let mut best: Option<&str> = None;
    for v in SPEAK_VERBS_ZH {
        if p.ends_with(v) {
            if best.map(|b| v.len() > b.len()).unwrap_or(true) {
                best = Some(v);
            }
        }
    }
    if let Some(v) = best {
        let before_verb = &p[..p.len() - v.len()];
        if let Some(n) = clean_name_candidate(before_verb) {
            return Some(n);
        }
    }
    if had_comma_tail && p.chars().count() <= 42 {
        if let Some(first_seg) = p.split(|c: char| c == '，' || c == ',').find(|seg| !seg.trim().is_empty()) {
            if let Some(subj) = leading_subject_from_clause(first_seg) {
                return Some(subj);
            }
        }
    }
    None
}


/// 紧接引号前的动作描写句（如「林晚推开门，收起雨伞。「别出声」」）：取句首主语作为说话人。
fn match_zh_action_sentence(before_raw: &str) -> Option<String> {
    let t = before_raw.trim_end();
    if !t.ends_with('。') {
        return None;
    }
    let body = t.trim_end_matches('。');
    let last_sent = body.rsplit_once(['。', '！', '？', '\n']).map(|(_, x)| x).unwrap_or(body).trim();
    let n_chars = last_sent.chars().count();
    if !(2..=42).contains(&n_chars) {
        return None;
    }
    let first_clause = last_sent.split(['，', ',']).next().unwrap_or(last_sent).trim();
    if let Some(subj) = leading_subject_from_clause(first_clause) {
        if is_plausible_cjk_name(&subj) {
            return Some(subj);
        }
    }
    None
}

fn match_zh_after(suffix: &str) -> Option<String> {
    let s = suffix.trim_start_matches(|c: char| c.is_whitespace() || c == '，' || c == ',' || c == '"' || c == '”' || c == '」');
    // 从头扫描最近的说话动词位置（不超过前 18 字节），同位置最长动词优先
    let limit = s.len().min(24);
    let mut positions: Vec<usize> = (0..=limit).filter(|i| s.is_char_boundary(*i)).collect();
    positions.sort_unstable();
    for pos in positions {
        if pos == 0 {
            continue; // 动词开头没有说话人
        }
        let mut matched: Vec<&str> = SPEAK_VERBS_ZH.iter().copied().filter(|v| s[pos..].starts_with(v)).collect();
        matched.sort_by_key(|v| std::cmp::Reverse(v.len()));
        for v in matched {
            let _ = v;
            if let Some(name) = clean_name_candidate(&s[..pos]) {
                return Some(name);
            }
        }
    }
    None
}

fn match_en_words_before(prefix: &str) -> Option<String> {
    let p = prefix.trim_end_matches(|c: char| c.is_whitespace() || c == ',' || c == ':' || c == '.' || c == '”' || c == '"');
    let words: Vec<&str> = p.split_whitespace().collect();
    if words.len() < 2 {
        return None;
    }
    // 形式 A: "said Holmes" / "said quietly Holmes" 不太常见；主要是 "...said Holmes" 结尾即 <verb> <Name>
    // 检查末尾 (verb, name) 与 (name, verb) 与 (name, verb, adverb)
    let w_last = words[words.len() - 1].to_ascii_lowercase().trim_matches(|c| c == '.').to_string();
    let w_prev = words[words.len() - 2].trim_matches(|c: char| c == ',' || c == '"');
    if SPEAK_VERBS_EN.contains(&w_last.as_str()) {
        if let Some(n) = clean_name_candidate(w_prev) {
            return Some(n);
        }
    }
    // said Holmes 形式（如 "...," said Holmes -> prefix 去掉尾部逗号后 words 结尾就是 said Holmes）
    if let Some(pos) = words.iter().rposition(|w| {
        let lw = w.trim_matches(|c: char| c == ',' || c == '.').to_ascii_lowercase();
        SPEAK_VERBS_EN.contains(&lw.as_str())
    }) {
        // 只取紧邻 verb 后面的 1~2 个大写开头单词作为名字
        let after: Vec<&str> = words[(pos + 1).min(words.len())..].iter().take(3).copied().collect();
        if !after.is_empty() {
            if let Some(n) = clean_name_candidate(&after.join(" ")) {
                return Some(n);
            }
        }
        let _ = w_last;
    }
    None
}

fn match_en_after(suffix: &str) -> Option<String> {
    let s = suffix.trim_start_matches(|c: char| c.is_whitespace() || c == ',' || c == '.' || c == '"' || c == '”');
    let words: Vec<&str> = s.split_whitespace().take(6).collect();
    if words.is_empty() {
        return None;
    }
    // "Holmes said." / "Holmes said quietly."
    let w0 = words[0].trim_matches(|c: char| c == ',' || c == '"');
    for take in [2usize, 1usize] {
        if words.len() >= take + 1 {
            let verb_tok = words[take].trim_matches(|c: char| c == '.' || c == ',').to_ascii_lowercase();
            if SPEAK_VERBS_EN.contains(&verb_tok.as_str()) {
                let name_str = words[..take].iter().map(|w| w.trim_matches(|c: char| c == ',' || c == '"')).collect::<Vec<_>>().join(" ");
                if let Some(n) = clean_name_candidate(&name_str) {
                    return Some(n);
                }
            }
        }
    }
    // "said Holmes."
    let v0 = w0.trim_matches(|c: char| c == '.' || c == ',').to_ascii_lowercase();
    if SPEAK_VERBS_EN.contains(&v0.as_str()) && words.len() >= 2 {
        let mut name_words = Vec::new();
        for w in &words[1..words.len().min(3)] {
            let c = w.trim_matches(|c: char| c == '.' || c == ',' || c == '"');
            if c.chars().next().map(|ch| ch.is_ascii_uppercase()).unwrap_or(false) {
                name_words.push(c);
                if w.ends_with('.') {
                    break;
                }
            } else {
                break;
            }
        }
        if !name_words.is_empty() {
            if let Some(n) = clean_name_candidate(&name_words.join(" ")) {
                return Some(n);
            }
        }
    }
    None
}

fn find_closing_quote(text: &str, from_byte: usize, opener: char) -> Option<usize> {
    // 返回闭合符之后的位置（字节），支持内层嵌套同类型引号配对
    let close_char = match opener {
        '「' => '」',
        '『' => '』',
        '“' => '”',
        '‘' => '’',
        '"' => '"',
        _ => return None,
    };
    let mut depth = 1usize;
    for (off, ch) in text[from_byte..].char_indices() {
        if opener != '"' && opener != '‘' && ch == opener {
            // 内层中文单双引号通常交叉使用（「“...”」），同符嵌套少见，仅在非弯双引号时累加
            if opener == '「' || opener == '『' {
                depth += 1;
            }
        } else if ch == close_char {
            // 英文缩写里的直双引号结束判断：若闭合前是数字且后面紧跟英文字母（如 6"pipe），忽略
            if opener == '"' {
                let abs = from_byte + off;
                let before_c = text[..abs].chars().next_back();
                let after_c = text[abs + 1..].chars().next();
                if before_c.map(|c| c.is_ascii_digit()).unwrap_or(false)
                    && after_c.map(|c| c.is_ascii_alphabetic()).unwrap_or(false)
                {
                    continue;
                }
            }
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return Some(from_byte + off + ch.len_utf8());
            }
        }
    }
    None
}

struct QuoteSpan {
    start: usize,
    end: usize,
}

fn find_quote_spans(text: &str) -> Vec<QuoteSpan> {
    let mut out = Vec::new();
    let mut cursor = 0usize;
    while cursor < text.len() {
        let rest = &text[cursor..];
        let mut found: Option<(usize, char)> = None;
        for (off, ch) in rest.char_indices() {
            let is_open = match ch {
                '「' | '『' | '“' | '‘' => true,
                '"' => {
                    // 避免把英寸符号或闭引号当开引号：前面若是字母/数字紧贴且后面是空白，不算
                    let prev_c = rest[..off].chars().next_back().or_else(|| text[..cursor].chars().next_back());
                    let next_c = rest[off + 1..].chars().next();
                    let inch_like = prev_c.map(|c| c.is_ascii_digit()).unwrap_or(false)
                        && next_c.map(|c| c.is_whitespace() || c == '.' || c == ',').unwrap_or(true);
                    !inch_like && next_c.map(|c| !c.is_whitespace()).unwrap_or(false)
                }
                _ => false,
            };
            if is_open {
                found = Some((cursor + off, ch));
                break;
            }
        }
        let Some((open_b, opener)) = found else { break };
        if let Some(close_end) = find_closing_quote(text, open_b + opener.len_utf8(), opener) {
            out.push(QuoteSpan { start: open_b, end: close_end });
            cursor = close_end;
        } else {
            // 未闭合引号：只把该 opener 当普通字符跳过（不把半页文本全当台词）
            cursor = open_b + opener.len_utf8();
        }
    }
    out
}

fn detect_speaker_for_quote(
    text: &str,
    prev_context_start: usize,
    q_start: usize,
    q_end: usize,
    next_context_end: usize,
) -> Option<String> {
    let before_start_raw = q_start.saturating_sub(160).max(prev_context_start);
    let mut before_start = before_start_raw;
    while before_start > 0 && !text.is_char_boundary(before_start) {
        before_start -= 1;
    }
    let before_raw = &text[before_start..q_start];
    let before = last_clause(before_raw);
    if let Some(n) = match_zh_before(before)
        .or_else(|| match_en_words_before(before))
        .or_else(|| match_zh_action_sentence(before_raw))
    {
        return Some(n);
    }

    // 紧邻后文若是以冒号结尾引出下一句（“甲说：「...」”），不应算作当前这句的后归属
    let after_target = (q_end + 160).min(text.len()).min(next_context_end);
    let mut after_end = after_target.max(q_end);
    while after_end < text.len() && !text.is_char_boundary(after_end) {
        after_end += 1;
    }
    let after_raw = &text[q_end..after_end];
    let trimmed_end = after_raw.trim_end();
    let introduces_next = trimmed_end.ends_with('：') || trimmed_end.ends_with(':');
    if !introduces_next {
        let after = first_clause(after_raw);
        if let Some(n) = match_zh_after(after).or_else(|| match_en_after(after)) {
            return Some(n);
        }
    }
    None
}

/// 有声书多角色分派：返回有序、互不重叠、可读的字节段，覆盖旁白与各角色台词。
pub fn cast_segments(text: &str, multi_role: bool) -> Vec<CastSegment> {
    if !multi_role {
        return split_sentences(text)
            .into_iter()
            .map(|s| CastSegment {
                start: s.start,
                end: s.end,
                speaker: NARRATOR.to_string(),
                is_dialogue: false,
            })
            .collect();
    }

    let quotes = find_quote_spans(text);
    let mut out: Vec<CastSegment> = Vec::new();
    let mut cursor = 0usize;

    let push_narration = |out: &mut Vec<CastSegment>, s: usize, e: usize| {
        if s >= e {
            return;
        }
        for sub in split_sentences(&text[s..e]) {
            out.push(CastSegment {
                start: s + sub.start,
                end: s + sub.end,
                speaker: NARRATOR.to_string(),
                is_dialogue: false,
            });
        }
    };

    let mut last_fallback: String = "角色 B".to_string(); // 首个未具名对话先落到 A

    for (qi, q) in quotes.iter().enumerate() {
        // 前一段旁白
        push_narration(&mut out, cursor, q.start);

        let prev_ctx_start = if qi > 0 { quotes[qi - 1].end } else { 0 };
        let next_ctx_end = if qi + 1 < quotes.len() { quotes[qi + 1].start } else { text.len() };
        let named = detect_speaker_for_quote(text, prev_ctx_start, q.start, q.end, next_ctx_end);

        let speaker = match named {
            Some(n) => n,
            None => {
                // 与上一段对话之间只隔着很短的提示语（如“他点点头。”），视为同一轮对话，A/B 交替
                let gap_chars = text[cursor..q.start].chars().filter(|c| !c.is_whitespace()).count();
                let toggle = gap_chars <= 22 || qi == 0;
                if qi == 0 {
                    "角色 A".to_string()
                } else if toggle {
                    if last_fallback == "角色 A" { "角色 B".to_string() } else { "角色 A".to_string() }
                } else {
                    // 间隔较长叙述后再次出现无归属台词，从 A 重新开始一轮
                    "角色 A".to_string()
                }
            }
        };
        if speaker == "角色 A" || speaker == "角色 B" {
            last_fallback = speaker.clone();
        }

        for sub in split_sentences(&text[q.start..q.end]) {
            out.push(CastSegment {
                start: q.start + sub.start,
                end: q.start + sub.end,
                speaker: speaker.clone(),
                is_dialogue: true,
            });
        }
        cursor = q.end;
    }
    push_narration(&mut out, cursor, text.len());
    out
}

pub fn utf16_to_byte(s: &str, utf16_offset: usize) -> usize {
    let mut u = 0usize;
    for (i, ch) in s.char_indices() {
        if u >= utf16_offset {
            return i;
        }
        u += ch.len_utf16();
        if u > utf16_offset {
            return i + ch.len_utf8();
        }
    }
    s.len()
}

pub fn byte_to_utf16(s: &str, byte_offset: usize) -> usize {
    let mut b = byte_offset.min(s.len());
    while b > 0 && !s.is_char_boundary(b) {
        b -= 1;
    }
    s[..b].encode_utf16().count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sentence_splits_chinese_quotes_and_numbers() {
        let t = "林晚说：“你迟到了！外面雨真大……”她笑了笑。价格是 3.14 元。Mr. Smith 来了。";
        let ss = split_sentences(t);
        let texts: Vec<&str> = ss.iter().map(|s| &t[s.start..s.end]).collect();
        assert_eq!(
            texts,
            vec![
                "林晚说：“你迟到了！",
                "外面雨真大……”",
                "她笑了笑。",
                "价格是 3.14 元。",
                "Mr. Smith 来了。",
            ]
        );
    }

    #[test]
    fn sentence_keeps_closing_quote_inside_span() {
        let t = "“快走吧！”林晚喊道。“再不走就来不及了！”";
        let ss = split_sentences(t);
        assert_eq!(&t[ss[0].start..ss[0].end], "“快走吧！”");
        assert_eq!(&t[ss[1].start..ss[1].end], "林晚喊道。");
        assert_eq!(&t[ss[2].start..ss[2].end], "“再不走就来不及了！”");
    }

    #[test]
    fn sentence_handles_emoji_and_newlines() {
        let t = "🎉 太棒了！\n\n第一段结束\n\n第二段开始了。";
        let ss = split_sentences(t);
        assert_eq!(ss.len(), 3);
        assert_eq!(&t[ss[1].start..ss[1].end], "第一段结束");
        assert!(ss[0].end <= ss[1].start);
        for s in &ss {
            assert!(t.is_char_boundary(s.start) && t.is_char_boundary(s.end));
        }
    }

    #[test]
    fn english_abbreviations_and_initials_do_not_split() {
        let t = "J. K. Rowling met Dr. Watson at 5.5 p.m. Yesterday it rained.";
        let ss = split_sentences(t);
        let texts: Vec<&str> = ss.iter().map(|s| &t[s.start..s.end]).collect();
        assert_eq!(texts.len(), 2, "{texts:?}");
        assert!(texts[0].contains("Rowling") && texts[0].contains("Dr. Watson"));
    }

    #[test]
    fn casting_zh_named_speakers_before_and_after() {
        let t = "林晚低声说：「你迟到了。」陈默笑着答道：「雨太大了。」苏离问：「东西带来了吗？」「带来了。」她从包里拿出信封，林晚松了一口气。";
        let segs = cast_segments(t, true);
        let pieces: Vec<(&str, bool)> = segs.iter().map(|s| (&t[s.start..s.end], s.speaker != NARRATOR)).collect();
        let dialogue_speakers: Vec<(&str, &str)> = segs
            .iter()
            .filter(|s| s.is_dialogue)
            .map(|s| (t[s.start..s.end].trim_matches(|c| "「」“”".contains(c)), s.speaker.as_str()))
            .collect();
        assert_eq!(dialogue_speakers[0].1, "林晚");
        assert_eq!(dialogue_speakers[1].1, "陈默");
        assert_eq!(dialogue_speakers[2].1, "苏离");
        // 最后一句“带来了。”前面是苏离的问话，中间隔了她低声问？这里是“「东西带来了吗？」「带来了。」”直接相邻，无具名归属走 A/B 或交替，但必须识别为对话
        assert_eq!(dialogue_speakers[3].1, "角色 A", "未具名紧邻问答应落到回合角色 A");
        assert!(dialogue_speakers[3].0.contains("带来了"), "{pieces:?}");
        // 提示语本身应当作为旁白朗读
        assert!(segs.iter().any(|s| !s.is_dialogue && t[s.start..s.end].contains("陈默笑着答道")));
    }

    #[test]
    fn casting_zh_after_attribution() {
        let t = "“我们得立刻离开这里，”林晚压低声音说，“否则来不及了。”";
        let segs = cast_segments(t, true);
        let dlg: Vec<&CastSegment> = segs.iter().filter(|s| s.is_dialogue).collect();
        assert!(!dlg.is_empty());
        assert!(dlg.iter().all(|s| s.speaker == "林晚"), "{segs:?}");
        assert!(segs.iter().any(|s| !s.is_dialogue && t[s.start..s.end].contains("林晚压低声音说")));
    }

    #[test]
    fn casting_unattributed_alternates_turns() {
        let t = "「你是谁？」\n「路过的旅人。」\n「来这里做什么？」";
        let segs = cast_segments(t, true);
        let speakers: Vec<&str> = segs.iter().filter(|s| s.is_dialogue).map(|s| s.speaker.as_str()).collect();
        assert_eq!(speakers, vec!["角色 A", "角色 B", "角色 A"]);
    }

    #[test]
    fn casting_english_said_patterns() {
        let t = "\"I think we're close,\" said Holmes. Watson nodded. \"But where is the key?\" he asked. \"Look under the mat,\" Holmes replied.";
        let segs = cast_segments(t, true);
        let dlg: Vec<(&str, &str)> = segs
            .iter()
            .filter(|s| s.is_dialogue)
            .map(|s| (&t[s.start..s.end], s.speaker.as_str()))
            .collect();
        assert_eq!(dlg.len(), 3, "{dlg:?}");
        assert_eq!(dlg[0].1, "Holmes", "{dlg:?}");
        assert_eq!(dlg[1].1, "角色 A", "{dlg:?}"); // he asked 为代词走回合兜底
        assert_eq!(dlg[2].1, "Holmes", "{dlg:?}");
    }

    #[test]
    fn single_voice_mode_returns_only_narrator() {
        let t = "林晚说：「你好。」今天天气不错。";
        let segs = cast_segments(t, false);
        assert!(segs.iter().all(|s| s.speaker == NARRATOR && !s.is_dialogue));
        assert!(!segs.is_empty());
    }

    #[test]
    fn utf16_byte_roundtrip_with_emoji() {
        let s = "你好🎉世界abc";
        for b in 0..=s.len() {
            if s.is_char_boundary(b) {
                let u = byte_to_utf16(s, b);
                assert_eq!(utf16_to_byte(s, u), b);
            }
        }
        assert_eq!(byte_to_utf16(s, s.len()), s.encode_utf16().count());
        assert_eq!(utf16_to_byte(s, 999), s.len());
    }

    #[test]
    fn language_detection_basics() {
        assert_eq!(detect_language("林晚推开咖啡馆的门，外面下着大雨。"), TextLang::Zh);
        assert_eq!(detect_language("The rain fell softly on the quiet street tonight."), TextLang::En);
        assert_eq!(detect_language("こんにちは、今日はいい天気ですね。"), TextLang::Ja);
    }

    #[test]
    fn all_segments_are_valid_char_ranges_and_ordered() {
        let t = "🎉“Hello! 3.14 元。”林晚笑着说，「没问题……」\n\n\"Don't go,\" said Mr. Holmes.";
        let segs = cast_segments(t, true);
        let mut last_end = 0;
        for s in &segs {
            assert!(s.start >= last_end && s.end > s.start && s.end <= t.len());
            assert!(t.is_char_boundary(s.start) && t.is_char_boundary(s.end));
            assert!(contains_speakable(&t[s.start..s.end]));
            last_end = s.end;
        }
    }

    #[test]
    fn compound_chinese_action_tags_attributed() {
        let t1 = "陈默笑着摇了摇头，轻声说：「也许是守塔人回来了。」";
        let s1 = cast_segments(t1, true);
        let d1: Vec<&str> = s1.iter().filter(|s| s.is_dialogue).map(|s| s.speaker.as_str()).collect();
        assert_eq!(d1, vec!["陈默"], "{s1:?}");

        let t2 = "「老周上周就去镇上修船了，」苏离从门外的雾里走进来，手里拿着一台老式收音机，「而且你们听，收音机刚才自己响了。」";
        let s2 = cast_segments(t2, true);
        let last_dlg = s2.iter().filter(|s| s.is_dialogue).last().unwrap();
        assert_eq!(last_dlg.speaker, "苏离", "第二句台词应由苏离说：{s2:?}");
        assert_eq!(&t2[last_dlg.start..last_dlg.end], "「而且你们听，收音机刚才自己响了。」");
    }


    #[test]
    fn junk_adverbs_and_action_fragments_are_not_speakers() {
        let samples = [
            ("他不解地说：「为什么？」", "不解地"),
            ("她微微点头：「好。」", "她微"),
            ("众人若有所思地说：「原来如此。」", "若有所思地"),
            ("他小声说：「别出声。」", "小声"),
        ];
        for (t, bad) in samples {
            let segs = cast_segments(t, true);
            for seg in &segs {
                assert_ne!(seg.speaker, bad, "不应把 {} 当成说话人：{:?}", bad, segs);
            }
        }
    }

    #[test]
    fn action_sentence_immediately_before_quote_assigns_actor() {
        let t = "林晚推开门，收起还在滴水的雨伞，径直走向最里面靠窗的位置。「你迟到了整整二十分钟。」她坐下后压低声音说。";
        let segs = cast_segments(t, true);
        let dlg: Vec<&CastSegment> = segs.iter().filter(|s| s.is_dialogue).collect();
        assert!(!dlg.is_empty());
        assert_eq!(dlg[0].speaker, "林晚", "紧接动作句后的台词应归给动作主体林晚：{segs:?}");
    }
}

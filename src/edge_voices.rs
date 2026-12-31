//! Edge 免费在线神经网络声线目录（微软 Edge Read Aloud 公开声线，中文/英文多角色自然配音）。

use crate::model::RoleConfig;

#[derive(Debug, Clone, Copy)]
pub struct EdgeVoice {
    pub short_name: &'static str,
    pub label: &'static str,
    pub male: bool,
}

// 普通话自然声优先，方言声线放在最后兜底（避免普通角色随机分到方言）。
pub const ZH_VOICES: &[EdgeVoice] = &[
    EdgeVoice { short_name: "zh-CN-YunyangNeural", label: "云扬 · 播音男声", male: true },
    EdgeVoice { short_name: "zh-CN-XiaoxiaoNeural", label: "晓晓 · 温柔女声", male: false },
    EdgeVoice { short_name: "zh-CN-YunxiNeural", label: "云希 · 青年男声", male: true },
    EdgeVoice { short_name: "zh-CN-XiaoyiNeural", label: "晓伊 · 活泼女声", male: false },
    EdgeVoice { short_name: "zh-CN-YunjianNeural", label: "云健 · 沉稳男声", male: true },
    EdgeVoice { short_name: "zh-CN-YunxiaNeural", label: "云夏 · 少年声", male: true },
    EdgeVoice { short_name: "zh-TW-HsiaoChenNeural", label: "曉臻 · 知性女声", male: false },
    EdgeVoice { short_name: "zh-TW-YunJheNeural", label: "雲哲 · 成熟男声", male: true },
    EdgeVoice { short_name: "zh-CN-liaoning-XiaobeiNeural", label: "晓北 · 东北女声", male: false },
    EdgeVoice { short_name: "zh-CN-shaanxi-XiaoniNeural", label: "晓妮 · 陕西女声", male: false },
];

pub const EN_VOICES: &[EdgeVoice] = &[
    EdgeVoice { short_name: "en-US-AriaNeural", label: "Aria · 女声", male: false },
    EdgeVoice { short_name: "en-US-GuyNeural", label: "Guy · 男声", male: true },
    EdgeVoice { short_name: "en-US-ChristopherNeural", label: "Christopher · 低沉男声", male: true },
    EdgeVoice { short_name: "en-US-EmmaNeural", label: "Emma · 女声", male: false },
    EdgeVoice { short_name: "en-US-BrianNeural", label: "Brian · 男声", male: true },
    EdgeVoice { short_name: "en-US-AndrewNeural", label: "Andrew · 温暖男声", male: true },
    EdgeVoice { short_name: "en-US-AnaNeural", label: "Ana · 少女声", male: false },
    EdgeVoice { short_name: "en-US-AvaNeural", label: "Ava · 女声", male: false },
];

pub fn is_edge_voice(id: &str) -> bool {
    id.ends_with("Neural")
}

pub fn edge_pool(is_zh: bool) -> &'static [EdgeVoice] {
    if is_zh { ZH_VOICES } else { EN_VOICES }
}

pub fn edge_voice_label_of(id: &str) -> Option<&'static str> {
    ZH_VOICES.iter().chain(EN_VOICES.iter()).find(|v| v.short_name == id).map(|v| v.label)
}

fn looks_female_name(speaker: &str) -> Option<bool> {
    const FEMALE_HINT: &str = "姑娘小姐娘姐姑娘女士姨姑婶芳雪晴月梅兰婷静雅怡欣梦菲燕妮娜娟玲晶霞倩芸蕾薇婉柔珊彤璐琪曼薇秋荷黛晚";
    const MALE_HINT: &str = "爷叔伯哥弟先生船长男伟强军勇刚杰涛辉志鹏斌毅峰豪健锋龙飞磊钢石头山铁长江海默";
    for kw in ["姑娘", "小姐", "女士", "奶奶", "外婆", "公主", "夫人"] {
        if speaker.contains(kw) {
            return Some(true);
        }
    }
    for kw in ["先生", "爷爷", "老爷", "船长", "老板", "师傅", "公公", "大人"] {
        if speaker.contains(kw) {
            return Some(false);
        }
    }
    if let Some(last) = speaker.chars().last() {
        if FEMALE_HINT.contains(last) {
            return Some(true);
        }
        if MALE_HINT.contains(last) {
            return Some(false);
        }
    }
    None
}

fn hash_str(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// 为单个角色挑选未与已用声线冲突的自然声线；性别优先匹配，其次按哈希稳定分配。
pub fn pick_edge_voice_for_role(speaker: &str, is_zh: bool, used: &mut Vec<String>, prefer_index: usize, fallback_female: bool) -> &'static EdgeVoice {
    let pool = edge_pool(is_zh);
    let want_female = looks_female_name(speaker).or(Some(fallback_female));

    let mut candidates: Vec<&EdgeVoice> = Vec::new();
    if let Some(fem) = want_female {
        for v in pool.iter().filter(|v| v.male != fem) {
            candidates.push(v);
        }
    }
    // 其余按池顺序补充
    for v in pool {
        if !candidates.iter().any(|c| c.short_name == v.short_name) {
            candidates.push(v);
        }
    }

    // 首选未用过的候选；前 2 个候选都没用过且符合性别意图
    for c in &candidates {
        if !used.iter().any(|u| u == c.short_name) {
            used.push(c.short_name.to_string());
            return c;
        }
    }

    let fallback = candidates[(((prefer_index as u64) ^ hash_str(speaker)) as usize) % candidates.len().max(1)];
    used.push(fallback.short_name.to_string());
    fallback
}

pub fn default_edge_role_configs(speakers: &[String], book_lang: &str) -> Vec<RoleConfig> {
    let is_zh = book_lang.starts_with("zh");
    let pool = edge_pool(is_zh);
    // 旁白固定用第一个声线（中文=云扬播音男声，英文=Aria），角色声线排除旁白，保持清爽区分
    let narrator = pool[0];

    // 实名角色优先配音（避免「角色 A/B」兜底槽位抢走主角的性别声线）
    let mut named: Vec<String> = Vec::new();
    let mut generic: Vec<String> = Vec::new();
    for s in speakers {
        if s == crate::casting::NARRATOR || named.contains(s) || generic.contains(s) {
            continue;
        }
        if s.starts_with("角色 ") {
            generic.push(s.clone());
        } else {
            named.push(s.clone());
        }
    }
    let mut ordered: Vec<String> = vec![crate::casting::NARRATOR.to_string()];
    ordered.extend(named.clone());
    ordered.extend(generic.clone());

    let mut out = vec![RoleConfig::narrator(narrator.short_name.to_string(), narrator.label.to_string())];
    let mut used = vec![narrator.short_name.to_string()];

    for (i, name) in ordered.iter().enumerate().skip(1) {
        let fallback_fem = if let Some(ni) = named.iter().position(|n| n == name) { ni % 2 == 0 } else { false };
        let chosen = pick_edge_voice_for_role(name, is_zh, &mut used, i, fallback_fem);
        // 若池子小复用时用音调微差让角色仍然区分
        let reuse_count = used.iter().filter(|u| *u == chosen.short_name).count();
        let pitch_bump = if reuse_count > 1 { (reuse_count as f32 - 1.0) * 0.06 } else { 0.0 };
        let sign = if i % 2 == 0 { -0.03f32 } else { 0.03f32 };
        out.push(RoleConfig {
            speaker: name.clone(),
            voice_id: chosen.short_name.to_string(),
            voice_label: chosen.label.to_string(),
            pitch: (1.0 + pitch_bump + sign).clamp(0.82, 1.25),
            rate_delta: if i % 3 == 0 { -0.03 } else { 0.02 },
            color_index: i % crate::model::ROLE_COLORS.len(),
        });
    }
    out
}

pub fn edge_voice_for_speaker(speaker: &str, book_lang: &str) -> &'static EdgeVoice {
    let is_zh = book_lang.starts_with("zh");
    let pool = edge_pool(is_zh);
    match looks_female_name(speaker) {
        Some(true) => pool.iter().find(|v| !v.male && v.short_name.contains("Xiaoxiao")).unwrap_or(&pool[1]),
        Some(false) => pool.iter().find(|v| v.male && v.short_name.contains("Yunxi")).unwrap_or(&pool[2]),
        None => pool.get(2).unwrap_or(&pool[0]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edge_cast_gives_distinct_narrator_and_roles() {
        let sp: Vec<String> = ["林晚", "陈默", "苏离", "老船长"].iter().map(|s| s.to_string()).collect();
        let rc = default_edge_role_configs(&sp, "zh-CN");
        assert_eq!(rc.len(), 5);
        assert!(rc.iter().all(|c| is_edge_voice(&c.voice_id)));
        let ids: std::collections::HashSet<&str> = rc.iter().map(|c| c.voice_id.as_str()).collect();
        assert_eq!(ids.len(), 5, "示例 4 个角色与旁白声线应互不重复：{:?}", rc.iter().map(|c| &c.voice_id).collect::<Vec<_>>());
        let male_of = |sp: &str| ZH_VOICES.iter().find(|v| v.short_name == rc.iter().find(|c| c.speaker == sp).unwrap().voice_id).unwrap().male;
        assert!(!male_of("林晚") && !male_of("苏离"), "林晚、苏离应分配女声：{rc:?}");
        assert!(male_of("陈默") && male_of("老船长"), "陈默、老船长应分配男声：{rc:?}");
        // 把角色 A 插在苏离前面也不能抢走女声
        let mixed: Vec<String> = ["林晚", "陈默", "角色 A", "苏离", "老船长"].iter().map(|s| s.to_string()).collect();
        let rc2 = default_edge_role_configs(&mixed, "zh-CN");
        let sx_voice = &rc2.iter().find(|c| c.speaker == "苏离").unwrap().voice_id;
        assert!(!ZH_VOICES.iter().find(|v| v.short_name == sx_voice).unwrap().male, "有角色 A 时苏离仍应为女声：{rc2:?}");
    }
}

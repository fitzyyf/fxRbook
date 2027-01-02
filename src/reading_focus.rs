//! 阅读增强纯逻辑：按句拆分（保持源字节偏移）、跨页重复页眉页脚过滤（仅供朗读喂入，不改原文显示）、
//! 行内脚注引用就地定位、翻译源文本指纹与过期结果校验。全部纯函数可单测，不抄第三方代码。

/// 将一段文本按句边界切成连续字节区间（覆盖 0..text.len()，不丢弃空白，不切开 UTF-8 字符）。
/// 中文句号/问号/叹号/分号、英文 .!? 结尾并包含紧跟的后引号/括号为一整句；
/// 英文小数（3.14）与字母间点号（e.g.）不拆。
pub fn sentence_ranges(text: &str) -> Vec<(usize, usize)> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut cuts: Vec<usize> = Vec::new();
    let mut iter = text.char_indices().peekable();
    while let Some((i, ch)) = iter.next() {
        let next_i = i + ch.len_utf8();
        if ch == '\n' {
            cuts.push(next_i);
            continue;
        }
        let is_end = match ch {
            '。' | '！' | '？' | '；' => true,
            '.' | '!' | '?' => {
                match text[next_i..].chars().next() {
                    None => true,
                    Some(c) if c.is_ascii_alphanumeric() => false, // 小数或缩写内部不拆
                    Some(_) => true,
                }
            }
            _ => false,
        };
        if is_end {
            let mut end_pos = next_i;
            // 紧跟在句末标点后的闭合引号/括号并入上一句，绝不掉到下一句开头形成孤立引号行
            while let Some(&(_, c2)) = iter.peek() {
                if matches!(c2, '"' | '\'' | '”' | '’' | ')' | '）' | ']' | '】' | '」' | '』' | '》') {
                    iter.next();
                    end_pos += c2.len_utf8();
                } else {
                    break;
                }
            }
            // 引语后紧跟说话人提示（"...!" she replied. / “走吧。”他说。）时并成同一句，不拆出孤零零的「他说」行
            let after = text[end_pos..].trim_start_matches([' ', '\t']);
            let next_ch = after.chars().next();
            let en_tag_after = next_ch.map(|c| c.is_ascii_lowercase()).unwrap_or(false);
            let zh_tag_after = after.chars().take(8).any(|c| matches!(c, '说' | '道' | '问' | '答'))
                && !after.chars().take(8).any(|c| c == '。');
            if en_tag_after || zh_tag_after {
                continue;
            }
            cuts.push(end_pos);
        }
    }
    cuts.push(text.len());
    cuts.sort_unstable();
    cuts.dedup();

    let mut out: Vec<(usize, usize)> = Vec::new();
    let mut cur = 0usize;
    for &c in &cuts {
        if c <= cur || c > text.len() || !text.is_char_boundary(c) {
            continue;
        }
        let piece = &text[cur..c];
        if piece.trim().is_empty() {
            // 纯空白片段并入前一段（若前面还没有则并入下一段）
            if let Some(last) = out.last_mut() {
                last.1 = c;
                cur = c;
                continue;
            }
        }
        out.push((cur, c));
        cur = c;
    }
    if cur < text.len() {
        if !text[cur..].trim().is_empty() || out.is_empty() {
            out.push((cur, text.len()));
        } else if let Some(last) = out.last_mut() {
            last.1 = text.len();
        }
    }
    out
}

/// 归一化页眉/页脚模板：去掉空白、去掉首尾装饰线、连续数字统一替换为 #，转小写。
pub fn normalize_running_template(s: &str) -> String {
    let mut out = String::new();
    let mut in_digit = false;
    for c in s.trim().chars() {
        if c.is_whitespace() {
            continue;
        }
        if c.is_ascii_digit() || c.is_numeric() {
            if !in_digit {
                out.push('#');
                in_digit = true;
            }
        } else {
            in_digit = false;
            if matches!(c, '-' | '–' | '—' | '·' | '|' | '_' | '•') {
                continue;
            }
            for lc in c.to_lowercase() {
                out.push(lc);
            }
        }
    }
    out
}

fn is_pure_page_number_line(s: &str) -> bool {
    let t = s.trim().trim_matches(|c: char| c.is_whitespace() || matches!(c, '-' | '–' | '—' | '·'));
    if t.is_empty() || t.chars().count() > 18 {
        return false;
    }
    // 形如 12 / 12/300 / 第12页 / Page 12 / p. 12
    let low = t.to_ascii_lowercase();
    let stripped = low
        .strip_prefix("第").map(|x| x.strip_suffix("页").unwrap_or(x)).unwrap_or(low.as_str());
    let stripped = stripped.strip_prefix("page").or_else(|| stripped.strip_prefix("p.")).unwrap_or(stripped).trim();
    if let Some((a, b)) = stripped.split_once('/') {
        return a.trim().chars().all(|c| c.is_ascii_digit()) && !a.trim().is_empty()
            && b.trim().chars().all(|c| c.is_ascii_digit()) && !b.trim().is_empty();
    }
    !stripped.is_empty() && stripped.chars().all(|c| c.is_ascii_digit())
}

fn extract_page_edge_texts(page_text: &str) -> Vec<String> {
    let lines: Vec<&str> = page_text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let mut out = Vec::new();
    for l in lines.iter().take(3).chain(lines.iter().rev().take(3)) {
        if l.chars().count() <= 44 {
            out.push((*l).to_string());
        }
    }
    out
}

/// 跨页重复检测页眉页脚：返回每个段是否保留给 TTS 朗读（true=保留，false=页眉/页码剔除）。
/// 只剔除：① 页首/页尾边缘的纯页码短行；② 页首/页尾边缘短行且归一化模板在至少 2 个其他页的边缘也出现。
/// 正文中间出现同样文字绝不删；返回掩码长度恒等于 segs.len()。
pub fn running_segment_keep_mask(
    page_text: &str,
    segs: &[(usize, usize)],
    neighbor_texts: &[String],
) -> Vec<bool> {
    let mut freq: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for nt in neighbor_texts {
        let mut seen = std::collections::HashSet::new();
        for edge in extract_page_edge_texts(nt) {
            let key = normalize_running_template(&edge);
            if key.chars().count() >= 2 && seen.insert(key.clone()) {
                *freq.entry(key).or_insert(0) += 1;
            }
        }
    }

    let n = segs.len();
    let mut keep = vec![true; n];
    for (i, &(s, e)) in segs.iter().enumerate() {
        if s >= e || !page_text.is_char_boundary(s) || !page_text.is_char_boundary(e) {
            continue;
        }
        let piece = page_text[s..e].trim();
        if piece.is_empty() {
            continue;
        }
        let is_edge = i < 2 || i + 2 >= n;
        if !is_edge {
            continue;
        }
        if is_pure_page_number_line(piece) {
            keep[i] = false;
            continue;
        }
        if piece.chars().count() > 44 {
            continue;
        }
        let key = normalize_running_template(piece);
        if key.chars().count() >= 2 && freq.get(&key).copied().unwrap_or(0) >= 2 {
            keep[i] = false;
        }
    }
    keep
}

/// 抽取段落中的 [1] / [12] 等数字引用标记，并在章节文本列表里找到对应注释条目。
pub fn find_reference_notes(chapter_paras: &[String], selected_text: &str) -> Vec<(String, String)> {
    let mut wanted: Vec<String> = Vec::new();
    let bytes = selected_text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'[' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j > i + 1 && j < bytes.len() && bytes[j] == b']' {
                if let Ok(num) = selected_text[i + 1..j].parse::<u32>() {
                    if (1..=999).contains(&num) {
                        let m = format!("[{num}]");
                        if !wanted.contains(&m) {
                            wanted.push(m);
                        }
                    }
                }
            }
        }
        i += 1;
    }
    if wanted.is_empty() {
        return Vec::new();
    }

    let mut out: Vec<(String, String)> = Vec::new();
    for w in wanted.iter().take(4) {
        let num_part = &w[1..w.len() - 1];
        for p in chapter_paras {
            let trimmed = p.trim();
            if trimmed == selected_text.trim() {
                continue;
            }
            // 注释段落通常以 [n] 开头，或者形如 "1. 注释内容"（本段不含编号标记开头时不误判）
            let found = if let Some(rest) = trimmed.strip_prefix(w.as_str()) {
                let r = rest.trim();
                if r.chars().count() >= 4 { Some(r.to_string()) } else { None }
            } else {
                let _ = num_part;
                None
            };
            if let Some(body) = found {
                if out.iter().all(|(mk, _)| mk != w) {
                    out.push((w.clone(), crate::ui_kit::truncate_chars(&body, 180)));
                }
            }
        }
    }
    out
}

pub fn translation_fingerprint(text: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in text.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// 翻译结果是否可接受：1) 结果对应源文本指纹必须与发送请求时一致（未被篡改）；
/// 2) 若返回的正是当前显示页的段落 key，则当前页该字节区间的文字指纹必须也等于请求指纹（重排/切页后旧结果绝不贴错段）。
pub fn should_accept_translation(
    key_page: usize,
    current_page: usize,
    current_slice_at_key: Option<&str>,
    source_sent: &str,
    expected_fp: u64,
) -> bool {
    let src_fp = translation_fingerprint(source_sent);
    if src_fp != expected_fp {
        return false;
    }
    if key_page == current_page {
        match current_slice_at_key {
            Some(cur) => translation_fingerprint(cur) == expected_fp,
            None => false,
        }
    } else {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sentence_ranges_preserve_all_bytes_and_utf8() {
        let s = "他说：「别出声！」随后点了点头。3.14 是圆周率，e.g. 这只是例子. Done!\n最后一句";
        let r = sentence_ranges(s);
        assert!(!r.is_empty());
        let joined: String = r.iter().map(|(a, b)| &s[*a..*b]).collect();
        assert_eq!(joined, s, "按句切分必须完整拼接回原文，不丢字节不改偏移");
        for &(a, b) in &r {
            assert!(a < b && s.is_char_boundary(a) && s.is_char_boundary(b));
        }
        assert!(r.len() >= 4);
        assert!(sentence_ranges("").is_empty());
    }

    #[test]
    fn english_quotes_never_split_into_orphan_quote_row() {
        let t = r#""You must be Miss Bennett," said a tall man. "He said the lamp had failed three nights in a row!" she replied. (See note.)"#;
        let r = sentence_ranges(t);
        let joined: String = r.iter().map(|(a, b)| &t[*a..*b]).collect();
        assert_eq!(joined, t);
        for &(a, b) in &r {
            let p = t[a..b].trim();
            assert!(!p.is_empty(), "不应产生空白行段");
            assert!(!p.chars().all(|c| matches!(c, '"' | '\'' | '”' | '’' | ')' | '）')), "闭合引号绝不能单独成一行：{p}");
        }
        assert_eq!(r.len(), 3, "三句对话应恰好切三句，实际 {:?}", r.iter().map(|(a,b)| &t[*a..*b]).collect::<Vec<_>>());
    }

    #[test]
    fn running_headers_and_page_numbers_filtered_without_touching_body() {
        // 模拟 5 个邻近页，页首是「企业智能体 · 第 N 页」或「The Agentic Enterprise 12」，页尾是纯页码
        let neighbors: Vec<String> = (10..15)
            .map(|n| format!("企业智能体实战  第 {n} 页\n\n正文第一段很长，讲的是系统设计原则与取舍，不该被删掉。\n\n{n}\nThe Agentic Enterprise {n}"))
            .collect();
        let page_text = "企业智能体实战  第 12 页\nThe Agentic Enterprise 12\n\n正文第一段讲核心架构原则，值得保留。\n\n这一行正文中间写着「第 99 页」作为引用，也必须保留。\n\n12";
        // 构造段区间：前两个短行 + 正文段 + 页码段
        let p0 = page_text.find("企业智能体实战").unwrap();
        let p1 = page_text.find("The Agentic").unwrap();
        let b1s = page_text.find("正文第一段讲").unwrap();
        let b1e = b1s + "正文第一段讲核心架构原则，值得保留。".len();
        let b2s = page_text.find("这一行正文中间").unwrap();
        let b2e = b2s + "这一行正文中间写着「第 99 页」作为引用，也必须保留。".len();
        let pn = page_text.len() - 2;
        let segs = vec![(p0, p0 + "企业智能体实战  第 12 页".len()), (p1, p1 + "The Agentic Enterprise 12".len()), (b1s, b1e), (b2s, b2e), (pn, page_text.len())];
        let keep = running_segment_keep_mask(page_text, &segs, &neighbors);
        assert_eq!(keep.len(), segs.len());
        assert!(!keep[0] && !keep[1], "重复出现的跨页页眉应剔除");
        assert!(keep[2] && keep[3], "正文段（包括正文里含页码字样的段）必须保留");
        assert!(!keep[4], "页尾纯页码应剔除");
    }

    #[test]
    fn reference_notes_located_for_selected_citation() {
        let paras = vec![
            "重排后可用 [1] 与另一个工作 [2] 对比。".to_string(),
            "[1] MacKenzie & Zhang, 1997. A survey of text entry techniques.".to_string(),
            "[2] Koltringer & Grechenig, 2004. Comparison of keyboard layouts for users.".to_string(),
            "正文其他段落不应混进来。".to_string(),
        ];
        let notes = find_reference_notes(&paras, "重排后可用 [1] 与另一个工作 [2] 对比。");
        assert_eq!(notes.len(), 2);
        assert_eq!(notes[0].0, "[1]");
        assert!(notes[0].1.contains("MacKenzie"));
        assert!(find_reference_notes(&paras, "没有标记的一句话").is_empty());
    }

    #[test]
    fn stale_translation_results_rejected_by_fingerprint() {
        let sent = "第一章 海雾里的灯光";
        let fp = translation_fingerprint(sent);
        // 当前页同区间仍是原文 -> 接受
        assert!(should_accept_translation(0, 0, Some(sent), sent, fp));
        // 当前页翻页/重排后同区间变成了别的文字 -> 拒绝旧结果贴到新段上
        assert!(!should_accept_translation(0, 0, Some("完全不一样的段落内容"), sent, fp));
        // 离屏页结果只要源指纹一致即可接受入缓存
        assert!(should_accept_translation(2, 0, None, sent, fp));
        // 返回的 source 本身被改 -> 拒绝
        assert!(!should_accept_translation(0, 0, Some(sent), "被改过的源文本", fp));
    }
}


/// PDF 缩放渲染宽度策略：手势缩放中按 96px 步进减少重渲染抖动；停稳 140ms 后按 2x 显示像素密度精确高清渲染
pub fn pdf_render_width(disp_w: f32, quiet: bool) -> u32 {
    let raw = (disp_w.max(80.0) * 2.0).round() as u32;
    if quiet {
        raw.max(64)
    } else {
        (((raw + 95) / 96) * 96).max(96)
    }
}


/// 防错设计：翻译发出前先校验自定义接口必填项是否已填，返回给用户明确去哪一栏补填的人话提示
pub fn validate_translate_ready(is_custom_engine: bool, base_url: &str, model: &str) -> Result<(), String> {
    if !is_custom_engine {
        return Ok(());
    }
    if base_url.trim().is_empty() {
        return Err("还没填写翻译接口地址，请到「设置 → 翻译」填写接口地址".to_string());
    }
    if model.trim().is_empty() {
        return Err("还没填写翻译模型名称，请到「设置 → 翻译」填写模型名称".to_string());
    }
    Ok(())
}

/// 把底层英文/技术报错翻译成人话「具体原因 + 下一步怎么做」，帮助用户识别并恢复错误
pub fn friendly_translate_error(raw: &str) -> String {
    let low = raw.to_lowercase();
    if low.contains("timed out") || low.contains("timeout") || raw.contains("超时") {
        "网络连接超时：请检查网络或代理设置，然后点「重试」。".to_string()
    } else if low.contains("401") || low.contains("403") || low.contains("unauthorized") || low.contains("api key") || low.contains("api_key") || raw.contains("密钥") {
        "密钥无效或未填写：请到「设置 → 翻译」检查 API Key 后点「重试」。".to_string()
    } else if low.contains("url") || low.contains("dns") || raw.contains("接口地址") || raw.contains("域名") {
        "接口地址有误或无法连接：请到「设置 → 翻译」核对「接口地址」。".to_string()
    } else if low.contains("429") || low.contains("rate limit") || raw.contains("额度") || raw.contains("频繁") {
        "请求太频繁或额度不足：稍等十几秒再点「重试」。".to_string()
    } else if low.contains("connection") || low.contains("网络") || low.contains("connect") {
        "连不上翻译服务：请检查网络或代理，或在「设置 → 翻译」切回「免配置在线」。".to_string()
    } else {
        format!("翻译没成功（{}）：点「重试」再试一次，或在「设置 → 翻译」切换免配置在线。", crate::ui_kit::truncate_chars(raw, 40))
    }
}

#[cfg(test)]
mod translate_guard_tests {
    use super::{friendly_translate_error, validate_translate_ready};

    #[test]
    fn translate_ready_precheck_catches_missing_custom_fields() {
        assert!(validate_translate_ready(false, "", "").is_ok(), "免配置在线无需接口配置");
        assert!(validate_translate_ready(true, "", "gpt-4o").unwrap_err().contains("接口地址"));
        assert!(validate_translate_ready(true, "http://localhost:11434/v1", " ").unwrap_err().contains("模型"));
        assert!(validate_translate_ready(true, "http://localhost:11434/v1", "qwen").is_ok());
    }

    #[test]
    fn friendly_errors_explain_cause_and_action() {
        assert!(friendly_translate_error("request timed out").contains("重试"));
        assert!(friendly_translate_error("HTTP 401 Unauthorized").contains("API Key"));
        assert!(friendly_translate_error("429 Too Many Requests").contains("稍等"));
    }
}


/// 有效阅读方式（0 分页 / 1 双栏 / 2 连续滑动）：Torto ADR 不变量——双页最小列宽不足时自动退化单栏。
/// 绘制、分页宽度、翻页步长、底栏按钮文案全部调用同一个函数，保证窄窗口下绝不出半步不一致。
pub fn effective_read_layout_mode(setting_mode: u8, viewport_w: f32, show_left: bool, show_right: bool, page_compare: bool, font_size: f32) -> u8 {
    let m = setting_mode.min(2);
    if page_compare {
        return 0;
    }
    if m != 1 {
        return m;
    }
    let left_w = if show_left { 240.0 } else { 0.0 };
    let right_w = if show_right { 348.0 } else { 0.0 };
    let stage_w = (viewport_w - left_w - right_w).max(320.0);
    let max_col = (font_size * 38.0).clamp(300.0, 640.0);
    let col_cw = (((stage_w - 80.0) - 24.0) / 2.0).min(max_col);
    // 每栏不足 300pt（约 16 个 18pt 汉字）时双栏太挤，自动退回单栏
    if col_cw < 300.0 { 0 } else { 1 }
}


/// 底部居中胶囊工具组的紧凑档位（0 标准带图标、1 紧凑纯文字带语速、2 极窄精简；保证胶囊总宽不超出舞台宽度）
pub fn bottom_pill_compact_level(stage_w: f32, has_stop: bool) -> u8 {
    let extra = if has_stop { 58.0 } else { 0.0 };
    // 0 档估算总宽约 668pt（含图标、select 68、三态 3 按钮与 1px 外框留白），舞台需留 ≥36pt 两侧空隙
    if stage_w - 36.0 >= 668.0 + extra {
        0
    } else if stage_w - 36.0 >= 514.0 + extra {
        1
    } else {
        2
    }
}

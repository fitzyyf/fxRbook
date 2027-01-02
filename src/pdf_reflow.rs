//! PDF 本地文本重排（PDF reflow）纯算法：把 PDF 按物理硬换行切出的碎行合并成自然段。
//! 技术参考思想（自研实现）：Torto reflow 的「语义续接障碍 + 连字符边界」与经典版面重排（行末短行判段尾、页码/列表/标题作硬障碍）。
//! 输出保持原文字节区间 [start, end) 不改原文，渲染时把软换行显示为空格、行末断词 `-\n` 去除。

fn ends_sentence_terminal(s: &str) -> bool {
    let t = s.trim_end_matches(['"', '\'', '”', '’', '）', ')', '】', ']', '」', '』'].as_ref()).trim_end();
    t.ends_with(['.', '。', '!', '！', '?', '？', '；', ';'])
}

fn is_list_or_marker_line(t: &str) -> bool {
    let s = t.trim_start();
    if s.starts_with("- ") || s.starts_with("• ") || s.starts_with("* ") || s.starts_with("· ") || s.starts_with("— ") {
        return true;
    }
    // 数字编号列表/小节号：如 "1. "、"3.2 "、"(1)"、"（1）"、"① "
    let bytes = s.as_bytes();
    if bytes.first().map(|b| b.is_ascii_digit()).unwrap_or(false) {
        let digits = s.chars().take_while(|c| c.is_ascii_digit()).count();
        let after = &s[s.char_indices().nth(digits).map(|(i, _)| i).unwrap_or(s.len())..];
        if after.starts_with(". ") || after.starts_with(") ") || after.starts_with("、") || after.starts_with(")　") {
            return true;
        }
        // 形如 3.2 Title 的小节标题（数字后含点号接空格且整行较短）
        if after.starts_with('.') && s.len() <= 48 && !s.ends_with('.') {
            let rest = after.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.').trim();
            if rest.starts_with(' ') == false && !rest.is_empty() {
                return true;
            }
        }
    }
    if s.starts_with("（") || s.starts_with('(') {
        let inner: String = s.chars().skip(1).take_while(|c| *c != '）' && *c != ')').collect();
        if inner.chars().count() <= 3 && inner.chars().all(|c| c.is_ascii_digit() || ('一'..='十').contains(&c)) {
            return true;
        }
    }
    s.starts_with("第") && (s.contains("章") || s.contains("节") || s.contains("篇")) && s.chars().count() <= 30
}

fn is_pure_page_number(t: &str) -> bool {
    let s = t.trim();
    !s.is_empty() && s.chars().count() <= 5 && s.chars().all(|c| c.is_ascii_digit())
}

fn is_short_heading_like(t: &str, med_units: usize) -> bool {
    let n = visual_units(t);
    if n > 84 || ends_sentence_terminal(t) {
        return false;
    }
    // "Chapter 3 ..."、"1. Introduction"、"3.1 Architecture" 或较短且居中特征的中文标题
    let lower = t.to_lowercase();
    if lower.starts_with("chapter ") || lower.starts_with("part ") {
        return true;
    }
    let digits = t.chars().take_while(|c| c.is_ascii_digit() || *c == '.').count();
    let char_n = t.chars().count();
    if digits >= 1 && digits < char_n && t[digits..].starts_with(' ') && n < med_units / 2 {
        return true;
    }
    n < (med_units as f32 * 0.36) as usize && (t.starts_with("第") || !t.chars().any(|c| c == '，' || c == ' '))
}

/// 判断上一行（非空 trimmed）与下一行（非空 trimmed）是否属于同一段落应续接。
/// `prev_char_len` 为上一行字符数，`med_chars` 为当前页正文中位满行字符数（估算行宽基准）。
/// 视觉宽度单位：汉字/全角算 2，ASCII/半角算 1（中英混排统一尺度，避免按字符数把 40 字母英文当成满行）
pub fn visual_units(s: &str) -> usize {
    s.chars().map(|c| if ('\u{2E80}'..='\u{9FFF}').contains(&c) || ('\u{3000}'..='\u{FFEF}').contains(&c) { 2 } else { 1 }).sum()
}

/// 判断上一物理行与下一物理行是否属于同一段落应续接（参数 prev_line_units / med_line_units 均为视觉宽度单位）。
pub fn should_join_pdf_lines(prev: &str, next: &str, prev_line_units: usize, med_line_units: usize) -> bool {
    let p = prev.trim();
    let n = next.trim();
    if p.is_empty() || n.is_empty() {
        return false;
    }
    if is_pure_page_number(p) || is_pure_page_number(n) {
        return false;
    }
    if is_list_or_marker_line(n) || is_short_heading_like(n, med_line_units) {
        return false;
    }
    if is_list_or_marker_line(p) && p.chars().count() < 20 {
        return false;
    }
    // 英文断词连字符强续接
    if p.ends_with('-') && n.chars().next().map(|c| c.is_ascii_lowercase()).unwrap_or(false) {
        return true;
    }
    // 短行判段尾：上一物理行明显短于页面中位满行（<72%），且不以连接性标点结尾 -> 段落结束
    let short_ratio = (med_line_units as f32 * 0.72) as usize;
    let is_short_line = prev_line_units < short_ratio.max(16);
    if is_short_line && !p.ends_with(['，', ',', '、', '：', ':', '（', '(']) {
        return false;
    }
    // 英文以句末句号收尾且不足整行宽 -> 句后新段
    if p.ends_with('.') && n.chars().next().map(|c| c.is_ascii_uppercase()).unwrap_or(false) && prev_line_units < (med_line_units as f32 * 0.88) as usize {
        return false;
    }
    true
}

/// 把当前页「保留显示的非空行」序列（已排除广告行）合并为自然段字节区间。
/// 注意：仅对连续保留下来的相邻行做续接；任何被外部跳过的行已由调用方拆分为独立批次传入本函数，
/// 因此输出的每个 (start, end) 区间内部绝不包含被过滤掉的广告行字节。
pub fn merge_pdf_line_spans(lines: &[(usize, usize, String)]) -> Vec<(usize, usize)> {
    if lines.is_empty() {
        return Vec::new();
    }
    let mut lens: Vec<usize> = lines.iter().map(|(_, _, s)| visual_units(s)).filter(|n| *n >= 8).collect();
    lens.sort_unstable();
    // P75 高分位作为正文满行基准：页内即使超过一半短行（段尾/名单/标题），满行宽基准也不会被拉低
    let med_units = if lens.is_empty() { 72 } else { lens[lens.len() * 3 / 4].clamp(32, 220) };

    let mut out: Vec<(usize, usize)> = Vec::new();
    let mut cur_start = lines[0].0;
    let mut cur_end = lines[0].1;
    let mut prev_line_units = visual_units(&lines[0].2);
    let mut prev_text = lines[0].2.clone();

    for item in lines.iter().skip(1) {
        let (s, e, txt) = (item.0, item.1, &item.2);
        if should_join_pdf_lines(&prev_text, txt, prev_line_units, med_units) {
            cur_end = e;
        } else {
            out.push((cur_start, cur_end));
            cur_start = s;
            cur_end = e;
        }
        // 下一轮的“上一行”必须是紧邻的这一个物理行（绝不能累加成整段长度！）
        prev_line_units = visual_units(txt);
        prev_text = txt.clone();
    }
    out.push((cur_start, cur_end));
    out
}

/// 渲染合并段时把软换行转成自然空格并清理多余空格；行末连字符保守保留 `-` 只去换行（防把复合词拼成错词）
pub fn normalize_soft_wrap_display(raw: &str) -> String {
    let no_hyphen = raw.replace("-\n", "-").replace("- \n", "-");
    let mut out = String::with_capacity(no_hyphen.len());
    for ch in no_hyphen.chars() {
        if ch == '\n' || ch == '\r' {
            out.push(' ');
        } else if ch == ' ' {
            if !out.ends_with(' ') {
                out.push(' ');
            }
        } else {
            out.push(ch);
        }
    }
    // 不整体 trim：每个 run 的前导/尾随单空格用于把相邻句子自然隔开（句间空格不能被吞掉）
    out
}

#[cfg(test)]
mod pdf_reflow_tests {
    use super::*;

    #[test]
    fn chinese_wrapped_lines_merge_and_paragraph_end_stops() {
        let l1 = "傍晚六点海雾像一层浸了水的棉纱把青屿岛裹得严实，远处灯塔光束穿透雾气。".to_string(); // 约 34 字
        let l2 = "林晚踩着湿滑的石阶往灯塔走手里的伞被风吹得东倒西歪几乎撑不住身子往前挪".to_string(); // 约 35 字满行续接
        let l3 = "她终于停了下来。".to_string(); // 8 字短行段尾
        let l4 = "灯塔底层的铁门虚掩着里面透出一点昏黄的暖光她推开门走了进去楼道里很静".to_string(); // 约 34 字满行
        let l5 = "屋里有一股淡淡的煤油味墙上的挂钟指向六点十分秒针咔哒作响不停。".to_string(); // 下一段
        let (n1, n2, n3, n4) = (l1.len(), l2.len(), l3.len(), l4.len());
        let b2 = n1 + 1;
        let b3 = b2 + n2 + 1;
        let b4 = b3 + n3 + 1;
        let b5 = b4 + n4 + 1;
        let lines = vec![
            (0, n1, l1),
            (b2, b2 + n2, l2),
            (b3, b3 + n3, l3),
            (b4, b4 + n4, l4),
            (b5, b5 + l5.len(), l5),
        ];
        let spans = merge_pdf_line_spans(&lines);
        assert_eq!(spans.len(), 2, "前 3 物理行（满+满+短收尾）合成第 1 段，后两行为第 2 段，实际 {spans:?}");
        assert_eq!(spans[0].0, lines[0].0);
        assert_eq!(spans[0].1, lines[2].1);
        assert_eq!(spans[1].1, lines[4].1);
    }

    #[test]
    fn english_hyphen_and_lowercase_join_but_list_and_pagenum_barrier() {
        assert!(should_join_pdf_lines("The crossover phenomenon in Fig. 4.12 appears here", "at the tenth session.", 52, 60));
        assert!(should_join_pdf_lines("shows a significant improve-", "ment in accuracy across all", 26, 80));
        assert!(!should_join_pdf_lines("The method works well.", "12", 22, 60), "页码数字是硬障碍");
        assert!(!should_join_pdf_lines("Several factors matter here.", "- Another factor is cost", 30, 60), "列表项开头是硬障碍");
        let s = "improve-\nment in speed\nwith high quality";
        assert_eq!(normalize_soft_wrap_display(s), "improve-ment in speed with high quality");
    }
}

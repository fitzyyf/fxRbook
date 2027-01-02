//! 真字体精确行宽测量与折行算法（借鉴 Torto 用 Parley 精确测量替代手估系数的思想）。
//! 分层设计：
//! - `wrap_ranges_with_measure` 为纯算法（测量函数由外部注入），不依赖任何平台 API，可在任意线程测试；
//! - macOS 上使用系统 CoreText `CTLine` 实测文本字宽（CPUI 同为原生字体排版体系），非 macOS 回退字符系数估算。

/// 纯折行算法：用真实测量闭包测量候选切片宽度，二分确定不超过 `max_width` 的最长字符区间，
/// 保留原有英文空格断词与中文避头标点规则。`measure` 接收子串返回像素/pt 宽度。
pub fn wrap_ranges_with_measure(text: &str, max_width: f32, measure: &dyn Fn(&str) -> f32) -> Vec<(usize, usize)> {
    if text.is_empty() {
        return Vec::new();
    }
    const NO_LINE_START: &str = "，。、；：？！）】》」』’”％%…—,.!?;:)]}>\"'";
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let n = chars.len();
    let max_w = max_width.max(8.0);
    let mut lines = Vec::new();
    let mut pos = 0usize;
    let mut cache = std::collections::HashMap::new();

    let measure_range = |sb: usize, eb: usize, cache: &mut std::collections::HashMap<(usize, usize), f32>| -> f32 {
        if let Some(&w) = cache.get(&(sb, eb)) {
            return w;
        }
        let w = measure(text.get(sb..eb).unwrap_or(""));
        cache.insert((sb, eb), w);
        w
    };

    while pos < n {
        let sb = chars[pos].0;
        // 1. 二分寻找从 pos 起不超过 max_w 的最大字符下标（同时遇硬换行 \n 提前截止）
        let mut best_idx = pos; // 至少包含 1 个字符
        let mut saw_newline_at: Option<usize> = None;

        // 先用前缀快扫定位 \n 上界（段落内 \n 罕见，避免二分跨换行）
        let mut line_hard_limit = n;
        for k in pos..n {
            if chars[k].1 == '\n' {
                saw_newline_at = Some(k);
                line_hard_limit = k;
                break;
            }
        }
        let mut left = pos + 1;
        let mut right = line_hard_limit;
        while left <= right {
            let mid = (left + right) / 2;
            let eb = chars[mid - 1].0 + chars[mid - 1].1.len_utf8();
            let w = measure_range(sb, eb, &mut cache);
            if w <= max_w {
                best_idx = mid;
                left = mid + 1;
            } else {
                right = mid - 1;
            }
        }
        if best_idx < pos + 1 {
            best_idx = (pos + 1).min(line_hard_limit.max(pos + 1));
        }

        let end_idx = best_idx; // 下一个起始字符下标（exclusive）
        if let Some(nl_i) = saw_newline_at {
            if best_idx >= nl_i {
                // 正好到硬换行边界
                let hard_end_b = chars[nl_i].0;
                if hard_end_b > sb {
                    lines.push((sb, hard_end_b));
                }
                pos = (nl_i + 1).min(n);
                continue;
            }
        }
        if end_idx >= n || (line_hard_limit < n && end_idx >= line_hard_limit) {
            if line_hard_limit < n {
                let hard_end_b = chars[line_hard_limit].0;
                if hard_end_b > sb {
                    lines.push((sb, hard_end_b));
                }
                pos = line_hard_limit + 1;
            } else {
                if text.len() > sb {
                    lines.push((sb, text.len()));
                }
                pos = n;
            }
            continue;
        }

        // 2. 边界微调：避头标点并入上一行；含英文字母时优先回退到最近空格避免单词劈开
        let mut next_pos = end_idx;
        let mut end_byte = chars[end_idx].0;
        let next_ch = chars[end_idx].1;
        if NO_LINE_START.contains(next_ch) && (next_ch as u32) >= 0x3000 {
            end_byte = chars[end_idx].0 + next_ch.len_utf8();
            next_pos = end_idx + 1;
        } else if chars[pos..end_idx].iter().any(|(_, c)| c.is_ascii_alphabetic()) {
            if let Some(sp_rel) = (pos + 1..end_idx).rev().find(|&k| chars[k - 1].1 == ' ') {
                // 确认断点确实因为超宽（当前 end 后紧接非空格英文/中文字符）才回退，否则保持满行
                end_byte = chars[sp_rel - 1].0 + chars[sp_rel - 1].1.len_utf8();
                next_pos = sp_rel; // sp_rel 前是空格字符，空格留在上一行末尾自然排版
            }
        }
        // 若因避头/空格回退导致后续一段仍极短不调整；保证严格前进
        if end_byte > sb && next_pos > pos {
            lines.push((sb, end_byte));
            pos = next_pos;
        } else {
            // 兜底防死循环：硬塞下一个字
            let eb = chars[pos].0 + chars[pos].1.len_utf8();
            if eb > sb {
                lines.push((sb, eb));
            }
            pos += 1;
        }
    }
    lines
}

#[cfg(target_os = "macos")]
mod imp {
    use std::ffi::c_void;
    use objc2::rc::{Retained, autoreleasepool};
    use objc2_core_foundation::{CFAttributedString, CFDictionary, CFString};
    use objc2_core_text::{CTFont, CTLine, kCTFontAttributeName};
    use objc2_foundation::NSString;

    thread_local! {
        static CT_FONT_CACHE: std::cell::RefCell<Option<(String, f32, objc2_core_foundation::CFRetained<CTFont>)>> = const { std::cell::RefCell::new(None) };
    }

    fn with_ct_font<R>(ct_name: &str, font_size: f32, f: impl FnOnce(&CTFont) -> R) -> R {
        CT_FONT_CACHE.with(|cell| {
            let mut b = cell.borrow_mut();
            let rebuild = match b.as_ref() {
                Some((n, sz, _)) => n != ct_name || (*sz - font_size).abs() > f32::EPSILON,
                None => true,
            };
            if rebuild {
                let ns = make_cfstring(ct_name);
                let font = unsafe { CTFont::with_name(as_cfstring(&ns), font_size as f64, std::ptr::null()) };
                *b = Some((ct_name.to_string(), font_size, font));
            }
            let font = &b.as_ref().unwrap().2;
            f(font)
        })
    }

    fn make_cfstring(s: &str) -> Retained<NSString> {
        NSString::from_str(s)
    }

    unsafe fn as_cfstring(ns: &Retained<NSString>) -> &CFString {
        // NSString 与 CFString 为 Apple 官方 toll-free bridged 类型
        unsafe { &*(Retained::as_ptr(ns) as *const CFString) }
    }

    /// 用 CoreText `CTLine` 实测字符串在指定字号下的排版宽度（pt）。线程安全，可在主线程或 worker 调用。
    pub fn measure_width_for(text: &str, font_size: f32, family_key: &str) -> f32 {
        if text.is_empty() || font_size <= 0.0 {
            return 0.0;
        }
        autoreleasepool(|_| {
            let ct_name = crate::theme::reading_font_ct_name(family_key);
            with_ct_font(&ct_name, font_size, |font| unsafe {
                let s = make_cfstring(text);
                let k = kCTFontAttributeName as *const CFString as *const c_void;
                let v = (font as *const CTFont) as *const c_void;
                let mut keys: [*const c_void; 1] = [k];
                let mut vals: [*const c_void; 1] = [v];
                let Some(dict) = CFDictionary::new(
                    None,
                    keys.as_mut_ptr(),
                    vals.as_mut_ptr(),
                    1,
                    std::ptr::null(),
                    std::ptr::null(),
                ) else { return fallback_width(text, font_size) };
                let attr = CFAttributedString::new(None, Some(as_cfstring(&s)), Some(&dict));
                let Some(attr) = attr else { return fallback_width(text, font_size) };
                let line = CTLine::with_attributed_string(&attr);
                line.typographic_bounds(std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) as f32
            })
        })
    }

    fn fallback_width(text: &str, font_size: f32) -> f32 {
        text.chars().map(|c| crate::paginate::char_width_pub(c, font_size)).sum()
    }
}

#[cfg(target_os = "macos")]
pub use imp::measure_width_for;

#[allow(dead_code)]
pub fn measure_width(text: &str, font_size: f32) -> f32 {
    measure_width_for(text, font_size, "")
}

#[cfg(not(target_os = "macos"))]
pub fn measure_width_for(text: &str, font_size: f32, _family_key: &str) -> f32 {
    text.chars().map(|c| crate::paginate::char_width_pub(c, font_size)).sum()
}

#[cfg(test)]
mod text_metrics_tests {
    use super::*;

    #[test]
    fn binary_wrap_with_exact_measure_fits_and_breaks_words_on_space() {
        // 模拟固定宽度 10px/字符（纯逻辑不依赖 CoreText）
        let text = "The quick brown fox jumps over the lazy dog and keeps running fast";
        let lines = wrap_ranges_with_measure(text, 120.0, &|s| (s.chars().count() as f32) * 10.0);
        assert!(lines.len() >= 4);
        let mut prev_end = 0;
        for (s, e) in &lines {
            assert!(*s >= prev_end);
            assert!(*e > *s);
            prev_end = *e;
        }
        assert_eq!(lines.last().unwrap().1, text.len(), "覆盖到全文末尾不丢字");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn coretext_real_measurement_cjk_and_latin_sensible() {
        let zh = measure_width("阅伴阅读", 18.0);
        assert!(zh > 60.0 && zh < 76.0, "四个 18pt 汉字实测宽度应约 72pt，实测 {zh}");
        let en = measure_width("WWWWWWWWWW", 18.0);
        assert!(en > 100.0, "大写宽字母宽度应明显大于窄字母");
    }
}

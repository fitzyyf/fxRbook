//! 书源广告与乱贴杂质清洗（保守规则、不改原书文件、可逆可预览）。
//! 设计铁律：
//! 1. 绝不因“含网址”或“出现多次”单独删段（技术书引用 URL、章首名言署名、版权页出版社信息都要保留）；
//! 2. 只命中强广告话术组合、社交账号 ID 引流、重复网址水印（出现 ≥3 次或邻页窗口 ≥3 页重复）才剔除；
//! 3. EPUB 清洗通过“清空广告块文本”保留 blocks 长度与 block_index 不变 —— 阅读锚点 (chapter, block_index) 稳定，
//!    关闭过滤立即从 raw_chapters 原副本无损恢复，分页/朗读/翻译/搜索同步干净。

use std::collections::HashMap;

use crate::model::{BlockKind, Chapter};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilteredAdItem {
    pub where_label: String, // 章节标题或 PDF 页
    pub reason: String,      // 人话原因
    pub excerpt: String,     // 原文摘录（便于核对误删）
}

/// 判断字符串是否属于“整行基本只有一个裸网址”（不含汉字正文，长度 ≤ 110）
pub fn is_bare_url_line(text: &str) -> bool {
    let t = text.trim().replace('：', ":");
    if t.is_empty() || t.chars().count() > 110 {
        return false;
    }
    let compact: String = t.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)) {
        return false;
    }
    compact.starts_with("http://") || compact.starts_with("https://") || compact.starts_with("www.")
}

fn normalize_for_match(raw: &str) -> String {
    let t = raw.replace("微-信", "微信").replace("微_信", "微信").replace("威信", "微信").replace('：', ":");
    t.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_lowercase()
}

/// 冒号后紧跟至少 5 位连续账号字符（字母数字下划线连字符）——典型引流号特征，如 微信:gaiword
fn has_account_id_after(colon_key: &str, lower_compact: &str) -> bool {
    let mut start = 0usize;
    while let Some(pos) = lower_compact[start..].find(colon_key) {
        let after = start + pos + colon_key.len();
        let mut cnt = 0usize;
        for ch in lower_compact[after..].chars() {
            if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
                cnt += 1;
            } else {
                break;
            }
        }
        if cnt >= 5 {
            return true;
        }
        start = after;
    }
    false
}

/// 统一纯判定函数：若该行/该短块是书源广告或杂质返回人话原因，否则 None。
/// `repeat_count` 为该裸网址行在上下文（全书或邻页窗口）中出现的次数（非网址行传 0 即可）。
pub fn classify_ad_line(text: &str, repeat_count: usize, custom_words: &[String]) -> Option<&'static str> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    let chars_n = t.chars().count();
    let norm = normalize_for_match(t);

    // 0. 用户自定义屏蔽词（仅作用于 ≤160 字短段，词长至少 2 字符，防误删整段长正文）
    for w in custom_words {
        let wt = w.trim();
        if wt.chars().count() >= 2 && chars_n <= 160 && t.to_lowercase().contains(&wt.to_lowercase()) {
            return Some("自定义屏蔽词");
        }
    }

    // A1. 明确微信/QQ账号 ID 引流（如 微-信：gaiword、微信号:xxx、QQ群:12345）
    if chars_n <= 220 {
        if has_account_id_after("微信:", &norm)
            || has_account_id_after("微信号:", &norm)
            || has_account_id_after("qq群:", &norm)
            || has_account_id_after("qq群号:", &norm)
        {
            return Some("微信号/群号引流");
        }
        // 盗版站绕审“加小编微信 / 加微信领书”话术（需伴随福利/电子书/资源/群词，或含公众号名称）
        if (norm.contains("免费电子书") && (norm.contains("加") || norm.contains("关注") || norm.contains("领取")))
            || norm.contains("公众号名称")
            || (norm.contains("加小编") && norm.contains("微信") && chars_n <= 150)
        {
            return Some("公众号/加群引流");
        }
    }

    // B. 扫码下载 APP 推广（如 扫码下载“湛庐阅读”APP…获取更多精彩内容；不误伤正文“扫描二维码看公式”）
    if chars_n <= 120 && norm.contains("扫码") && (norm.contains("下载") || norm.contains("获取")) && (norm.contains("app") || norm.contains("客户端")) {
        return Some("App 扫码推广");
    }

    // C. 盗版站域名提示与章节未完跳转话术（限 ≤110 字短块；不碰“本书首发于起点中文网”类正常版权出处）
    if chars_n <= 110 {
        const STRONG_SITE_PHRASES: [&str; 18] = [
            "首发域名", "本站域名", "备用域名", "最新域名", "域名请牢记", "请记住本书",
            "最新章节请", "最新章节更新地址", "本章未完请点击下一页", "本章未完,请点击下一页",
            "请点击下一页继续阅读", "点击下一页继续阅读", "天才一秒记住", "记住本站网址",
            "本书最新网址", "最新章节更新网站", "全本txt下载", "广告位招租",
        ];
        if STRONG_SITE_PHRASES.iter().any(|p| norm.contains(*p)) {
            return Some("盗版站跳转话术");
        }
        if (norm.contains("本书网址:") || norm.contains("本书地址:") || norm.contains("最新网址:")) && (norm.contains("http") || norm.contains("www.")) {
            return Some("网址导流信息");
        }
        if norm.contains("无弹窗") && (norm.contains("小说") || norm.contains("阅读网")) {
            return Some("无弹窗站推广");
        }
        if (norm.contains("z-library") || norm.contains("z-lib.sk") || norm.contains("1lib.sk") || norm.contains("b-ok.cc"))
            && chars_n <= 60
            && (norm.contains("http") || norm.contains("www.") || norm.contains("downloaded") || norm.contains("source"))
        {
            return Some("书源网址水印");
        }
        // SSRN 每页重复下载水印短行
        if norm.starts_with("electroniccopyavailableat:") {
            return Some("每页重复下载水印");
        }
    }

    // D. 跨页重复 ≥3 次的纯裸网址行（页眉页脚网址水印；只出现一次的参考文献 URL 绝不删）
    if repeat_count >= 3 && is_bare_url_line(t) {
        return Some("跨页重复网址水印");
    }

    None
}

fn url_key(line: &str) -> String {
    line.trim().replace('：', ":").chars().filter(|c| !c.is_whitespace()).collect::<String>().to_lowercase()
}

fn excerpt_of(s: &str) -> String {
    let t = s.trim();
    if t.chars().count() <= 88 { t.to_string() } else { format!("{}…", t.chars().take(88).collect::<String>()) }
}

/// 清洗 EPUB 章节：**保持每章 blocks 数组长度与 block_index 完全不变**（广告块 text 置空，由分页器跳过）。
/// 内含换行的块逐行过滤（嵌在正文块里的广告行剥掉，正文行保留）。
pub fn clean_epub_chapters(raw: &[Chapter], enabled: bool, custom_words: &[String]) -> (Vec<Chapter>, Vec<FilteredAdItem>) {
    if !enabled {
        return (raw.to_vec(), Vec::new());
    }
    // 1. 统计全书纯裸网址行出现次数（区分跨章重复水印 vs 单次参考文献）
    let mut url_counts: HashMap<String, usize> = HashMap::new();
    for ch in raw {
        for b in &ch.blocks {
            for line in b.text.lines() {
                if is_bare_url_line(line) {
                    *url_counts.entry(url_key(line)).or_insert(0) += 1;
                }
            }
        }
    }

    let mut out = raw.to_vec();
    let mut report = Vec::new();
    for (ci, ch) in raw.iter().enumerate() {
        for (bi, b) in ch.blocks.iter().enumerate() {
            if matches!(b.kind, BlockKind::Heading(_)) || b.text.trim().is_empty() {
                continue;
            }
            if !b.text.contains('\n') {
                let line = b.text.trim();
                let cnt = if is_bare_url_line(line) { url_counts.get(&url_key(line)).copied().unwrap_or(0) } else { 0 };
                if let Some(reason) = classify_ad_line(line, cnt, custom_words) {
                    report.push(FilteredAdItem {
                        where_label: format!("第{}章 · {}", ci + 1, excerpt_of(&ch.title)),
                        reason: reason.to_string(),
                        excerpt: excerpt_of(line),
                    });
                    out[ci].blocks[bi].text.clear();
                }
            } else {
                // 多行块逐行剥广告：保留正文行，只剔除命中的广告短行
                let mut kept = Vec::new();
                let mut changed = false;
                for line in b.text.split('\n') {
                    let t = line.trim();
                    if t.is_empty() { continue; }
                    let cnt = if is_bare_url_line(t) { url_counts.get(&url_key(t)).copied().unwrap_or(0) } else { 0 };
                    if let Some(reason) = classify_ad_line(t, cnt, custom_words) {
                        report.push(FilteredAdItem {
                            where_label: format!("第{}章 · {}", ci + 1, excerpt_of(&ch.title)),
                            reason: reason.to_string(),
                            excerpt: excerpt_of(t),
                        });
                        changed = true;
                    } else {
                        kept.push(t);
                    }
                }
                if changed {
                    out[ci].blocks[bi].text = if kept.is_empty() { String::new() } else { kept.join("\n") };
                }
            }
        }
    }
    (out, report)
}

/// 在给定邻页文本集合中，统计某个纯裸网址行在多少个不同页面出现过（PDF 页眉页脚网址水印检测）
pub fn count_pages_with_bare_url(page_texts: &[&str], line: &str) -> usize {
    if !is_bare_url_line(line) {
        return 0;
    }
    let target = url_key(line);
    page_texts.iter().filter(|t| t.lines().any(|l| is_bare_url_line(l) && url_key(l) == target)).count()
}

#[cfg(test)]
mod ad_clean_unit_tests {
    use super::*;

    #[test]
    fn catches_real_gaiword_and_app_ads_but_keeps_copyright_and_translator_prose() {
        let gai = "如果你不知道读什么书或者想获得更多免费电子书请加小编微-信：gaiword 小编也和结交一些喜欢读书的朋友 或者关注小编个人微-信公众号名称：互联网分享社区";
        assert!(classify_ad_line(gai, 0, &[]).is_some(), "真实抓到的 gaiword 引流广告必须命中");
        let app_ad = "扫码下载“湛庐阅读”APP，搜索“模型思维”，获取更多精彩内容。";
        assert_eq!(classify_ad_line(app_ad, 0, &[]), Some("App 扫码推广"));
        assert!(classify_ad_line("请记住本书首发域名：www.xxx123.com", 0, &[]).is_some());
        assert!(classify_ad_line("本章未完，请点击下一页继续阅读！", 0, &[]).is_some());

        // 绝不能误伤的正常内容（全部取自真实书样本）
        let keep_cases = [
            "作者授权湛庐文化（Cheers Publishing）作中国大陆（地区）电子版发行（限简体中文）",
            "版权所有·侵权必究",
            "这本书，是我翻译的第二本佩奇的著作。佩奇的书，简洁而丰富。感谢湛庐文化和简学给我这个机会。",
            "（4）“爱尔法鲁酒吧问题”最早由经济学家提出，他的著作《复杂经济学》中文简体字版已由湛庐文化策划出版。——编者注",
            "—Doug McIlroy",
            "这两个独立的项目通常被一并使用。cdrtools是一组刻盘工具，其项目网站为＜http：//www.xcdroast.org/＞",
            "扫码在页面上查看对应的公式推导过程。", // 扫码但非下载 APP 推广
            "如果你不知道读什么书，可以多逛逛书店。", // 包含相似词根但不是引流话术
        ];
        for k in keep_cases {
            assert_eq!(classify_ad_line(k, 1, &[]), None, "正常正文不得误判为广告：{k}");
        }
    }

    #[test]
    fn repeated_bare_url_watermark_removed_single_reference_kept() {
        let ref_url = "https://arxiv.org/abs/2210.03629";
        assert_eq!(classify_ad_line(ref_url, 1, &[]), None, "只出现一次的参考文献链接保留");
        let wm = "https://personal.ntu.edu.sg/nprivault/indext.html";
        assert!(classify_ad_line(wm, 5, &[]).is_some(), "跨页出现 5 次的纯网址页眉水印删除");
        assert!(classify_ad_line("Electronic copy available at: https://ssrn.com/abstract=3247865", 0, &[]).is_some());
    }

    #[test]
    fn custom_words_only_filter_short_blocks() {
        let words = vec!["乱贴小尾巴".to_string(), "一".to_string()]; // 单字词忽略防误伤
        assert!(classify_ad_line("本节末尾附带一句乱贴小尾巴推广信息", 0, &words).is_some());
        let long_prose = format!("{}乱贴小尾巴{}", "这是一个很长的正文段落。".repeat(20), "");
        assert_eq!(classify_ad_line(&long_prose, 0, &words), None, "超过 160 字长正文段不被自定义词整段删除");
        assert_eq!(classify_ad_line("只是一个一的短句。", 0, &words), None, "单字符屏蔽词忽略防灾难性误删");
    }

    #[test]
    fn epub_clean_keeps_block_indices_and_recovers_when_disabled() {
        let raw = vec![Chapter {
            id: "c1".into(), title: "第一章".into(),
            blocks: vec![
                crate::model::Block::heading(1, "第一章 测试"),
                crate::model::Block::para("正常的正文第一段，内容完整。"),
                crate::model::Block::para("请加小编微-信：abc12345 领免费电子书资源"),
                crate::model::Block::para("正文第二段带换行\n加微信:xyz9999 进读书群\n第三句正文继续"),
            ],
        }];
        let (cleaned, report) = clean_epub_chapters(&raw, true, &[]);
        assert_eq!(cleaned.len(), 1);
        assert_eq!(cleaned[0].blocks.len(), raw[0].blocks.len(), "blocks 长度不变，锚点索引不漂移");
        assert_eq!(cleaned[0].blocks[2].text, "", "整段广告被清空由分页器跳过");
        assert!(cleaned[0].blocks[3].text.contains("第三句正文继续") && !cleaned[0].blocks[3].text.contains("xyz9999"), "多行块只剥广告行保留正文行");
        assert!(report.len() >= 2);
        // 关闭过滤无损还原
        let (off, r_off) = clean_epub_chapters(&raw, false, &[]);
        assert_eq!(off, raw);
        assert!(r_off.is_empty());
    }
}

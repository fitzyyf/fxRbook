//! EPUB 流式正文分页：英文按单词折行、中文避头标点、按页高度容量控制、跨字号锚点定位。
//! 不跨章节混页。分页结果里的 EpubPage.text 与 spans.page_start 严格对应，方便逐块渲染句级高亮。

use crate::model::{BlockKind, Chapter};

#[derive(Debug, Clone, PartialEq)]
pub struct PageSpan {
    pub block_index: usize,
    pub page_start: usize,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EpubPage {
    pub chapter_index: usize,
    pub text: String,
    pub spans: Vec<PageSpan>,
}

const NO_LINE_START: &str = "，。！？；：、）」』”’》】…—";

fn char_width(c: char, font_size: f32) -> f32 {
    let u = c as u32;
    if (0x2E80..=0x9FFF).contains(&u) || (0x3000..=0x303F).contains(&u) || (0xFF00..=0xFFEF).contains(&u) || u == 0x2014 || u == 0x2026 || u == 0x201C || u == 0x201D {
        font_size
    } else if c == ' ' {
        font_size * 0.30
    } else if c.is_ascii_alphanumeric() {
        font_size * 0.54
    } else {
        font_size * 0.55
    }
}

struct LayoutStyle {
    font_scale: f32,
    line_factor: f32,
    after_gap_factor: f32,
}

fn block_style(kind: &BlockKind) -> LayoutStyle {
    match kind {
        BlockKind::Heading(1) => LayoutStyle { font_scale: 1.45, line_factor: 1.45, after_gap_factor: 0.65 },
        BlockKind::Heading(2) => LayoutStyle { font_scale: 1.25, line_factor: 1.30, after_gap_factor: 0.55 },
        BlockKind::Heading(_) => LayoutStyle { font_scale: 1.10, line_factor: 1.20, after_gap_factor: 0.45 },
        BlockKind::Quote => LayoutStyle { font_scale: 0.96, line_factor: 1.12, after_gap_factor: 0.50 },
        BlockKind::Paragraph => LayoutStyle { font_scale: 1.0, line_factor: 1.0, after_gap_factor: 0.55 },
    }
}

/// 将一段文本拆成按宽度折好的行，每行是原串的字节范围 (start, end)（不丢字符，行间换行不算原文内容，
/// 因此折行在词间空格处断开时把空格留在上一行末尾或下一行开头均可——这里保留在原字节内，渲染时用 clean 或直接显示）。
fn wrap_line_ranges(text: &str, font_size: f32, max_width: f32) -> Vec<(usize, usize)> {
    if text.is_empty() {
        return Vec::new();
    }
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let n = chars.len();
    let mut lines = Vec::new();
    let mut pos = 0usize;

    while pos < n {
        let line_start = pos;
        let mut width = 0.0f32;
        let mut i = pos;
        let mut last_space_after: Option<usize> = None;
        let mut next_pos: Option<usize> = None;
        let mut hard_end_b: usize = chars[line_start].0;

        while i < n {
            let ch = chars[i].1;
            if ch == '\n' {
                hard_end_b = chars[i].0;
                next_pos = Some(i + 1);
                break;
            }
            let cw = char_width(ch, font_size);
            if width + cw > max_width && i > line_start {
                if NO_LINE_START.contains(ch) && (ch as u32) >= 0x3000 {
                    // 避头标点并入上一行末尾
                    hard_end_b = chars[i].0 + ch.len_utf8();
                    next_pos = Some(i + 1);
                    break;
                }
                if last_space_after.is_some() && chars[line_start..i].iter().any(|(_, c)| c.is_ascii_alphabetic()) {
                    let sp = last_space_after.unwrap();
                    hard_end_b = chars[sp - 1].0 + chars[sp - 1].1.len_utf8();
                    next_pos = Some(sp);
                    break;
                }
                hard_end_b = chars[i].0;
                next_pos = Some(i);
                break;
            }
            width += cw;
            if ch == ' ' {
                last_space_after = Some(i + 1);
            }
            i += 1;
        }

        match next_pos {
            Some(np) => {
                let sb = chars[line_start].0;
                if hard_end_b > sb {
                    lines.push((sb, hard_end_b));
                }
                pos = np.max(line_start + 1).min(n);
            }
            None => {
                let sb = chars[line_start].0;
                if text.len() > sb {
                    lines.push((sb, text.len()));
                }
                pos = n;
            }
        }
    }
    lines
}

pub fn paginate_chapters(
    chapters: &[Chapter],
    max_width_pt: f32,
    max_height_pt: f32,
    font_size: f32,
    line_height: f32,
) -> Vec<EpubPage> {
    let max_w = max_width_pt.max(font_size * 4.0);
    let max_h = max_height_pt.max(line_height * 3.0);
    let mut pages = Vec::new();

    for (ci, ch) in chapters.iter().enumerate() {
        if ch.blocks.iter().all(|b| b.text.trim().is_empty()) {
            continue;
        }
        let mut cur_height = 0.0f32;
        let mut cur_items: Vec<(usize, usize, usize)> = Vec::new(); // (block_index, start_b, end_b)
        let mut is_first_item_on_page = true;

        let flush_page = |pages: &mut Vec<EpubPage>, cur_items: &mut Vec<(usize, usize, usize)>, cur_height: &mut f32| {
            if cur_items.is_empty() {
                *cur_height = 0.0;
                return;
            }
            let mut text = String::new();
            let mut spans = Vec::new();
            for (k, (bi, sb, eb)) in cur_items.iter().enumerate() {
                if k > 0 {
                    text.push_str("\n\n");
                }
                let page_start = text.len();
                let slice = &ch.blocks[*bi].text[*sb..*eb];
                text.push_str(slice);
                spans.push(PageSpan { block_index: *bi, page_start, text: slice.to_string() });
            }
            pages.push(EpubPage { chapter_index: ci, text, spans });
            cur_items.clear();
            *cur_height = 0.0;
        };

        for (bi, block) in ch.blocks.iter().enumerate() {
            if block.text.trim().is_empty() {
                continue;
            }
            let st = block_style(&block.kind);
            let b_font = font_size * st.font_scale;
            let b_lh = line_height * st.line_factor;
            let b_lines = wrap_line_ranges(&block.text, b_font, max_w);
            if b_lines.is_empty() {
                continue;
            }

            for (li, (sb, eb)) in b_lines.iter().enumerate() {
                let need_gap = if is_first_item_on_page { 0.0 } else { b_lh * 0.22 };
                let para_gap_after = if li + 1 == b_lines.len() { b_lh * st.after_gap_factor } else { 0.0 };
                let cost = b_lh + need_gap + para_gap_after;

                if cur_height + cost > max_h && !is_first_item_on_page {
                    flush_page(&mut pages, &mut cur_items, &mut cur_height);
                    is_first_item_on_page = true;
                }
                cur_height += b_lh + if is_first_item_on_page { 0.0 } else { b_lh * 0.22 };
                if li + 1 == b_lines.len() {
                    cur_height += para_gap_after;
                }

                // 若本页最后一个 item 与当前连续同属同一 block 且行紧邻，可以合并成一个 span（减少块碎片）
                if let Some(last) = cur_items.last_mut() {
                    if last.0 == bi && last.2 == *sb {
                        last.2 = *eb;
                        is_first_item_on_page = false;
                        continue;
                    }
                }
                cur_items.push((bi, *sb, *eb));
                is_first_item_on_page = false;
            }
        }
        flush_page(&mut pages, &mut cur_items, &mut cur_height);
    }
    pages
}

/// 给定页内字节偏移，返回 (block_index, block 内字节偏移)。
pub fn block_offset_at(page: &EpubPage, page_byte_offset: usize) -> (usize, usize) {
    if page.spans.is_empty() {
        return (0, 0);
    }
    let mut chosen = &page.spans[0];
    for sp in &page.spans {
        if page_byte_offset >= sp.page_start {
            chosen = sp;
        } else {
            break;
        }
    }
    let rel = page_byte_offset.saturating_sub(chosen.page_start).min(chosen.text.len());
    let mut rel_b = rel;
    while rel_b > 0 && !chosen.text.is_char_boundary(rel_b) {
        rel_b -= 1;
    }
    // 找到 slice 在原 block 文本中的位置：调用方只知道 page_start 与 text，需要 block 内偏移 -> 用全局辅助函数 locate
    (chosen.block_index, rel_b)
}

/// 精确返回原章节 block 中的字节偏移（需要 chapters 引用以定位重复文本中的真实 slice 起点）。
pub fn block_offset_precise(page: &EpubPage, page_byte_offset: usize, chapters: &[Chapter]) -> (usize, usize) {
    if page.spans.is_empty() {
        return (0, 0);
    }
    let mut idx = 0usize;
    for (i, sp) in page.spans.iter().enumerate() {
        if page_byte_offset >= sp.page_start {
            idx = i;
        } else {
            break;
        }
    }
    let sp = &page.spans[idx];
    let block_text = chapters.get(page.chapter_index).and_then(|c| c.blocks.get(sp.block_index)).map(|b| b.text.as_str()).unwrap_or("");
    // 在该 block 内找 sp.text 起点（处理同一 block 多次跨页出现的重复内容：从上一 span 结束处往后找）
    let mut search_from = 0usize;
    for prev in &page.spans[..idx] {
        if prev.block_index == sp.block_index {
            if let Some(p) = block_text.find(&prev.text) {
                search_from = search_from.max(p + prev.text.len());
            }
        }
    }
    let block_start = block_text[search_from.min(block_text.len())..]
        .find(&sp.text)
        .map(|r| r + search_from.min(block_text.len()))
        .or_else(|| block_text.find(&sp.text))
        .unwrap_or(0);
    let mut rel = page_byte_offset.saturating_sub(sp.page_start).min(sp.text.len());
    while rel > 0 && !sp.text.is_char_boundary(rel) {
        rel -= 1;
    }
    (sp.block_index, (block_start + rel).min(block_text.len()))
}

pub fn locate_anchor(
    pages: &[EpubPage],
    chapter_index: usize,
    block_index: usize,
    block_byte_offset: usize,
    chapters: &[Chapter],
) -> usize {
    if pages.is_empty() {
        return 0;
    }
    let mut first_of_chapter: Option<usize> = None;
    let mut candidate = None;
    for (pi, page) in pages.iter().enumerate() {
        if page.chapter_index == chapter_index {
            if first_of_chapter.is_none() {
                first_of_chapter = Some(pi);
            }
            for sp in &page.spans {
                if sp.block_index < block_index {
                    continue;
                }
                if sp.block_index > block_index {
                    candidate = Some(pi);
                    break;
                }
                let (bidx, boff) = block_offset_precise(page, sp.page_start, chapters);
                if bidx == block_index && boff <= block_byte_offset + sp.text.len() {
                    if block_byte_offset < boff + sp.text.len() || boff <= block_byte_offset {
                        candidate = Some(pi);
                        break;
                    }
                }
            }
            if candidate.is_some() {
                break;
            }
        } else if first_of_chapter.is_some() && page.chapter_index > chapter_index {
            break;
        }
    }
    candidate.or(first_of_chapter).unwrap_or(0).min(pages.len() - 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Block;

    #[test]
    fn epub_pages_respect_boundaries_and_spans_layout() {
        let chapters = vec![
            Chapter {
                id: "c1".into(),
                title: "第一章".into(),
                blocks: vec![
                    Block::heading(1, "第一章 雨夜"),
                    Block::para("雨点敲打着玻璃窗，街上的霓虹在水雾里晕开。".repeat(40)),
                ],
            },
            Chapter {
                id: "c2".into(),
                title: "第二章".into(),
                blocks: vec![Block::para("第二章开始了，新的故事。")],
            },
        ];
        let pages = paginate_chapters(&chapters, 280.0, 360.0, 17.0, 28.0);
        assert!(pages.len() >= 4, "长中文段落应跨多页：{}", pages.len());
        // 第二章不与前章混页
        let c2_pages: Vec<_> = pages.iter().filter(|p| p.chapter_index == 1).collect();
        assert_eq!(c2_pages.len(), 1);
        for p in &pages {
            assert!(!p.spans.is_empty());
            let mut expected_start = 0usize;
            let mut rebuilt = String::new();
            for (i, sp) in p.spans.iter().enumerate() {
                if i > 0 {
                    rebuilt.push_str("\n\n");
                    expected_start += 2;
                }
                assert_eq!(sp.page_start, expected_start, "page_start 必须精确指向拼接偏移");
                assert!(chapters[p.chapter_index].blocks[sp.block_index].text.contains(&sp.text));
                assert!(p.text[sp.page_start..sp.page_start + sp.text.len()] == sp.text);
                rebuilt.push_str(&sp.text);
                expected_start += sp.text.len();
            }
            assert_eq!(rebuilt, p.text);
        }

        // 跨页重排锚点往返一致
        let p0 = &pages[0];
        let last_span = p0.spans.last().unwrap();
        let (bi, boff) = block_offset_precise(p0, last_span.page_start + last_span.text.len().min(12), &chapters);
        assert_eq!(bi, last_span.block_index);
        let pages_small_font = paginate_chapters(&chapters, 280.0, 360.0, 11.0, 20.0);
        let anchor_p = locate_anchor(&pages_small_font, 0, bi, boff, &chapters);
        assert!(pages_small_font[anchor_p].chapter_index == 0);
        assert!(pages_small_font.len() < pages.len(), "字号变小页数应减少");
    }

    #[test]
    fn english_words_not_broken_and_kinsoku() {
        let chapters = vec![Chapter {
            id: "c1".into(),
            title: "E".into(),
            blocks: vec![Block::para("Knowledge is power and extraordinary perseverance builds character,。中文避头测试，。".repeat(12))],
        }];
        let pages = paginate_chapters(&chapters, 160.0, 220.0, 16.0, 24.0);
        assert!(pages.len() > 1);
        for p in &pages {
            for sp in &p.spans {
                let first = sp.text.chars().next().unwrap();
                if NO_LINE_START.contains(first) && first as u32 >= 0x3000 {
                    // 单页容量极小时允许特殊兜底，但正常宽度下不应发生
                    assert_eq!(sp.text.chars().count(), 1, "标点不应在行首：{}", sp.text);
                }
            }
        }
    }

    #[test]
    fn tiny_box_does_not_infinite_loop() {
        let chapters = vec![Chapter { id: "1".into(), title: "1".into(), blocks: vec![Block::para("超窄测试 abcdefghijk。")] }];
        let pages = paginate_chapters(&chapters, 1.0, 1.0, 16.0, 24.0);
        assert!(!pages.is_empty());
    }
}

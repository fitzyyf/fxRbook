//! 统一书籍会话层：将 PDF 与 EPUB 归一成当前页文本、段落区间、目录目标页、封面与阅读锚点。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use cpui::Bitmap;

use crate::model::{BlockKind, BookFormat};
use crate::paginate::{self, EpubPage};
use crate::pdf_engine::PdfEngine;

#[derive(Debug, Clone)]
pub struct TocEntry {
    pub title: String,
    pub page: usize,
    pub chapter_index: usize,
    pub depth: usize,
}

#[derive(Debug, Clone)]
pub struct ParaSpan {
    /// 在 PageSnapshot.text 中的起始字节偏移
    pub start: usize,
    pub end: usize,
    pub kind: BlockKind,
    pub block_index: usize,
}

#[derive(Debug, Clone)]
pub struct PageSnapshot {
    pub page_index: usize,
    pub page_count: usize,
    pub text: String,
    pub paras: Vec<ParaSpan>,
}

struct EpubInner {
    book: crate::epub::EpubBook,
    raw_chapters: Vec<crate::model::Chapter>,
    pages: Vec<EpubPage>,
    layout_key: (i32, i32, i32, i32, u64),
    font_family: String,
    last_box: (f32, f32, f32, f32), // (font_size, line_ratio, content_w, content_h)
    ad_enabled: bool,
    ad_custom_words: Vec<String>,
    ad_filtered_items: Vec<crate::ad_clean::FilteredAdItem>,
}

struct PdfInner {
    pdf_reflow: bool,
    ad_enabled: bool,
    ad_custom_words: Vec<String>,
    ad_scanned_pages: std::collections::HashSet<usize>,
    ad_total_removed: usize,
    ad_samples: Vec<crate::ad_clean::FilteredAdItem>,
    engine: PdfEngine,
    native_texts: HashMap<usize, String>,
    ocr_texts: HashMap<usize, String>,
    cpui_cache: HashMap<(usize, u32), cpui::Bitmap>,
}

enum Inner {
    Epub(EpubInner),
    Pdf(PdfInner),
}

pub struct BookSession {
    pub path: PathBuf,
    pub format: BookFormat,
    pub title: String,
    pub author: String,
    pub language_hint: String,
    pub toc: Vec<TocEntry>,
    pub cover: Option<Bitmap>,
    inner: Inner,
}

impl BookSession {
    pub fn current_font_family_key(&self) -> String {
        match &self.inner { Inner::Epub(e) => e.font_family.clone(), _ => String::new() }
    }
    pub fn open(path: &Path, font_size: f32, line_ratio: f32) -> Result<Self, String> {
        let fmt = BookFormat::from_path(path).ok_or_else(|| "只支持 PDF 或 EPUB 文件".to_string())?;
        match fmt {
            BookFormat::Epub => {
                let mut book = crate::epub::open_epub(path)?;
                let raw_chapters = book.chapters.clone();
                // 默认开启保守广告过滤（可用 set_ad_filter 按用户设置覆写；从 raw_chapters 重算无损可逆）
                let (cleaned_ch, ad_items) = crate::ad_clean::clean_epub_chapters(&raw_chapters, true, &[]);
                book.chapters = cleaned_ch;
                let cover = decode_cover(book.cover_bytes.as_deref());
                let layout_key = layout_key(font_size, line_ratio, 640.0, 780.0, "");
                let (fs, lh) = epub_font_and_line(font_size, line_ratio);
                let pages = paginate::paginate_chapters_for(&book.chapters, 640.0, 780.0, fs, lh, "");
                let toc = build_epub_toc(&book, &pages);
                Ok(Self {
                    path: path.to_path_buf(),
                    format: fmt,
                    title: book.title.clone(),
                    author: book.author.clone(),
                    language_hint: book.language.clone(),
                    toc,
                    cover,
                    inner: Inner::Epub(EpubInner { book, raw_chapters, pages: if pages.is_empty() { vec![EpubPage { chapter_index: 0, text: String::new(), spans: Vec::new() }] } else { pages }, layout_key, font_family: String::new(), last_box: (font_size, line_ratio, 640.0, 780.0), ad_enabled: true, ad_custom_words: Vec::new(), ad_filtered_items: ad_items }),
                })
            }
            BookFormat::Pdf => {
                let mut engine = PdfEngine::open(path)?;
                // 预读首页只用原生文本，绝不触发同步 OCR（OCR 统一交给后台工作线程）
                let _ = engine.native_text(0);
                let cover = engine.render_page(0, 220).and_then(|b| b.to_cpui());
                let toc = engine
                    .toc
                    .iter()
                    .enumerate()
                    .map(|(i, t)| TocEntry { title: t.title.clone(), page: t.page.min(engine.page_count.saturating_sub(1)), chapter_index: i, depth: t.depth })
                    .collect();
                Ok(Self {
                    path: path.to_path_buf(),
                    format: fmt,
                    title: engine.title.clone(),
                    author: engine.author.clone(),
                    language_hint: String::new(),
                    toc,
                    cover,
                    inner: Inner::Pdf(PdfInner { pdf_reflow: true, ad_enabled: true, ad_custom_words: Vec::new(), ad_scanned_pages: std::collections::HashSet::new(), ad_total_removed: 0, ad_samples: Vec::new(), engine, native_texts: HashMap::new(), ocr_texts: HashMap::new(), cpui_cache: HashMap::new() }),
                })
            }
        }
    }

    pub fn page_count(&self) -> usize {
        match &self.inner {
            Inner::Epub(e) => e.pages.len().max(1),
            Inner::Pdf(p) => p.engine.page_count,
        }
    }

    /// 若 EPUB 版式参数变化则重排，返回 true。
    pub fn ensure_layout(&mut self, font_size: f32, line_ratio: f32, content_w: f32, content_h: f32) -> bool {
        let cur_fam = self.current_epub_font_family();
        self.ensure_layout_for(font_size, line_ratio, content_w, content_h, &cur_fam)
    }

    fn current_epub_font_family(&self) -> String {
        match &self.inner { Inner::Epub(e) => e.font_family.clone(), _ => String::new() }
    }

    pub fn ensure_layout_for(&mut self, font_size: f32, line_ratio: f32, content_w: f32, content_h: f32, family_key: &str) -> bool {
        if let Inner::Epub(e) = &mut self.inner {
            e.font_family = family_key.to_string();
            e.last_box = (font_size, line_ratio, content_w, content_h);
            let key = layout_key(font_size, line_ratio, content_w, content_h, family_key);
            if e.layout_key != key {
                let (fs, lh) = epub_font_and_line(font_size, line_ratio);
                let new_pages = paginate::paginate_chapters_for(&e.book.chapters, content_w, content_h, fs, lh, family_key);
                e.pages = if new_pages.is_empty() {
                    vec![EpubPage { chapter_index: 0, text: String::new(), spans: Vec::new() }]
                } else {
                    new_pages
                };
                e.layout_key = key;
                self.toc = build_epub_toc(&e.book, &e.pages);
                return true;
            }
        }
        false
    }

    /// 开关/修改广告过滤：从原始未清洗章节重算，立即重新分页并重建目录；关闭时 100% 恢复原块原文（不改磁盘文件）。
    pub fn set_ad_filter(&mut self, enabled: bool, words: Vec<String>, font_size: f32, line_ratio: f32) {
        match &mut self.inner {
            Inner::Epub(e) => {
                let (cleaned, report) = crate::ad_clean::clean_epub_chapters(&e.raw_chapters, enabled, &words);
                e.book.chapters = cleaned;
                e.ad_filtered_items = report;
                e.ad_enabled = enabled;
                e.ad_custom_words = words;
                let (fw, fh, cw, ch) = (font_size, line_ratio, e.last_box.2, e.last_box.3);
                e.last_box = (fw, fh, cw, ch);
                let (fs, lh) = epub_font_and_line(fw, fh);
                let new_pages = paginate::paginate_chapters_for(&e.book.chapters, cw, ch, fs, lh, &e.font_family);
                e.pages = if new_pages.is_empty() {
                    vec![EpubPage { chapter_index: 0, text: String::new(), spans: Vec::new() }]
                } else {
                    new_pages
                };
                e.layout_key = layout_key(fw, fh, cw, ch, &e.font_family);
                self.toc = build_epub_toc(&e.book, &e.pages);
            }
            Inner::Pdf(p) => {
                p.ad_enabled = enabled;
                p.ad_custom_words = words;
                p.ad_scanned_pages.clear();
                p.ad_total_removed = 0;
                p.ad_samples.clear();
            }
        }
    }

    pub fn set_pdf_reflow(&mut self, on: bool) {
        if let Inner::Pdf(p) = &mut self.inner {
            p.pdf_reflow = on;
        }
    }

    pub fn pdf_bitmap_is_cached(&self, page_index: usize, target_w_px: u32) -> bool {
        if let Inner::Pdf(p) = &self.inner {
            let bucket_w = ((target_w_px.max(64) + 23) / 48) * 48;
            p.cpui_cache.contains_key(&(page_index, bucket_w))
        } else {
            false
        }
    }

    /// 主线程接收后台预渲染完成的位图写入缓存（LRU 上限扩至 12，优先保留当前页 ±3 邻域页）
    pub fn insert_prerendered_pdf_bitmap(&mut self, page_index: usize, target_w_px: u32, bmp: cpui::Bitmap, anchor_page: usize) {
        if let Inner::Pdf(p) = &mut self.inner {
            let bucket_w = ((target_w_px.max(64) + 23) / 48) * 48;
            p.cpui_cache.insert((page_index, bucket_w), bmp);
            while p.cpui_cache.len() > 12 {
                let victim = p.cpui_cache.keys().find(|(pg, w)| *w != bucket_w || (*pg as isize - anchor_page as isize).abs() > 3).copied()
                    .or_else(|| p.cpui_cache.keys().next().copied());
                if let Some(k) = victim { p.cpui_cache.remove(&k); } else { break; }
            }
        }
    }

    pub fn ad_filtered_count(&self) -> usize {
        match &self.inner {
            Inner::Epub(e) => if e.ad_enabled { e.ad_filtered_items.len() } else { 0 },
            Inner::Pdf(p) => if p.ad_enabled { p.ad_total_removed } else { 0 },
        }
    }

    pub fn ad_filtered_samples(&self) -> Vec<crate::ad_clean::FilteredAdItem> {
        match &self.inner {
            Inner::Epub(e) => e.ad_filtered_items.iter().take(120).cloned().collect(),
            Inner::Pdf(p) => p.ad_samples.iter().take(120).cloned().collect(),
        }
    }

    /// 当前页对应的阅读锚点 (chapter_index, block_index, block_byte_offset)；PDF 返回 (0, page_index, 0)。
    pub fn anchor_for_page(&self, page_index: usize) -> (usize, usize, usize) {
        match &self.inner {
            Inner::Epub(e) => {
                let idx = page_index.min(e.pages.len().saturating_sub(1));
                let page = &e.pages[idx];
                if let Some(first) = page.spans.first() {
                    let (_, boff) = paginate::block_offset_precise(page, first.page_start, &e.book.chapters);
                    return (page.chapter_index, first.block_index, boff);
                }
                (page.chapter_index, 0, 0)
            }
            Inner::Pdf(_) => (0, page_index, 0),
        }
    }

    pub fn page_for_anchor(&self, chapter: usize, block_index: usize, block_off: usize) -> usize {
        match &self.inner {
            Inner::Epub(e) => paginate::locate_anchor(&e.pages, chapter, block_index, block_off, &e.book.chapters).min(e.pages.len().saturating_sub(1)),
            Inner::Pdf(_) => block_index.min(self.page_count().saturating_sub(1)),
        }
    }

    pub fn chapter_index_of_page(&self, page_index: usize) -> usize {
        match &self.inner {
            Inner::Epub(e) => e.pages.get(page_index.min(e.pages.len().saturating_sub(1))).map(|p| p.chapter_index).unwrap_or(0),
            Inner::Pdf(_) => self
                .toc
                .iter()
                .filter(|t| t.page <= page_index)
                .last()
                .map(|t| t.chapter_index)
                .unwrap_or(0),
        }
    }

    /// 当前页所在章的所有页码列表（EPUB 按章页连续；PDF 按目录段，未匹配目录也归一章）
    pub fn pages_of_chapter(&self, page_index: usize) -> Vec<usize> {
        let target = self.chapter_index_of_page(page_index);
        (0..self.page_count()).filter(|&p| self.chapter_index_of_page(p) == target).collect()
    }

    /// 连续滑动「按章翻章」目标：(上一章起始页, 下一章起始页, 有上一章, 有下一章)
    pub fn chapter_step_targets(&self, page_index: usize) -> (usize, usize, bool, bool) {
        let pc = self.page_count();
        if pc == 0 {
            return (0, 0, false, false);
        }
        let cur_ch = self.chapter_index_of_page(page_index);
        let prev_p = (0..page_index.min(pc)).rev().find(|&p| self.chapter_index_of_page(p) < cur_ch);
        let next_p = ((page_index + 1)..pc).find(|&p| self.chapter_index_of_page(p) != cur_ch);
        let prev_t = prev_p.and_then(|p| self.pages_of_chapter(p).into_iter().next()).unwrap_or(0);
        let next_t = next_p.unwrap_or(pc.saturating_sub(1));
        (prev_t, next_t, prev_p.is_some(), next_p.is_some())
    }

    pub fn chapter_title_of_page(&self, page_index: usize) -> String {
        match &self.inner {
            Inner::Epub(e) => {
                let ci = self.chapter_index_of_page(page_index);
                e.book.chapters.get(ci).map(|c| c.title.clone()).unwrap_or_else(|| "正文".to_string())
            }
            Inner::Pdf(_) => {
                if let Some(t) = self.toc.iter().filter(|t| t.page <= page_index).last() {
                    t.title.clone()
                } else {
                    self.title.clone()
                }
            }
        }
    }

    pub fn is_ocr_page(&self, page_index: usize) -> bool {
        match &self.inner {
            Inner::Pdf(p) => p.ocr_texts.contains_key(&page_index),
            Inner::Epub(_) => false,
        }
    }

    pub fn has_ocr_text(&self, page_index: usize) -> bool {
        match &self.inner {
            Inner::Pdf(p) => p.ocr_texts.contains_key(&page_index),
            Inner::Epub(_) => false,
        }
    }

    pub fn apply_ocr_text(&mut self, page_index: usize, text: String) {
        if let Inner::Pdf(p) = &mut self.inner {
            if !text.trim().is_empty() {
                p.ocr_texts.insert(page_index, text);
            }
        }
    }

    pub fn page_point_size(&self, page_index: usize) -> (f32, f32) {
        match &self.inner {
            Inner::Pdf(p) => p.engine.page_point_size(page_index),
            Inner::Epub(_) => (640.0, 780.0),
        }
    }

    pub fn render_pdf_bitmap(&mut self, page_index: usize, target_w_px: u32) -> Option<Bitmap> {
        match &mut self.inner {
            Inner::Pdf(p) => {
                let bucket_w = ((target_w_px.max(64) + 23) / 48) * 48;
                if let Some(bmp) = p.cpui_cache.get(&(page_index, bucket_w)) {
                    return Some(bmp.clone());
                }
                let made = p.engine.render_page(page_index, bucket_w).and_then(|bw| bw.into_cpui())?;
                if p.cpui_cache.len() >= 10 {
                    if let Some(k) = p.cpui_cache.keys().find(|k| k.0 != page_index).copied() {
                        p.cpui_cache.remove(&k);
                    } else if let Some(k) = p.cpui_cache.keys().find(|(_, w)| *w != bucket_w).copied() {
                        p.cpui_cache.remove(&k);
                    }
                }
                p.cpui_cache.insert((page_index, bucket_w), made.clone());
                Some(made)
            }
            Inner::Epub(_) => None,
        }
    }

    pub fn pdf_highlight_rects(&self, page_index: usize, s: usize, e: usize, target_w_px: u32) -> Vec<(f32, f32, f32, f32)> {
        match &self.inner {
            Inner::Pdf(p) if !p.ocr_texts.contains_key(&page_index) => p.engine.highlight_rects(page_index, s, e, target_w_px),
            _ => Vec::new(),
        }
    }

    pub fn pdf_hit_test_byte(&self, page_index: usize, x_frac: f32, y_top_frac: f32) -> Option<usize> {
        match &self.inner {
            Inner::Pdf(p) => p.engine.hit_test_byte_offset(page_index, x_frac, y_top_frac),
            Inner::Epub(_) => None,
        }
    }

    /// 取第 page_index 页文本：优先后台 OCR 结果，否则原生文本（绝不触发主线程同步 OCR）。
    pub fn text_of_page(&mut self, page_index: usize) -> String {
        if let Inner::Pdf(p) = &self.inner {
            if let Some(o) = p.ocr_texts.get(&page_index) {
                return o.clone();
            }
        }
        self.native_text_of_page(page_index)
    }

    /// 仅取 PDFKit 原生文字（快、永不触发 OCR），供演员扫描与书内搜索使用。
    pub fn native_text_of_page(&mut self, page_index: usize) -> String {
        match &mut self.inner {
            Inner::Epub(e) => e.pages.get(page_index).map(|p| p.text.clone()).unwrap_or_default(),
            Inner::Pdf(p) => {
                if let Some(t) = p.native_texts.get(&page_index) {
                    return t.clone();
                }
                let t = p.engine.native_text(page_index);
                if p.native_texts.len() > 300 {
                    p.native_texts.clear();
                }
                p.native_texts.insert(page_index, t.clone());
                t
            }
        }
    }

    pub fn snapshot(&mut self, page_index: usize) -> PageSnapshot {
        let pc = self.page_count();
        let idx = page_index.min(pc.saturating_sub(1));
        match &mut self.inner {
            Inner::Epub(e) => {
                let page = &e.pages[idx];
                let text = page.text.clone();
                let mut paras = Vec::new();
                for sp in &page.spans {
                    let kind = e
                        .book
                        .chapters
                        .get(page.chapter_index)
                        .and_then(|c| c.blocks.get(sp.block_index))
                        .map(|b| b.kind.clone())
                        .unwrap_or(BlockKind::Paragraph);
                    paras.push(ParaSpan {
                        start: sp.page_start,
                        end: sp.page_start + sp.text.len(),
                        kind,
                        block_index: sp.block_index,
                    });
                }
                PageSnapshot { page_index: idx, page_count: pc, text, paras }
            }
            Inner::Pdf(p) => {
                let text = if let Some(o) = p.ocr_texts.get(&idx) {
                    o.clone()
                } else if let Some(t) = p.native_texts.get(&idx) {
                    t.clone()
                } else {
                    let t = p.engine.native_text(idx);
                    p.native_texts.insert(idx, t.clone());
                    t
                };
                // PDF 文本模式滤广告：text 字节完全不动，只把广告行不放进 paras（绘制、选中与命中坐标保持原偏移）
                let mut ad_spans: Vec<(usize, usize, String)> = Vec::new();
                if p.ad_enabled {
                    let nearby: Vec<String> = {
                        let lo = idx.saturating_sub(2);
                        let hi = (idx + 2).min(pc.saturating_sub(1));
                        (lo..=hi).map(|pn| {
                            if let Some(t) = p.native_texts.get(&pn) { t.clone() } else { p.engine.native_text(pn) }
                        }).collect()
                    };
                    let nearby_refs: Vec<&str> = nearby.iter().map(String::as_str).collect();
                    let mut ls = 0usize;
                    for (off, ch) in text.char_indices() {
                        let is_end = ch == '\n' || off + ch.len_utf8() == text.len();
                        if is_end {
                            let end_b = if ch == '\n' { off } else { off + ch.len_utf8() };
                            let raw = &text[ls..end_b];
                            let st = ls + (raw.len() - raw.trim_start().len());
                            let en = ls + raw.trim_end().len();
                            if en > st {
                                let line_s = &text[st..en];
                                let rep = if crate::ad_clean::is_bare_url_line(line_s) {
                                    crate::ad_clean::count_pages_with_bare_url(&nearby_refs, line_s)
                                } else { 0 };
                                if let Some(reason) = crate::ad_clean::classify_ad_line(line_s, rep, &p.ad_custom_words) {
                                    ad_spans.push((st, en, reason.to_string()));
                                }
                            }
                            ls = off + ch.len_utf8();
                        }
                    }
                    if p.ad_scanned_pages.insert(idx) {
                        p.ad_total_removed += ad_spans.len();
                        for (s, e, r) in &ad_spans {
                            if p.ad_samples.len() < 300 {
                                p.ad_samples.push(crate::ad_clean::FilteredAdItem {
                                    where_label: format!("第 {} 页", idx + 1),
                                    reason: r.clone(),
                                    excerpt: text.get(*s..*e).unwrap_or("").chars().take(88).collect(),
                                });
                            }
                        }
                    }
                }
                let is_ad_line = |s: usize, e: usize| ad_spans.iter().any(|(as_, ae_, _)| *as_ == s && *ae_ == e);
                // 1) 收集未命中广告过滤的原始行 (s, e, slice)
                let mut kept_lines: Vec<(usize, usize, String)> = Vec::new();
                let mut line_start = 0usize;
                for (off, ch) in text.char_indices() {
                    if ch == '\n' {
                        let raw = &text[line_start..off];
                        let s = line_start + (raw.len() - raw.trim_start().len());
                        let e = line_start + raw.trim_end().len();
                        if e > s && !is_ad_line(s, e) {
                            kept_lines.push((s, e, text.get(s..e).unwrap_or("").to_string()));
                        } else if e > s {
                            // 广告行插入分隔哨兵 (-1,-1) 阻断跨广告合并
                            kept_lines.push((usize::MAX, usize::MAX, String::new()));
                        }
                        line_start = off + ch.len_utf8();
                    }
                }
                if line_start < text.len() {
                    let raw = &text[line_start..];
                    let s = line_start + (raw.len() - raw.trim_start().len());
                    let e = line_start + raw.trim_end().len();
                    if e > s && !is_ad_line(s, e) {
                        kept_lines.push((s, e, text.get(s..e).unwrap_or("").to_string()));
                    }
                }
                // 2) 广告哨兵把连续正文行切分为独立批次，逐批 reflow 合并 -> 区间绝不跨广告行
                let mut paras = Vec::new();
                let mut batch: Vec<(usize, usize, String)> = Vec::new();
                let flush_batch = |batch: &mut Vec<(usize, usize, String)>, paras: &mut Vec<ParaSpan>, do_reflow: bool| {
                    if batch.is_empty() { return; }
                    if do_reflow {
                        for (s, e) in crate::pdf_reflow::merge_pdf_line_spans(batch) {
                            paras.push(ParaSpan { start: s, end: e, kind: BlockKind::Paragraph, block_index: usize::MAX });
                        }
                    } else {
                        for (s, e, _) in batch.iter() {
                            paras.push(ParaSpan { start: *s, end: *e, kind: BlockKind::Paragraph, block_index: usize::MAX });
                        }
                    }
                    batch.clear();
                };
                for item in kept_lines {
                    if item.0 == usize::MAX {
                        flush_batch(&mut batch, &mut paras, p.pdf_reflow);
                    } else {
                        batch.push(item);
                    }
                }
                flush_batch(&mut batch, &mut paras, p.pdf_reflow);
                PageSnapshot { page_index: idx, page_count: pc, text, paras }
            }
        }
    }
}

fn epub_font_and_line(font_size: f32, line_ratio: f32) -> (f32, f32) {
    (font_size, font_size * line_ratio)
}

fn layout_key(font_size: f32, line_ratio: f32, w: f32, h: f32, family_key: &str) -> (i32, i32, i32, i32, u64) {
    let (fs, lh) = epub_font_and_line(font_size, line_ratio);
    let fhash = family_key.as_bytes().iter().fold(14695981039346656037u64, |h, b| (h ^ (*b as u64)).wrapping_mul(1099511628211));
    ((fs * 10.0) as i32, (lh * 10.0) as i32, (w * 2.0) as i32, (h * 2.0) as i32, fhash)
}

fn decode_cover(bytes: Option<&[u8]>) -> Option<Bitmap> {
    let b = bytes?;
    if let Ok(bmp) = Bitmap::from_png(b) {
        return Some(bmp);
    }
    if let Ok(bmp) = Bitmap::from_jpeg(b) {
        return Some(bmp);
    }
    if let Ok(bmp) = Bitmap::from_webp(b) {
        return Some(bmp);
    }
    None
}

fn build_epub_toc(book: &crate::epub::EpubBook, pages: &[EpubPage]) -> Vec<TocEntry> {
    let mut first_page_of_chapter: HashMap<usize, usize> = HashMap::new();
    for (pi, p) in pages.iter().enumerate() {
        first_page_of_chapter.entry(p.chapter_index).or_insert(pi);
    }
    let mut out = Vec::new();
    for t in &book.toc {
        let page = first_page_of_chapter.get(&t.chapter_index).copied().unwrap_or(0);
        out.push(TocEntry { title: t.title.clone(), page, chapter_index: t.chapter_index, depth: t.depth });
    }
    if out.is_empty() {
        for (ci, ch) in book.chapters.iter().enumerate() {
            let page = first_page_of_chapter.get(&ci).copied().unwrap_or(0);
            out.push(TocEntry { title: ch.title.clone(), page, chapter_index: ci, depth: 0 });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::samples::ensure_sample_books;

    #[test]
    fn unified_session_for_epub_and_pdf() {
        let dir = std::env::temp_dir().join(format!("fxr_session_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = ensure_sample_books(&dir);

        let mut epub = BookSession::open(&paths[0], 18.0, 1.75).unwrap();
        assert_eq!(epub.format, BookFormat::Epub);
        assert!(epub.page_count() >= 4);
        let snap0 = epub.snapshot(0);
        assert_eq!(snap0.page_index, 0);
        assert!(snap0.paras.len() >= 2, "首页应有多个段落");
        for p in &snap0.paras {
            let sl = &snap0.text[p.start..p.end];
            assert!(!sl.trim().is_empty());
        }
        let old_pc = epub.page_count();
        assert!(epub.ensure_layout(12.0, 1.4, 640.0, 780.0));
        assert!(epub.page_count() < old_pc, "字号调小后每页容量更大，页数应减少");
        assert!(!epub.ensure_layout(12.0, 1.4, 640.0, 780.0), "版式未变不应重复重排");

        let mut pdf = BookSession::open(&paths[1], 18.0, 1.75).unwrap();
        assert_eq!(pdf.format, BookFormat::Pdf);
        let psnap = pdf.snapshot(1);
        assert!(psnap.text.contains("林晚"));
        assert!(!psnap.paras.is_empty());
        assert!(pdf.render_pdf_bitmap(1, 600).is_some());
        let hit = pdf.pdf_hit_test_byte(1, 0.15, 0.22);
        assert!(hit.is_some());

        let _ = std::fs::remove_dir_all(&dir);
    }

}

/// 把多个页的 PageSnapshot 按字节区间拼成一份连续合成快照（用 "\n\n" 分隔），并给出每段来源页与所在栏位映射。
/// 返回合成后的 PageSnapshot（其 page_index 保持传入主游标页码）与 `view_columns: Vec<(src_page, start_b, end_b, col_slot)>`。
pub fn merge_view_snapshots(
    main_page_index: usize,
    page_count: usize,
    parts: &[(usize, PageSnapshot)],
    multi_col: bool,
) -> (PageSnapshot, Vec<(usize, usize, usize, usize)>) {
    let mut text = String::new();
    let mut paras = Vec::new();
    let mut vcols = Vec::new();
    for (i, (src_page, snap)) in parts.iter().enumerate() {
        if i > 0 {
            text.push_str("\n\n");
        }
        let base = text.len();
        text.push_str(&snap.text);
        let end = text.len();
        let slot = if multi_col { i } else { 0 };
        vcols.push((*src_page, base, end, slot));
        for sp in &snap.paras {
            paras.push(ParaSpan {
                start: sp.start + base,
                end: sp.end + base,
                kind: sp.kind.clone(),
                block_index: sp.block_index,
            });
        }
    }
    (PageSnapshot { page_index: main_page_index, page_count, text, paras }, vcols)
}

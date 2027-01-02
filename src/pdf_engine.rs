#![allow(deprecated)]
//! PDFKit 原生 PDF 引擎：矢量书页渲染、原生目录、原生坐标取字、句级高亮框、点击命中、扫描页 Vision OCR 兜底。
//! PDFKit 对象只在主线程使用。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2::{AnyThread, class, msg_send};
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSFont, NSFontAttributeName,
    NSGraphicsContext, NSCalibratedRGBColorSpace,
};
use objc2_core_graphics::{
    CGContext, CGContextRestoreGState, CGContextSaveGState, CGContextScaleCTM,
    CGContextSetTextPosition, CGPDFContextBeginPage, CGPDFContextClose, CGPDFContextCreateWithURL,
    CGPDFContextEndPage,
};
use objc2_core_text::CTLine;
use objc2_foundation::{
    NSAttributedString, NSData, NSDictionary, NSNumber, NSPoint, NSRange, NSRect, NSSize, NSString, NSURL,
};
use objc2_pdf_kit::{PDFDestination, PDFDisplayBox, PDFDocument, PDFOutline};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfTocItem {
    pub title: String,
    pub page: usize,
    pub depth: usize,
}

#[derive(Clone, Debug)]
pub struct BitmapWrap {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl BitmapWrap {
    pub fn to_cpui(&self) -> Option<cpui::Bitmap> {
        cpui::Bitmap::from_rgba(self.width, self.height, self.rgba.clone())
    }

    /// 消耗包装器，把 Vec<u8> 直接转成 Arc<[u8]>，零像素拷贝。
    pub fn into_cpui(self) -> Option<cpui::Bitmap> {
        cpui::Bitmap::from_rgba(self.width, self.height, self.rgba)
    }

    pub fn to_png_data(&self) -> Option<Retained<NSData>> {
        rgba_to_png_data(self.width, self.height, &self.rgba)
    }

    pub fn save_png(&self, path: &Path) -> Result<(), String> {
        let data = self
            .to_png_data()
            .ok_or_else(|| "PNG 编码失败".to_string())?;
        let pstr = NSString::from_str(&path.to_string_lossy());
        let url = NSURL::fileURLWithPath(&pstr);
        unsafe {
            let ok: bool = msg_send![&*data, writeToURL: &*url, atomically: true];
            if ok {
                Ok(())
            } else {
                Err(format!("写入 PNG 失败：{}", path.display()))
            }
        }
    }
}

pub struct PdfEngine {
    doc: Retained<PDFDocument>,
    pub path: PathBuf,
    pub page_count: usize,
    pub title: String,
    pub author: String,
    pub toc: Vec<PdfTocItem>,
    texts: HashMap<usize, String>,
    ocr_pages: HashSet<usize>,
    ocr_attempted: HashSet<usize>,
    bitmap_cache: HashMap<(usize, u32), BitmapWrap>,
}

fn utf16_to_byte(s: &str, utf16_offset: usize) -> usize {
    let mut seen = 0usize;
    for (i, ch) in s.char_indices() {
        if seen >= utf16_offset {
            return i;
        }
        seen += ch.len_utf16();
        if seen > utf16_offset {
            return i + ch.len_utf8();
        }
    }
    s.len()
}

fn byte_to_utf16(s: &str, byte_offset: usize) -> usize {
    let mut b = byte_offset.min(s.len());
    while b > 0 && !s.is_char_boundary(b) {
        b -= 1;
    }
    s[..b].encode_utf16().count()
}

fn normalize_newlines(s: &str) -> String {
    s.replace('\r', "\n")
}

fn rgba_to_png_data(w: u32, h: u32, rgba: &[u8]) -> Option<Retained<NSData>> {
    unsafe {
        let rep = NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(),
                std::ptr::null_mut(),
                w as isize,
                h as isize,
                8,
                4,
                true,
                false,
                NSCalibratedRGBColorSpace,
                0,
                0,
            )?;
        let dst = rep.bitmapData();
        if dst.is_null() {
            return None;
        }
        let bpr = rep.bytesPerRow() as usize;
        for y in 0..(h as usize) {
            std::ptr::copy_nonoverlapping(
                rgba.as_ptr().add(y * (w as usize) * 4),
                dst.add(y * bpr),
                (w as usize) * 4,
            );
        }
        let png_name = NSBitmapImageFileType::PNG;
        let png_data: Option<Retained<NSData>> = msg_send![&*rep, representationUsingType: png_name, properties: std::ptr::null::<AnyObject>()];
        png_data    }
}

impl PdfEngine {
    pub fn open(path: &Path) -> Result<Self, String> {
        autoreleasepool(|_| {
            let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
            let doc = unsafe { PDFDocument::initWithURL(PDFDocument::alloc(), &url) }
                .ok_or_else(|| "无法打开 PDF（文件损坏或格式不受支持）".to_string())?;
            if unsafe { doc.isLocked() } {
                return Err("PDF 已加密加锁，暂不支持密码解锁".to_string());
            }
            let page_count = unsafe { doc.pageCount() } as usize;
            if page_count == 0 {
                return Err("PDF 内没有页面".to_string());
            }
            let (title, author) = unsafe { read_metadata(&doc, path) };
            let toc = unsafe { read_toc(&doc) };
            Ok(Self {
                doc,
                path: path.to_path_buf(),
                page_count,
                title,
                author,
                toc,
                texts: HashMap::new(),
                ocr_pages: HashSet::new(),
                ocr_attempted: HashSet::new(),
                bitmap_cache: HashMap::new(),
            })
        })
    }

    pub fn is_ocr_page(&self, index: usize) -> bool {
        self.ocr_pages.contains(&index)
    }

    pub fn page_point_size(&self, index: usize) -> (f32, f32) {
        unsafe {
            let Some(page) = self.doc.pageAtIndex(index.min(self.page_count.saturating_sub(1))) else {
                return (595.0, 842.0);
            };
            let r = page.boundsForBox(PDFDisplayBox::CropBox);
            (r.size.width as f32, r.size.height as f32)
        }
    }

    pub fn native_text(&self, index: usize) -> String {
        autoreleasepool(|_| unsafe {
            self.doc
                .pageAtIndex(index)
                .and_then(|p| p.string())
                .map(|s| normalize_newlines(&s.to_string()))
                .unwrap_or_default()
        })
    }

    pub fn page_text(&mut self, index: usize) -> String {
        if index >= self.page_count {
            return String::new();
        }
        if let Some(t) = self.texts.get(&index) {
            return t.clone();
        }
        let raw = self.native_text(index);
        let speakable = raw.chars().filter(|c| c.is_alphanumeric()).count();
        if speakable < 10 && !self.ocr_attempted.contains(&index) {
            self.ocr_attempted.insert(index);
            if let Some(ocr) = self.ocr_page(index, 2.2) {
                if ocr.chars().filter(|c| c.is_alphanumeric()).count() > speakable {
                    self.ocr_pages.insert(index);
                    self.texts.insert(index, ocr.clone());
                    return ocr;
                }
            }
        }
        self.texts.insert(index, raw.clone());
        raw
    }

    pub fn render_page(&mut self, index: usize, target_width_px: u32) -> Option<BitmapWrap> {
        if index >= self.page_count || target_width_px < 64 {
            return None;
        }
        let key = (index, target_width_px);
        if let Some(b) = self.bitmap_cache.get(&key) {
            return Some(b.clone());
        }
        let (pt_w, pt_h) = self.page_point_size(index);
        if pt_w <= 0.0 || pt_h <= 0.0 {
            return None;
        }
        let w = target_width_px as usize;
        let h = ((w as f32) * (pt_h / pt_w)).round().max(64.0) as usize;
        let out = autoreleasepool(|_| self.render_inner(index, w, h));
        if let Some(b) = &out {
            if self.bitmap_cache.len() >= 4 {
                let stale: Vec<_> = self
                    .bitmap_cache
                    .keys()
                    .filter(|(i, _)| *i != index)
                    .copied()
                    .collect();
                for k in stale {
                    self.bitmap_cache.remove(&k);
                }
            }
            self.bitmap_cache.insert(key, b.clone());
        }
        out
    }

    fn render_inner(&self, index: usize, w: usize, h: usize) -> Option<BitmapWrap> {
        render_pdf_page_dims(&self.doc, index, w, h)
    }

    pub fn highlight_rects(
        &self,
        index: usize,
        byte_start: usize,
        byte_end: usize,
        target_width_px: u32,
    ) -> Vec<(f32, f32, f32, f32)> {
        if self.is_ocr_page(index) || index >= self.page_count || byte_start >= byte_end {
            return Vec::new();
        }
        let text = self.native_text(index);
        if byte_end > text.len() || !text.is_char_boundary(byte_start) || !text.is_char_boundary(byte_end) {
            return Vec::new();
        }
        let loc = byte_to_utf16(&text, byte_start);
        let end_u = byte_to_utf16(&text, byte_end);
        if end_u <= loc {
            return Vec::new();
        }
        autoreleasepool(|_| unsafe {
            let Some(page) = self.doc.pageAtIndex(index) else { return Vec::new() };
            let Some(sel) = page.selectionForRange(NSRange { location: loc, length: end_u - loc }) else {
                return Vec::new();
            };
            let box_rect = page.boundsForBox(PDFDisplayBox::CropBox);
            let sx = target_width_px as f32 / box_rect.size.width as f32;
            let sy = ((target_width_px as f32) * (box_rect.size.height as f32 / box_rect.size.width as f32))
                / box_rect.size.height as f32;
            let lines = sel.selectionsByLine();
            let mut out = Vec::new();
            for i in 0..lines.count() {
                let line = lines.objectAtIndex(i);
                let r = line.boundsForPage(&page);
                if r.size.width < 0.5 || r.size.height < 0.5 {
                    continue;
                }
                let x = ((r.origin.x - box_rect.origin.x) as f32) * sx;
                // 若 CGBitmapContext 内存首行是底部，这里 y 方向再实测校准
                let y_top_row = ((box_rect.size.height - (r.origin.y - box_rect.origin.y) - r.size.height) as f32) * sy;
                out.push((
                    x.max(0.0),
                    y_top_row.max(0.0),
                    (r.size.width as f32 * sx).max(1.0),
                    (r.size.height as f32 * sy).max(1.0),
                ));
            }
            out
        })
    }

    pub fn hit_test_byte_offset(&self, index: usize, x_frac: f32, y_top_frac: f32) -> Option<usize> {
        if self.is_ocr_page(index) || index >= self.page_count {
            return None;
        }
        autoreleasepool(|_| unsafe {
            let page = self.doc.pageAtIndex(index)?;
            let box_rect = page.boundsForBox(PDFDisplayBox::CropBox);
            let px = box_rect.origin.x + x_frac.clamp(0.0, 1.0) as f64 * box_rect.size.width;
            let py = box_rect.origin.y + (1.0 - y_top_frac.clamp(0.0, 1.0)) as f64 * box_rect.size.height;
            let ch_idx = page.characterIndexAtPoint(NSPoint { x: px, y: py });
            if ch_idx < 0 {
                return None;
            }
            let text = self.native_text(index);
            Some(utf16_to_byte(&text, ch_idx as usize).min(text.len()))
        })
    }

    fn ocr_page(&self, index: usize, scale: f64) -> Option<String> {
        autoreleasepool(|_| {
            let (pt_w, _) = self.page_point_size(index);
            let w_px = ((pt_w as f64) * scale).round().clamp(400.0, 3200.0) as u32;
            let rendered = self.render_static(index, w_px)?;
            ocr_wrap_vision(&rendered)
        })
    }

    fn render_static(&self, index: usize, w_px: u32) -> Option<BitmapWrap> {
        let (pt_w, pt_h) = self.page_point_size(index);
        let w = w_px as usize;
        let h = ((w as f32) * (pt_h / pt_w)).round().max(64.0) as usize;
        self.render_inner(index, w, h)
    }
}

unsafe fn read_metadata(doc: &PDFDocument, path: &Path) -> (String, String) {
    unsafe {
        let attrs: Option<Retained<AnyObject>> = msg_send![doc, documentAttributes];
        let get_str = |key: &str| -> String {
            if let Some(a) = &attrs {
                let k = NSString::from_str(key);
                let v: Option<Retained<NSString>> = msg_send![&**a, objectForKey: &*k];
                if let Some(v) = v {
                    return v.to_string();
                }
            }
            String::new()
        };
        let mut title = get_str("Title").trim().to_string();
        let author = get_str("Author").trim().to_string();
        if title.is_empty() || title.eq_ignore_ascii_case("untitled") {
            title = path
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "未命名 PDF".to_string());
        }
        (title, author)
    }
}

unsafe fn read_toc(doc: &PDFDocument) -> Vec<PdfTocItem> {
    unsafe fn walk(
        doc: &PDFDocument,
        node: &PDFOutline,
        depth: usize,
        out: &mut Vec<PdfTocItem>,
        page_count: usize,
    ) {
        unsafe {
            let label = node.label().map(|s| s.to_string()).unwrap_or_default();
            let mut page_idx: Option<usize> = None;
            if let Some(dest) = node.destination() {
                if let Some(p) = dest.page() {
                    let idx: usize = msg_send![doc, indexForPage: &*p];
                    if (idx as usize) < page_count || idx != usize::MAX {
                        page_idx = Some(idx.min(page_count.saturating_sub(1)));
                    }
                }
            } else if let Some(action) = node.action() {
                let dest: Option<Retained<PDFDestination>> = msg_send![&*action, destination];
                if let Some(d) = dest {
                    if let Some(p) = d.page() {
                        let idx: usize = msg_send![doc, indexForPage: &*p];
                        if idx != usize::MAX {
                            page_idx = Some((idx as usize).min(page_count.saturating_sub(1)));
                        }
                    }
                }
            }
            if !label.trim().is_empty() && depth < 6 {
                out.push(PdfTocItem {
                    title: label.trim().to_string(),
                    page: page_idx.unwrap_or(0),
                    depth,
                });
            }
            let n = node.numberOfChildren();
            for i in 0..n.min(500) {
                if let Some(child) = node.childAtIndex(i) {
                    walk(doc, &child, depth + 1, out, page_count);
                }
            }
        }
    }

    let mut out = Vec::new();
    unsafe {
        let pc = doc.pageCount() as usize;
        if let Some(root) = doc.outlineRoot() {
            let n = root.numberOfChildren();
            if n > 0 {
                for i in 0..n.min(500) {
                    if let Some(child) = root.childAtIndex(i) {
                        walk(doc, &child, 0, &mut out, pc);
                    }
                }
            } else {
                walk(doc, &root, 0, &mut out, pc);
            }
        }
    }
    out
}

/// 生成带真实可选文本与 PDF 书签的演示/测试 PDF（A4，CoreText + PDFKit）。
pub fn create_sample_pdf(
    path: &Path,
    doc_title: &str,
    chapters: &[(String, Vec<String>)],
) -> Result<(), String> {
    use objc2_core_foundation::CFURL;

    const PW: f64 = 595.0;
    const PH: f64 = 842.0;
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    let cf_url: &CFURL = unsafe { &*(Retained::as_ptr(&url) as *const CFURL) };
    let media_box = NSRect {
        origin: NSPoint { x: 0.0, y: 0.0 },
        size: NSSize { width: PW, height: PH },
    };

    let mut page_number = 0usize;
    struct ChMark { title: String, page_start: usize }
    let mut marks: Vec<ChMark> = Vec::new();

    unsafe {
        let title_key = NSString::from_str("Title");
        let author_key = NSString::from_str("Author");
        let title_val = NSString::from_str(doc_title);
        let author_val = NSString::from_str("阅伴 FxRbook");
        let aux = NSDictionary::from_slices(
            &[&*title_key, &*author_key],
            &[&*title_val as &AnyObject, &*author_val as &AnyObject],
        );
        let ctx = CGPDFContextCreateWithURL(Some(cf_url), &media_box, Some(&*(Retained::as_ptr(&aux) as *const _)))
            .ok_or_else(|| "无法创建 PDF 上下文".to_string())?;

        // 封面页
        page_number += 1;
        CGPDFContextBeginPage(Some(&ctx), None);
        draw_text_line(Some(&ctx), doc_title, 28.0, true, 64.0, PH - 180.0);
        draw_text_line(Some(&ctx), "阅伴 FxRbook · 多角色有声伴读示例 PDF", 13.0, false, 64.0, PH - 226.0);
        draw_text_line(Some(&ctx), "点击任意句子可选中，开启「有声书」即可多角色分声线朗读。", 12.0, false, 64.0, PH - 270.0);
        draw_text_line(Some(&ctx), "1", 11.0, false, PW / 2.0 - 4.0, 36.0);
        CGPDFContextEndPage(Some(&ctx));

        for (ch_title, paras) in chapters {
            page_number += 1;
            marks.push(ChMark { title: ch_title.clone(), page_start: page_number - 1 });
            CGPDFContextBeginPage(Some(&ctx), None);
            draw_text_line(Some(&ctx), ch_title, 22.0, true, 60.0, PH - 96.0);
            let mut y = PH - 150.0;
            for p in paras {
                for line in wrap_text(p, 14.0_f32, (PW - 120.0) as f32) {
                    if y < 70.0 {
                        draw_text_line(Some(&ctx), &page_number.to_string(), 11.0, false, PW / 2.0 - 6.0, 36.0);
                        CGPDFContextEndPage(Some(&ctx));
                        page_number += 1;
                        CGPDFContextBeginPage(Some(&ctx), None);
                        y = PH - 80.0;
                    }
                    draw_text_line(Some(&ctx), &line, 14.0, false, 60.0, y);
                    y -= 28.0;
                }
                y -= 12.0;
            }
            draw_text_line(Some(&ctx), &page_number.to_string(), 11.0, false, PW / 2.0 - 6.0, 36.0);
            CGPDFContextEndPage(Some(&ctx));
        }

        // 用 CoreGraphics 原生书签树写入目录（根节点仅含 Children，Destination 为 1-indexed 页码）
        let mut child_dicts: Vec<Retained<NSDictionary<NSString, AnyObject>>> = Vec::new();
        for m in &marks {
            let t_k = NSString::from_str("Title");
            let d_k = NSString::from_str("Destination");
            let t_v = NSString::from_str(&m.title);
            let page_num = NSNumber::numberWithInt((m.page_start + 1) as i32);
            let dict: Retained<NSDictionary<NSString, AnyObject>> = NSDictionary::from_slices(
                &[&*t_k, &*d_k],
                &[&*t_v as &AnyObject, &*page_num as &AnyObject],
            );
            child_dicts.push(dict);
        }
        let child_arr: Retained<objc2_foundation::NSArray<NSDictionary<NSString, AnyObject>>> =
            objc2_foundation::NSArray::from_retained_slice(&child_dicts);
        let children_key = NSString::from_str("Children");
        let root_dict: Retained<NSDictionary<NSString, AnyObject>> = NSDictionary::from_slices(
            &[&*children_key],
            &[&*child_arr as &AnyObject],
        );
        objc2_core_graphics::CGPDFContextSetOutline(
            &ctx,
            Some(&*(Retained::as_ptr(&root_dict) as *const _)),
        );

        CGPDFContextClose(Some(&ctx));
    }
    Ok(())
}

unsafe fn draw_text_line(ctx: Option<&CGContext>, text: &str, size: f32, bold: bool, x: f64, y: f64) {
    unsafe {
        let font_name = if bold { "PingFangSC-Semibold" } else { "PingFangSC-Regular" };
        let font = NSFont::fontWithName_size(&NSString::from_str(font_name), size as f64)
            .unwrap_or_else(|| NSFont::systemFontOfSize(size as f64));
        let keys = [&*NSFontAttributeName];
        let vals: [&objc2::runtime::AnyObject; 1] = [&*font as &objc2::runtime::AnyObject];
        let dict = NSDictionary::from_slices(&keys, &vals);
        let s = NSString::from_str(text);
        let attr = NSAttributedString::initWithString_attributes(NSAttributedString::alloc(), &s, Some(&dict));
        let cf_attr: &objc2_core_foundation::CFAttributedString =
            &*(Retained::as_ptr(&attr) as *const objc2_core_foundation::CFAttributedString);
        let line = CTLine::with_attributed_string(cf_attr);
        CGContextSetTextPosition(ctx, x, y);
        line.draw(ctx.unwrap());
    }
}

fn est_char_w(c: char, size: f32) -> f32 {
    if c as u32 >= 0x2E80 || matches!(c, '，' | '。' | '！' | '？' | '；' | '：' | '（' | '）' | '“' | '”' | '‘' | '’' | '、' | '—' | '…') {
        size
    } else if c == ' ' {
        size * 0.3
    } else {
        size * 0.55
    }
}

fn wrap_text(text: &str, size: f32, max_w: f32) -> Vec<String> {
    let mut lines = Vec::new();
    let mut cur = String::new();
    let mut w = 0.0;
    for ch in text.trim().chars() {
        if ch == '\n' {
            if !cur.trim().is_empty() {
                lines.push(cur.trim().to_string());
            }
            cur.clear();
            w = 0.0;
            continue;
        }
        let cw = est_char_w(ch, size);
        if w + cw > max_w && !cur.is_empty() {
            lines.push(cur.trim_end().to_string());
            cur.clear();
            w = 0.0;
        }
        cur.push(ch);
        w += cw;
    }
    if !cur.trim().is_empty() {
        lines.push(cur.trim().to_string());
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pdf_generation_render_text_toc_highlight_and_hit() {
        let dir = std::env::temp_dir().join(format!("fxrbook_pdf_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("雨夜来信.pdf");
        let chapters = vec![
            (
                "第一章 雨夜的咖啡馆".to_string(),
                vec![
                    "雨点敲打着玻璃窗，街上的霓虹在水雾里晕开成一片模糊的光。".to_string(),
                    "林晚推开门，收起还在滴水的雨伞，径直走向角落的位置。「你迟到了整整二十分钟。」她压低声音说。".to_string(),
                    "陈默合上手里的书，笑了笑：「雨太大了，打车排了四十多分钟队。不过，你要的东西我带来了。」".to_string(),
                ],
            ),
            (
                "第二章 信封里的秘密".to_string(),
                vec!["苏离问：「这里面装的到底是什么？」".to_string()],
            ),
        ];
        create_sample_pdf(&path, "雨夜来信", &chapters).expect("生成 PDF");
        let mut eng = PdfEngine::open(&path).expect("打开 PDF");
        assert_eq!(eng.page_count, 3);
        assert_eq!(eng.title, "雨夜来信");
        assert_eq!(eng.toc.len(), 2, "{:?}", eng.toc);
        assert_eq!(eng.toc[0].page, 1);
        assert_eq!(eng.toc[1].page, 2);
        let t1 = eng.page_text(1);
        assert!(t1.contains("雨点敲打着玻璃窗"), "{t1}");
        assert!(t1.contains("林晚"));

        let bmp = eng.render_page(1, 900).expect("渲染书页");
        assert_eq!(bmp.width, 900);
        assert_eq!(bmp.rgba.len(), (bmp.width * bmp.height * 4) as usize);
        // 上半部文字区的暗像素远多于空白下半部（排除页脚附近）
        let h = bmp.height as usize;
        let w = bmp.width as usize;
        let dark_in = |y0: usize, y1: usize| {
            let mut n = 0;
            for y in y0..y1 {
                for x in 0..w {
                    let o = (y * w + x) * 4;
                    if (bmp.rgba[o] as u32 + bmp.rgba[o + 1] as u32 + bmp.rgba[o + 2] as u32) < 300 {
                        n += 1;
                    }
                }
            }
            n
        };
        assert!(dark_in(0, h / 2) > dark_in(h / 2, h - 60) * 20);

        let pos = t1.find("雨点敲打").unwrap();
        let rects = eng.highlight_rects(1, pos, pos + 12, 900);
        assert!(!rects.is_empty(), "应返回高亮框");
        let (rx, ry, rw, rh) = rects[0];
        assert!(ry < 400.0 && ry > 80.0, "第一段高亮应在页面上部 y={ry}");
        assert!(rx < 200.0 && rw > 20.0 && rh > 5.0);
        // 用点击命中校验同一位置能命中该句附近字符
        let x_frac = ((rx + rw * 0.3) / 900.0) as f64 as f32;
        let y_frac = ((ry + rh * 0.5) / bmp.height as f32) as f32;
        let hit = eng.hit_test_byte_offset(1, x_frac, y_frac);
        assert!(hit.is_some());
        let text_at_hit = &t1[hit.unwrap()..];
        assert!(text_at_hit.starts_with("雨") || text_at_hit.starts_with("点") || text_at_hit.starts_with("敲"), "命中应落在本句开头附近：{:?}", &text_at_hit[..text_at_hit.len().min(24)]);

        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// 在指定文档上按像素宽高渲染页面（可在后台线程对自己的 PDFDocument 实例调用）。
pub fn render_pdf_page_dims(doc: &PDFDocument, index: usize, w: usize, h: usize) -> Option<BitmapWrap> {
    unsafe {
        let page = doc.pageAtIndex(index)?;
        let rep = NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(),
                std::ptr::null_mut(),
                w as isize,
                h as isize,
                8,
                4,
                true,
                false,
                NSCalibratedRGBColorSpace,
                0,
                0,
            )?;
        let ctx = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep)?;
        let prev = NSGraphicsContext::currentContext();
        NSGraphicsContext::setCurrentContext(Some(&ctx));
        let cgctx: Retained<CGContext> = ctx.CGContext();
        CGContextSaveGState(Some(&cgctx));

        objc2_core_graphics::CGContextSetRGBFillColor(Some(&cgctx), 1.0, 1.0, 1.0, 1.0);
        objc2_core_graphics::CGContextFillRect(
            Some(&cgctx),
            NSRect { origin: NSPoint { x: 0.0, y: 0.0 }, size: NSSize { width: w as f64, height: h as f64 } },
        );

        let box_rect = page.boundsForBox(PDFDisplayBox::CropBox);
        let scale_x = w as f64 / box_rect.size.width.max(1.0);
        let scale_y = h as f64 / box_rect.size.height.max(1.0);
        objc2_core_graphics::CGContextTranslateCTM(Some(&cgctx), -box_rect.origin.x * scale_x, -box_rect.origin.y * scale_y);
        CGContextScaleCTM(Some(&cgctx), scale_x, scale_y);
        page.drawWithBox_toContext(PDFDisplayBox::CropBox, &cgctx);

        CGContextRestoreGState(Some(&cgctx));
        NSGraphicsContext::setCurrentContext(prev.as_deref());

        let data_ptr = rep.bitmapData();
        if data_ptr.is_null() {
            return None;
        }
        let bpr = rep.bytesPerRow() as usize;
        let mut rgba = vec![255u8; w * h * 4];
        for y in 0..h {
            std::ptr::copy_nonoverlapping(data_ptr.add(y * bpr), rgba.as_mut_ptr().add(y * w * 4), w * 4);
        }
        Some(BitmapWrap { width: w as u32, height: h as u32, rgba })
    }
}

/// 对一张正立 RGBA 位图做 Vision 离线 OCR。
pub fn ocr_wrap_vision(rendered: &BitmapWrap) -> Option<String> {
    use objc2_vision::{VNImageRequestHandler, VNRecognizeTextRequest, VNRequest, VNRequestTextRecognitionLevel};
    autoreleasepool(|_| {
        let data = rendered.to_png_data()?;
        unsafe {
            let opts: Retained<NSDictionary<objc2_vision::VNImageOption, AnyObject>> = NSDictionary::new();
            let handler = VNImageRequestHandler::initWithData_options(VNImageRequestHandler::alloc(), &data, &opts);
            let req = VNRecognizeTextRequest::init(VNRecognizeTextRequest::alloc());
            req.setRecognitionLevel(VNRequestTextRecognitionLevel(0));
            let langs = objc2_foundation::NSArray::from_retained_slice(&[NSString::from_str("zh-Hans"), NSString::from_str("en-US")]);
            req.setRecognitionLanguages(&langs);
            req.setUsesLanguageCorrection(true);
            let arr: Retained<objc2_foundation::NSArray<VNRequest>> = msg_send![class!(NSArray), arrayWithObject: &*req];
            if handler.performRequests_error(&arr).is_err() {
                return None;
            }
            let mut lines = Vec::new();
            if let Some(results) = req.results() {
                for i in 0..results.count() {
                    let obs = results.objectAtIndex(i);
                    let best = obs.topCandidates(1).objectAtIndex(0);
                    let s = best.string().to_string();
                    if !s.trim().is_empty() {
                        lines.push(s);
                    }
                }
            }
            if lines.is_empty() { None } else { Some(lines.join("\n")) }
        }
    })
}

/// 独立打开一个 PDFDocument 供后台工作线程独占使用（避免跨线程共享主线程文档对象）。
pub fn open_pdf_doc_standalone(path: &Path) -> Option<Retained<PDFDocument>> {
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    let doc = unsafe { PDFDocument::initWithURL(PDFDocument::alloc(), &url) }?;
    if unsafe { doc.isLocked() || doc.pageCount() == 0 } {
        return None;
    }
    Some(doc)
}

/// 后台单页位图渲染（独立 PDFDocument，工作线程内创建并使用），返回可直接跨线程发送的 cpui::Bitmap。
pub fn render_pdf_page_standalone(doc: &PDFDocument, index: usize, target_width_px: u32) -> Option<cpui::Bitmap> {
    unsafe {
        let page = doc.pageAtIndex(index)?;
        let r = page.boundsForBox(PDFDisplayBox::CropBox);
        let pt_w = (r.size.width as f32).max(1.0);
        let pt_h = (r.size.height as f32).max(1.0);
        let w = target_width_px.max(64) as usize;
        let h = ((w as f32) * (pt_h / pt_w)).round().max(64.0) as usize;
        render_pdf_page_dims(doc, index, w, h)?.into_cpui()
    }
}

/// 后台单页 OCR（渲染 + Vision），调用方请包在 autoreleasepool 中。
pub fn ocr_pdf_page_standalone(doc: &PDFDocument, index: usize) -> Option<String> {
    unsafe {
        let page = doc.pageAtIndex(index)?;
        let r = page.boundsForBox(PDFDisplayBox::CropBox);
        let pt_w = (r.size.width as f32).max(100.0);
        let pt_h = (r.size.height as f32).max(100.0);
        let w = ((pt_w as f64) * 1.9).round().clamp(500.0, 2400.0) as usize;
        let h = ((w as f32) * (pt_h / pt_w)).round().max(64.0) as usize;
        let rendered = render_pdf_page_dims(doc, index, w, h)?;
        ocr_wrap_vision(&rendered)
    }
}

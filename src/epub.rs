//! EPUB 解析：OPF (metadata/manifest/spine)、EPUB3 Nav 与 NCX 目录、封面提取、XHTML 正文清理。
//! 不依赖 cpui，纯 quick-xml + zip 实现，方便独立测试。

use std::io::{Cursor, Read, Seek};
use std::path::Path;

use quick_xml::Reader;
use quick_xml::events::Event;
use zip::ZipArchive;

use crate::model::{Block, BlockKind, Chapter};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EpubTocItem {
    pub title: String,
    pub href: String,
    pub anchor: Option<String>,
    pub depth: usize,
    pub chapter_index: usize,
}

#[derive(Debug, Clone)]
pub struct EpubBook {
    pub title: String,
    pub author: String,
    pub language: String,
    pub toc: Vec<EpubTocItem>,
    pub chapters: Vec<Chapter>,
    pub cover_bytes: Option<Vec<u8>>,
}

pub fn open_epub(path: &Path) -> Result<EpubBook, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("读取 EPUB 失败：{e}"))?;
    parse_epub_bytes(&bytes)
}

pub fn parse_epub_bytes(bytes: &[u8]) -> Result<EpubBook, String> {
    let mut zip = ZipArchive::new(Cursor::new(bytes)).map_err(|e| format!("不是有效的 EPUB（ZIP）文件：{e}"))?;

    let opf_path = find_opf_path(&mut zip).ok_or_else(|| "EPUB 中找不到 OPF 包描述文件".to_string())?;
    let opf_xml = read_zip_string(&mut zip, &opf_path).ok_or_else(|| format!("无法读取 {opf_path}"))?;
    let base_dir = parent_dir(&opf_path);
    let opf = parse_opf(&opf_xml, &base_dir);

    // spine 章节解析
    let mut chapters: Vec<Chapter> = Vec::new();
    let mut chapter_paths: Vec<String> = Vec::new();
    let mut chapter_ids: Vec<String> = Vec::new();
    for (idx, itemref) in opf.spine.iter().enumerate() {
        if !itemref.linear {
            continue;
        }
        let Some(m) = opf.manifest.iter().find(|m| m.id == itemref.idref) else { continue };
        let (path, _) = resolve_href(&base_dir, &m.href);
        let Some(html) = read_zip_string(&mut zip, &path) else { continue };
        let blocks = xhtml_to_blocks(&html);
        if blocks.is_empty() {
            continue;
        }
        // 章节标题稍后补 TOC，先占位
        let title = blocks
            .iter()
            .find_map(|b| if matches!(b.kind, BlockKind::Heading(_)) { Some(b.text.clone()) } else { None })
            .unwrap_or_else(|| format!("第 {} 节", idx + 1));
        chapters.push(Chapter { id: if m.id.is_empty() { format!("chap-{idx}") } else { m.id.clone() }, title, blocks });
        chapter_paths.push(path);
        chapter_ids.push(itemref.idref.clone());
    }
    if chapters.is_empty() {
        return Err("EPUB 中没有可阅读的正文内容".to_string());
    }

    // 目录（Nav 优先，NCX 兜底）
    let mut toc_raw: Vec<(String, String, usize)> = Vec::new();
    let mut toc_base_dir = base_dir.clone();
    if let Some(nav_rel) = &opf.nav_href {
        let (nav_path, _) = resolve_href(&base_dir, nav_rel);
        if let Some(nav_xml) = read_zip_string(&mut zip, &nav_path) {
            toc_raw = parse_nav_xhtml(&nav_xml);
            if !toc_raw.is_empty() {
                toc_base_dir = parent_dir(&nav_path);
            }
        }
    }
    if toc_raw.is_empty() {
        let ncx_rel = opf
            .spine_ncx_id
            .as_ref()
            .and_then(|id| opf.manifest.iter().find(|m| &m.id == id))
            .map(|m| m.href.clone())
            .or_else(|| opf.ncx_href.clone());
        if let Some(rel) = ncx_rel {
            let (ncx_path, _) = resolve_href(&base_dir, &rel);
            if let Some(ncx_xml) = read_zip_string(&mut zip, &ncx_path) {
                toc_raw = parse_ncx(&ncx_xml);
                toc_base_dir = parent_dir(&ncx_path);
            }
        }
    }

    let mut toc: Vec<EpubTocItem> = Vec::new();
    for (title, raw_href, depth) in toc_raw {
        if title.trim().is_empty() {
            continue;
        }
        let (norm_href, anchor) = resolve_href(&toc_base_dir, &raw_href);
        let mut match_idx = chapter_paths.iter().position(|p| *p == norm_href);
        if match_idx.is_none() {
            // 大小写或百分号编码差异兜底
            match_idx = chapter_paths.iter().position(|p| p.eq_ignore_ascii_case(&norm_href));
        }
        if let Some(ci) = match_idx {
            toc.push(EpubTocItem {
                title: clean_ws_mode(&title, true),
                href: norm_href,
                anchor,
                depth,
                chapter_index: ci,
            });
        }
    }
    // 用目录首标题丰富章节标题
    for (ci, ch) in chapters.iter_mut().enumerate() {
        if let Some(item) = toc.iter().find(|t| t.chapter_index == ci) {
            ch.title = item.title.clone();
        }
    }
    if toc.is_empty() {
        toc = chapters
            .iter()
            .enumerate()
            .map(|(i, c)| EpubTocItem {
                title: c.title.clone(),
                href: chapter_paths.get(i).cloned().unwrap_or_default(),
                anchor: None,
                depth: 0,
                chapter_index: i,
            })
            .collect();
    }

    // 封面
    let mut cover_bytes = None;
    if let Some(href) = &opf.cover_href {
        let (cp, _) = resolve_href(&base_dir, href);
        if let Some(data) = read_zip_bytes(&mut zip, &cp, 20 * 1024 * 1024) {
            cover_bytes = Some(data);
        }
    }

    let fallback_title = path_stem_fallback(bytes);
    Ok(EpubBook {
        title: if opf.title.trim().is_empty() { fallback_title } else { clean_ws_mode(&opf.title, true) },
        author: clean_ws(&opf.author),
        language: opf.language.trim().to_string(),
        toc,
        chapters,
        cover_bytes,
    })
}

fn path_stem_fallback(_bytes: &[u8]) -> String {
    "EPUB 电子书".to_string()
}

fn parent_dir(path: &str) -> String {
    match path.rfind('/') {
        Some(idx) => path[..idx].to_string(),
        None => String::new(),
    }
}

pub fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

/// 将相对 href 解析为规范化 zip 路径与 fragment，处理 ./、../ 与百分号编码。
pub fn resolve_href(base_dir: &str, raw_href: &str) -> (String, Option<String>) {
    let href_no_query = raw_href.split('?').next().unwrap_or(raw_href);
    let (href_part, anchor) = match href_no_query.split_once('#') {
        Some((p, a)) if !a.is_empty() => (p, Some(percent_decode(a))),
        _ => (href_no_query, None),
    };
    let decoded = percent_decode(href_part).replace('\\', "/");
    let combined = if decoded.starts_with('/') {
        decoded.trim_start_matches('/').to_string()
    } else if base_dir.is_empty() {
        decoded
    } else {
        format!("{base_dir}/{decoded}")
    };
    let mut stack: Vec<&str> = Vec::new();
    for part in combined.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                stack.pop();
            }
            other => stack.push(other),
        }
    }
    (stack.join("/"), anchor)
}

fn read_zip_string<R: Read + Seek>(zip: &mut ZipArchive<R>, name: &str) -> Option<String> {
    read_zip_bytes(zip, name, 64 * 1024 * 1024).map(|b| String::from_utf8_lossy(&b).into_owned())
}

fn read_zip_bytes<R: Read + Seek>(zip: &mut ZipArchive<R>, name: &str, max_bytes: usize) -> Option<Vec<u8>> {
    // 先精确名称查，再遍历解码名称比对（兼容 zip 内部存百分号编码文件名的情况）
    for by_iter in 0..zip.len() {
        let mut f = match zip.by_index(by_iter) {
            Ok(f) => f,
            Err(_) => continue,
        };
        if f.is_dir() || f.size() as usize > max_bytes {
            continue;
        }
        let fname = f.name().to_string();
        let decoded_fname = percent_decode(&fname);
        if fname == name || decoded_fname == name {
            let mut buf = Vec::with_capacity((f.size() as usize).min(max_bytes));
            if f.read_to_end(&mut buf).is_ok() {
                return Some(buf);
            }
        }
    }
    None
}

fn find_opf_path<R: Read + Seek>(zip: &mut ZipArchive<R>) -> Option<String> {
    if let Some(container) = read_zip_string(zip, "META-INF/container.xml") {
        if let Some(p) = parse_container_rootfile(&container) {
            return Some(p);
        }
    }
    for i in 0..zip.len() {
        if let Ok(f) = zip.by_index(i) {
            if f.name().ends_with(".opf") {
                return Some(percent_decode(f.name()));
            }
        }
    }
    None
}

fn tag_local(name: &str) -> String {
    let local = name.rsplit(':').next().unwrap_or(name);
    local.to_ascii_lowercase()
}

fn attr_val(e: &quick_xml::events::BytesStart<'_>, key_local: &str) -> Option<String> {
    for attr in e.attributes().with_checks(false).flatten() {
        let k = tag_local(attr.key.as_ref());
        if k == key_local {
            return Some(unescape_entities(&attr.value));
        }
    }
    None
}

fn parse_container_rootfile(xml: &str) -> Option<String> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                if tag_local(e.name().as_ref()) == "rootfile" {
                    if let Some(p) = attr_val(&e, "full-path") {
                        return Some(p);
                    }
                }
            }
            Ok(Event::Eof) | Err(_) => return None,
            _ => {}
        }
    }
}

struct ManifestItem {
    id: String,
    href: String,
    media_type: String,
    properties: String,
}

struct SpineItem {
    idref: String,
    linear: bool,
}

struct OpfData {
    title: String,
    author: String,
    language: String,
    manifest: Vec<ManifestItem>,
    spine: Vec<SpineItem>,
    spine_ncx_id: Option<String>,
    nav_href: Option<String>,
    ncx_href: Option<String>,
    cover_href: Option<String>,
}

fn unescape_entities(raw: &str) -> String {
    if !raw.contains('&') {
        return raw.to_string();
    }
    // 先替换常见 HTML 命名实体（quick-xml 的 unescape 只认识 XML 5 个预定义实体）
    const NAMED: &[(&str, &str)] = &[
        ("&nbsp;", " "), ("&mdash;", "—"), ("&ndash;", "–"), ("&hellip;", "…"),
        ("&ldquo;", "“"), ("&rdquo;", "”"), ("&lsquo;", "‘"), ("&rsquo;", "’"),
        ("&amp;", "&"), ("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&apos;", "'"),
        ("&copy;", "©"), ("&reg;", "®"), ("&middot;", "·"), ("&times;", "×"),
    ];
    let mut s = raw.to_string();
    for (from, to) in NAMED {
        if s.contains(from) {
            s = s.replace(from, to);
        }
    }
    // 数字字符引用 &#123; &#x1F600;
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    while i < s.len() {
        if s.as_bytes()[i] == b'&' {
            if let Some(semi) = s[i + 1..].find(';') {
                if semi <= 12 {
                    let body = &s[i + 1..i + 1 + semi];
                    let code = if let Some(hex) = body.strip_prefix("#x").or_else(|| body.strip_prefix("#X")) {
                        u32::from_str_radix(hex, 16).ok()
                    } else if let Some(dec) = body.strip_prefix('#') {
                        dec.parse::<u32>().ok()
                    } else {
                        None
                    };
                    if let Some(ch) = code.and_then(char::from_u32) {
                        out.push(ch);
                        i += semi + 2;
                        continue;
                    }
                }
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn is_cjk_char(c: char) -> bool {
    let u = c as u32;
    (0x2E80..=0x9FFF).contains(&u) || (0x3000..=0x303F).contains(&u) || (0xFF00..=0xFFEF).contains(&u)
}

fn clean_ws(raw: &str) -> String {
    clean_ws_mode(raw, false)
}

fn clean_ws_mode(raw: &str, keep_cjk_space: bool) -> String {
    // 折叠空白为单空格；若空格两侧都是 CJK 字符则去掉这个空格（避免标签换行在中文词中插空格）
    let mut with_sp = String::with_capacity(raw.len());
    let mut prev_ws = true; // 忽略首空白
    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                with_sp.push(' ');
                prev_ws = true;
            }
        } else {
            with_sp.push(ch);
            prev_ws = false;
        }
    }
    let s = with_sp.trim_end_matches(' ').to_string();
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    for (i, &ch) in chars.iter().enumerate() {
        if ch == ' ' && i > 0 && i + 1 < chars.len() && !keep_cjk_space {
            if is_cjk_char(chars[i - 1]) && is_cjk_char(chars[i + 1]) {
                continue;
            }
        }
        out.push(ch);
    }
    out
}

fn parse_opf(xml: &str, _base_dir: &str) -> OpfData {
    let mut out = OpfData {
        title: String::new(),
        author: String::new(),
        language: String::new(),
        manifest: Vec::new(),
        spine: Vec::new(),
        spine_ncx_id: None,
        nav_href: None,
        ncx_href: None,
        cover_href: None,
    };
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut meta_field: Option<&'static str> = None;
    let mut cover_meta_id: Option<String> = None;

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let tag = tag_local(e.name().as_ref());
                match tag.as_str() {
                    "title" => meta_field = Some("title"),
                    "creator" => meta_field = Some("author"),
                    "language" => meta_field = Some("lang"),
                    "item" => {
                        let id = attr_val(&e, "id").unwrap_or_default();
                        let href = attr_val(&e, "href").unwrap_or_default();
                        let media_type = attr_val(&e, "media-type").unwrap_or_default();
                        let properties = attr_val(&e, "properties").unwrap_or_default();
                        if properties.split_whitespace().any(|p| p == "nav") {
                            out.nav_href = Some(href.clone());
                        }
                        if media_type == "application/x-dtbncx+xml" && out.ncx_href.is_none() {
                            out.ncx_href = Some(href.clone());
                        }
                        out.manifest.push(ManifestItem { id, href, media_type, properties });
                    }
                    "itemref" => {
                        let idref = attr_val(&e, "idref").unwrap_or_default();
                        let linear = attr_val(&e, "linear").map(|v| v != "no").unwrap_or(true);
                        out.spine.push(SpineItem { idref, linear });
                    }
                    "spine" => {
                        out.spine_ncx_id = attr_val(&e, "toc");
                    }
                    "meta" => {
                        if attr_val(&e, "name").as_deref() == Some("cover") {
                            cover_meta_id = attr_val(&e, "content");
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Empty(e)) => {
                let tag = tag_local(e.name().as_ref());
                if tag == "item" {
                    let id = attr_val(&e, "id").unwrap_or_default();
                    let href = attr_val(&e, "href").unwrap_or_default();
                    let media_type = attr_val(&e, "media-type").unwrap_or_default();
                    let properties = attr_val(&e, "properties").unwrap_or_default();
                    if properties.split_whitespace().any(|p| p == "nav") {
                        out.nav_href = Some(href.clone());
                    }
                    if media_type == "application/x-dtbncx+xml" && out.ncx_href.is_none() {
                        out.ncx_href = Some(href.clone());
                    }
                    out.manifest.push(ManifestItem { id, href, media_type, properties });
                } else if tag == "itemref" {
                    let idref = attr_val(&e, "idref").unwrap_or_default();
                    let linear = attr_val(&e, "linear").map(|v| v != "no").unwrap_or(true);
                    out.spine.push(SpineItem { idref, linear });
                } else if tag == "meta" && attr_val(&e, "name").as_deref() == Some("cover") {
                    cover_meta_id = attr_val(&e, "content");
                } else if tag == "spine" {
                    out.spine_ncx_id = attr_val(&e, "toc");
                }
            }
            Ok(Event::End(e)) => {
                let tag = tag_local(e.name().as_ref());
                match tag.as_str() {
                    "title" | "creator" | "language" => meta_field = None,
                    _ => {}
                }
            }
            Ok(Event::Text(t)) => {
                if let Some(field) = meta_field {
                    let text = unescape_entities(t.as_ref());
                    match field {
                        "title" => out.title.push_str(&text),
                        "author" => out.author.push_str(&text),
                        "lang" => out.language.push_str(&text),
                        _ => {}
                    }
                }
            }
            Ok(Event::GeneralRef(r)) => {
                if let Some(field) = meta_field {
                    let text = unescape_entities(&format!("&{};", r.into_inner()));
                    match field {
                        "title" => out.title.push_str(&text),
                        "author" => out.author.push_str(&text),
                        "lang" => out.language.push_str(&text),
                        _ => {}
                    }
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }

    // 封面 href 查找
    let cover_item = out
        .manifest
        .iter()
        .find(|m| m.properties.split_whitespace().any(|p| p == "cover-image"))
        .or_else(|| {
            cover_meta_id.as_ref().and_then(|cid| out.manifest.iter().find(|m| &m.id == cid))
        })
        .or_else(|| {
            out.manifest.iter().find(|m| {
                m.media_type.starts_with("image/")
                    && (m.id.eq_ignore_ascii_case("cover") || m.href.to_ascii_lowercase().contains("cover"))
            })
        });
    out.cover_href = cover_item.map(|m| m.href.clone());
    out
}

fn xhtml_to_blocks(html: &str) -> Vec<Block> {
    const SKIP_TAGS: &[&str] = &["script", "style", "head", "nav", "svg", "noscript", "iframe"];
    let mut reader = Reader::from_str(html);
    reader.config_mut().trim_text(false);

    let mut blocks: Vec<Block> = Vec::new();
    let mut cur_text = String::new();
    let mut cur_kind = BlockKind::Paragraph;
    let mut skip_depth = 0usize;
    let mut quote_depth = 0usize;

    let flush = |blocks: &mut Vec<Block>, cur_text: &mut String, cur_kind: &BlockKind| {
        let cleaned = clean_ws_mode(cur_text, matches!(cur_kind, BlockKind::Heading(_)));
        cur_text.clear();
        if !cleaned.is_empty() {
            blocks.push(Block { kind: cur_kind.clone(), text: cleaned });
        }
    };

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let tag = tag_local(e.name().as_ref());
                if skip_depth > 0 {
                    skip_depth += 1;
                    continue;
                }
                if SKIP_TAGS.contains(&tag.as_str()) {
                    skip_depth = 1;
                    continue;
                }
                match tag.as_str() {
                    "blockquote" => {
                        flush(&mut blocks, &mut cur_text, &cur_kind);
                        quote_depth += 1;
                        cur_kind = BlockKind::Quote;
                    }
                    "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                        flush(&mut blocks, &mut cur_text, &cur_kind);
                        let lvl: u8 = tag[1..].parse().unwrap_or(2);
                        cur_kind = if quote_depth > 0 { BlockKind::Quote } else { BlockKind::Heading(lvl.min(4)) };
                    }
                    "p" | "div" | "section" | "article" | "li" | "tr" | "pre" => {
                        if !cur_text.trim().is_empty() {
                            flush(&mut blocks, &mut cur_text, &cur_kind);
                        }
                        cur_kind = if quote_depth > 0 { BlockKind::Quote } else { BlockKind::Paragraph };
                        if tag == "li" {
                            cur_text.push_str("• ");
                        }
                    }
                    "br" => {
                        cur_text.push(' ');
                    }
                    _ => {}
                }
            }
            Ok(Event::Empty(e)) => {
                let tag = tag_local(e.name().as_ref());
                if skip_depth > 0 {
                    continue;
                }
                if tag == "br" || tag == "hr" {
                    cur_text.push(' ');
                }
            }
            Ok(Event::End(e)) => {
                let tag = tag_local(e.name().as_ref());
                if skip_depth > 0 {
                    skip_depth -= 1;
                    continue;
                }
                match tag.as_str() {
                    "blockquote" => {
                        flush(&mut blocks, &mut cur_text, &cur_kind);
                        quote_depth = quote_depth.saturating_sub(1);
                        cur_kind = BlockKind::Paragraph;
                    }
                    "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "p" | "div" | "section" | "article" | "li" | "tr" | "pre" => {
                        flush(&mut blocks, &mut cur_text, &cur_kind);
                        cur_kind = if quote_depth > 0 { BlockKind::Quote } else { BlockKind::Paragraph };
                    }
                    _ => {}
                }
            }
            Ok(Event::Text(t)) => {
                if skip_depth == 0 {
                    let s = unescape_entities(t.as_ref());
                    cur_text.push_str(&s);
                }
            }
            Ok(Event::CData(t)) => {
                if skip_depth == 0 {
                    let s = unescape_entities(t.as_ref());
                    cur_text.push_str(&s);
                }
            }
            Ok(Event::GeneralRef(r)) => {
                if skip_depth == 0 {
                    cur_text.push_str(&unescape_entities(&format!("&{};", r.into_inner())));
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    flush(&mut blocks, &mut cur_text, &cur_kind);
    blocks
}

fn parse_nav_xhtml(xml: &str) -> Vec<(String, String, usize)> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut in_nav = false;
    let mut found_target_nav = false;
    let mut ol_depth = 0usize;
    let mut in_a = false;
    let mut a_href = String::new();
    let mut a_text = String::new();
    let mut out = Vec::new();
    let mut nav_stack: Vec<(bool, usize)> = Vec::new(); // (is_toc_nav, ol_base_reset_marker) 简化处理

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let tag = tag_local(e.name().as_ref());
                if tag == "nav" {
                    let ntype = attr_val(&e, "type").unwrap_or_default();
                    let is_toc = ntype == "toc";
                    // 如果已经找到 toc nav 就忽略其它 nav；若还没找到先记第一个普通 nav 作为备选（遇到 toc nav 时清空）
                    if !in_nav {
                        nav_stack.push((is_toc, ol_depth));
                        if is_toc {
                            if !found_target_nav {
                                out.clear();
                            }
                            found_target_nav = true;
                            in_nav = true;
                            ol_depth = 0;
                        } else if !found_target_nav {
                            in_nav = true;
                            ol_depth = 0;
                        }
                    } else {
                        nav_stack.push((false, ol_depth));
                    }
                    continue;
                }
                if !in_nav {
                    continue;
                }
                match tag.as_str() {
                    "ol" => ol_depth += 1,
                    "a" => {
                        in_a = true;
                        a_href = attr_val(&e, "href").unwrap_or_default();
                        a_text.clear();
                    }
                    _ => {}
                }
            }
            Ok(Event::End(e)) => {
                let tag = tag_local(e.name().as_ref());
                if tag == "nav" {
                    if let Some((is_toc, _)) = nav_stack.pop() {
                        // 只有退出最外层 nav 时关闭（用栈长度判断）
                        if nav_stack.is_empty() {
                            in_nav = false;
                        } else if is_toc && !nav_stack.iter().any(|n| n.0) {
                            // 保持在 toc nav 直到其结束标签
                        }
                    }
                    // 简单栈计数：通过 e.name 对应 nav，这里只记录外层结束
                    if nav_stack.is_empty() {
                        in_nav = false;
                    }
                    continue;
                }
                if !in_nav {
                    continue;
                }
                match tag.as_str() {
                    "ol" => ol_depth = ol_depth.saturating_sub(1),
                    "a" if in_a => {
                        in_a = false;
                        let title = clean_ws_mode(&a_text, true);
                        if !title.is_empty() && !a_href.is_empty() {
                            out.push((title, a_href.clone(), ol_depth.saturating_sub(1)));
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Text(t)) => {
                if in_nav && in_a {
                    a_text.push_str(&unescape_entities(t.as_ref()));
                }
            }
            Ok(Event::GeneralRef(r)) => {
                if in_nav && in_a {
                    a_text.push_str(&unescape_entities(&format!("&{};", r.into_inner())));
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    out
}

fn parse_ncx(xml: &str) -> Vec<(String, String, usize)> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    // (depth, label, src)，按文档开始顺序记录
    let mut entries: Vec<(usize, String, String)> = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    let mut in_label = false;

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => match tag_local(e.name().as_ref()).as_str() {
                "navpoint" => {
                    let depth = stack.len();
                    let idx = entries.len();
                    entries.push((depth, String::new(), String::new()));
                    stack.push(idx);
                }
                "navlabel" => in_label = true,
                "content" => {
                    if let (Some(&idx), Some(src)) = (stack.last(), attr_val(&e, "src")) {
                        if entries[idx].2.is_empty() {
                            entries[idx].2 = src;
                        }
                    }
                }
                _ => {}
            },
            Ok(Event::Empty(e)) => {
                if tag_local(e.name().as_ref()) == "content" {
                    if let (Some(&idx), Some(src)) = (stack.last(), attr_val(&e, "src")) {
                        if entries[idx].2.is_empty() {
                            entries[idx].2 = src;
                        }
                    }
                }
            }
            Ok(Event::End(e)) => match tag_local(e.name().as_ref()).as_str() {
                "navpoint" => {
                    stack.pop();
                }
                "navlabel" => in_label = false,
                _ => {}
            },
            Ok(Event::Text(t)) => {
                if in_label {
                    if let Some(&idx) = stack.last() {
                        entries[idx].1.push_str(&unescape_entities(t.as_ref()));
                    }
                }
            }
            Ok(Event::GeneralRef(r)) => {
                if in_label {
                    if let Some(&idx) = stack.last() {
                        entries[idx].1.push_str(&unescape_entities(&format!("&{};", r.into_inner())));
                    }
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }

    entries
        .into_iter()
        .filter_map(|(d, label, src)| {
            let label = clean_ws_mode(&label, true);
            if label.is_empty() || src.is_empty() { None } else { Some((label, src, d)) }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    fn build_epub(zip_entries: &[(&str, &str)]) -> Vec<u8> {
        let cursor = Cursor::new(Vec::new());
        let mut w = zip::ZipWriter::new(cursor);
        let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, content) in zip_entries {
            w.start_file(*name, opts).unwrap();
            w.write_all(content.as_bytes()).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    fn sample_entries() -> Vec<(&'static str, &'static str)> {
        vec![
            ("mimetype", "application/epub+zip"),
            (
                "META-INF/container.xml",
                r#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
            ),
            (
                "OEBPS/content.opf",
                r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" xmlns:dc="http://purl.org/dc/elements/1.1/" version="3.0">
<metadata><dc:title>山海夜话 &amp; 回声</dc:title><dc:creator>测试作者</dc:creator><dc:language>zh-CN</dc:language><meta name="cover" content="cover-img"/></metadata>
<manifest>
  <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
  <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
  <item id="ch1" href="Text/ch%201.xhtml" media-type="application/xhtml+xml"/>
  <item id="ch2" href="Text/ch2.xhtml" media-type="application/xhtml+xml"/>
  <item id="cover-img" href="Images/cover.png" media-type="image/png"/>
  <item id="skipme" href="Text/skip.xhtml" media-type="application/xhtml+xml"/>
</manifest>
<spine toc="ncx"><itemref idref="ch1"/><itemref idref="ch2"/><itemref idref="skipme" linear="no"/></spine>
</package>"#,
            ),
            (
                "OEBPS/nav.xhtml",
                r#"<?xml version="1.0"?><html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops"><body>
<nav epub:type="landmarks"><ol><li><a href="Text/ch2.xhtml">错误目录</a></li></ol></nav>
<nav epub:type="toc"><ol>
  <li><a href="Text/ch%201.xhtml">第一章 起点</a><ol><li><a href="Text/ch2.xhtml#sec1">小节 1.1</a></li></ol></li>
  <li><a href="Text/ch2.xhtml">第二章 远方</a></li>
</ol></nav>
</body></html>"#,
            ),
            (
                "OEBPS/Text/ch%201.xhtml",
                r#"<?xml version="1.0"?><html><head><title>网页标题不要</title><style>p{color:red}</style></head><body>
<h1>第一章 起点</h1>
<script>alert('bad')</script>
<p>林晚推开门，看见&nbsp;<b>桌上的信封</b>。<em>他笑了笑</em>说：“这是 A &amp; B 的约定。”</p>
<blockquote><p>星光不问赶路人，</p><p>岁月不负有心人。</p></blockquote>
<ul><li>第一条线索</li></ul>
</body></html>"#,
            ),
            (
                "OEBPS/Text/ch2.xhtml",
                r#"<?xml version="1.0"?><html><body><div><h2 id="sec1">小节 1.1</h2><p>English text with <span>inline</span> words, 以及中文拼接。</p></div></body></html>"#,
            ),
            ("OEBPS/Text/skip.xhtml", "<html><body><p>linear=no 不应出现</p></body></html>"),
            ("OEBPS/Images/cover.png", "\u{89}PNG\r\n\x1a\n"),
        ]
    }

    #[test]
    fn parse_full_epub_structure_and_text() {
        let bytes = build_epub(&sample_entries());
        let book = parse_epub_bytes(&bytes).expect("EPUB 解析成功");
        assert_eq!(book.title, "山海夜话 & 回声");
        assert_eq!(book.author, "测试作者");
        assert_eq!(book.language, "zh-CN");
        assert_eq!(book.chapters.len(), 2, "linear=no 应跳过");
        assert_eq!(book.chapters[0].title, "第一章 起点");
        assert_eq!(book.chapters[1].title, "小节 1.1");

        // TOC 应该来自 epub:type="toc" 而不是 landmarks
        assert_eq!(book.toc.len(), 3, "{:?}", book.toc);
        assert_eq!(book.toc[0].title, "第一章 起点");
        assert_eq!(book.toc[0].chapter_index, 0);
        assert_eq!(book.toc[0].depth, 0);
        assert_eq!(book.toc[1].depth, 1);
        assert_eq!(book.toc[1].anchor.as_deref(), Some("sec1"));
        assert_eq!(book.toc[1].chapter_index, 1);
        assert_eq!(book.toc[2].chapter_index, 1);

        let ch1_text: String = book.chapters[0].blocks.iter().map(|b| format!("{}\n", b.text)).collect();
        assert!(ch1_text.contains("林晚推开门，看见桌上的信封。他笑了笑说：“这是 A & B 的约定。”"), "{ch1_text}");
        assert!(!ch1_text.contains("alert"), "script 必须跳过");
        assert!(!ch1_text.contains("网页标题不要"), "head 必须跳过");
        assert!(!ch1_text.contains("color:red"), "style 必须跳过");
        assert!(book.chapters[0].blocks.iter().any(|b| b.kind == BlockKind::Quote && b.text == "星光不问赶路人，"));
        assert!(book.chapters[0].blocks.iter().any(|b| b.text == "• 第一条线索"));
        let ch2_text = book.chapters[1].blocks.iter().find(|b| b.kind == BlockKind::Paragraph).unwrap().text.as_str();
        assert!(ch2_text.contains("English text with inline words"), "{ch2_text}");
        assert!(ch2_text.contains("以及中文拼接"), "{ch2_text}");

        assert!(book.cover_bytes.is_some());
        assert!(book.cover_bytes.unwrap().len() >= 7);
    }

    #[test]
    fn ncx_fallback_and_relative_paths() {
        let mut entries = sample_entries();
        // 去掉 nav 项强制走 NCX，并将 ch2 放到子目录用 ../ 测试
        entries.retain(|(k, _)| *k != "OEBPS/nav.xhtml");
        entries.push((
            "OEBPS/toc.ncx",
            r#"<?xml version="1.0"?><ncx><navMap>
<navPoint><navLabel><text>甲章</text></navLabel><content src="Text/ch%201.xhtml"/>
  <navPoint><navLabel><text>子节</text></navLabel><content src="Text/ch2.xhtml"/></navPoint>
</navPoint>
</navMap></ncx>"#,
        ));
        let bytes = build_epub(&entries);
        let book = parse_epub_bytes(&bytes).expect("NCX EPUB 解析成功");
        assert!(book.toc.len() >= 2, "{:?}", book.toc);
        assert_eq!(book.toc[0].title, "甲章");
        assert_eq!(book.toc[1].title, "子节");
        assert_eq!(book.toc[1].depth, 1);
        assert_eq!(book.toc[1].chapter_index, 1);

        assert_eq!(resolve_href("OEBPS/Text", "../Images/a%20b.png#fig"), ("OEBPS/Images/a b.png".to_string(), Some("fig".to_string())));
    }

    #[test]
    fn rejects_non_epub_and_empty_epub() {
        assert!(parse_epub_bytes(b"not a zip").is_err());
        let bytes = build_epub(&[("META-INF/container.xml", "<container><rootfiles><rootfile full-path=\"book.opf\"/></rootfiles></container>"), ("book.opf", "<package><manifest/><spine/></package>")]);
        assert!(parse_epub_bytes(&bytes).is_err());
    }
}

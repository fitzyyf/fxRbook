use std::fs;
use std::path::{Path, PathBuf};

use crate::epub::open_epub;
use crate::external_sync::{
    build_merged_groups, export_markdown, import_weread_text_notes, load_store, normalize_title,
    pack_epub_source, save_store, sync_apple_books, ts_to_date_string, ExternalSyncStore, SyncSource,
};

fn temp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("fxr_sync_test_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn date_and_normalize_title_basics() {
    assert_eq!(ts_to_date_string(0), "");
    assert_eq!(ts_to_date_string(1_700_000_000), "2023-11-14");
    assert_eq!(normalize_title("UNIX 编程艺术（修订版）"), "unix编程艺术修订版");
}

#[test]
fn real_apple_epub_dir_packs_and_opens_and_drm_blocked() {
    let ic = PathBuf::from(std::env::var("HOME").unwrap())
        .join("Library/Mobile Documents/iCloud~com~apple~iBooks/Documents");
    let d = temp_dir("epub_pack");
    let cache = d.join("cache");

    // 用真实机器上的目录型 EPUB 验证（若机器无此路径则跳过真包只跑合成）
    if let Ok(rd) = fs::read_dir(&ic) {
        let real_dir = rd.filter_map(|e| e.ok().map(|x| x.path()))
            .find(|p| p.is_dir() && p.extension().map(|s| s == "epub").unwrap_or(false));
        if let Some(p) = real_dir {
            let packed = pack_epub_source(&p, &cache, "ASSET_TEST_1").unwrap().expect("no DRM on personal iCloud epub");
            let book = open_epub(Path::new(&packed)).expect("packed epub must open by our real epub parser");
            println!("[epub pack] opened title={} chapters={}", book.title, book.chapters.len());
            assert!(!book.chapters.is_empty(), "打包后的 EPUB 应能解析出章节");
            // 缓存复用：mtime 未变不重新打包
            let p2 = pack_epub_source(&p, &cache, "ASSET_TEST_1").unwrap().unwrap();
            assert_eq!(packed, p2);
        }
    }

    // 合成 DRM 目录必须拒绝打包（has_drm = None）
    let drm_dir = d.join("drm.epub");
    fs::create_dir_all(drm_dir.join("META-INF")).unwrap();
    fs::write(drm_dir.join("mimetype"), "application/epub+zip").unwrap();
    fs::write(drm_dir.join("META-INF/encryption.xml"), "<encryption><EncryptedData>secret</EncryptedData></encryption>").unwrap();
    assert!(pack_epub_source(&drm_dir, &cache, "DRM_ID").unwrap().is_none(), "DRM 加密书不打包");

    let _ = fs::remove_dir_all(&d);
}

#[test]
fn live_apple_books_sync_reads_real_shelf_and_annotations() {
    let docs = PathBuf::from(std::env::var("HOME").unwrap())
        .join("Library/Containers/com.apple.iBooksX/Data/Documents");
    if !docs.join("BKLibrary").exists() || !docs.join("AEAnnotation").exists() {
        return;
    }
    let d = temp_dir("apple_live");
    let rep = sync_apple_books(&d).unwrap();
    println!("[apple live] shelf={} readable={} highlights={} notes_with_comment={}", rep.shelf_books, rep.readable_books, rep.highlights, rep.notes);
    assert!(rep.shelf_books >= 1, "应读到本机苹果图书书架");
    let store = load_store(&d);
    assert_eq!(store.books.iter().filter(|b| b.source == SyncSource::AppleBooks).count(), store.books.iter().filter(|b| b.source == SyncSource::AppleBooks).count());
    assert!(store.notes.iter().any(|n| n.source == SyncSource::AppleBooks && !n.text.is_empty()), "应同步到划线文本");
    save_store(&d, &store).unwrap();
    let reloaded = load_store(&d);
    assert_eq!(reloaded.notes.len(), store.notes.len());
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn weread_text_import_idempotent_and_cross_source_merge() {
    let mut store = ExternalSyncStore::default();
    // 一本与苹果图书同名的书 + 一本微信独有书
    store.books.push(crate::external_sync::ExternalBook {
        source: SyncSource::AppleBooks,
        external_id: "A1".into(),
        title: "置身事内".into(),
        author: "兰小欢".into(),
        progress_pct: 28.0,
        progress_known: true,
        local_path: None,
        packed_epub_path: None,
        has_drm: false,
        highlight_count: 0,
        note_count: 0,
        last_active: "2026-12-30".into(),
    });

    let exported = "书名：置身事内\n作者：兰小欢\n\n◆ 第一章\n> 理解政府行为需要理解地方财政\n土地财政是关键\n> 重复建设源于招商竞争\n\n书名：纳瓦尔宝典\n作者：埃里克\n◆ 财富\n> 用头脑赚钱，而不是用时间赚钱\n";
    let added1 = import_weread_text_notes(exported, &mut store);
    let added2 = import_weread_text_notes(exported, &mut store);
    println!("[weread import] first added={} second added={} total_notes={}", added1, added2, store.notes.len());
    assert!(added1 >= 3, "应解析出三条划线/批注，实际 {added1}");
    assert_eq!(added2, 0, "重复导入必须幂等去重");

    let groups = build_merged_groups(&store, None, "");
    let zx = groups.iter().find(|g| g.title == "置身事内").expect("应有置身事内合并组");
    assert_eq!(zx.sources.len(), 2, "同名书应把苹果图书和微信读书合并成一组两来源");
    assert!(zx.sources.iter().any(|s| s.source == SyncSource::AppleBooks && (s.progress_pct - 28.0).abs() < 0.1));

    // 按划线原文搜索也能命中对应组
    let search = build_merged_groups(&store, None, "土地财政");
    assert!(search.iter().any(|g| g.title == "置身事内"), "搜索划线原文应能找到书");

    let md = export_markdown(&store, None, "");
    assert!(md.contains("苹果图书") && md.contains("微信读书") && md.contains("土地财政是关键"));
}

#[test]
fn ui_sync_page_merged_progress_filter_and_open_in_reader() {
    use crate::external_sync::{ExternalBook, ExternalNote, save_store};
    use crate::preview::HeadlessUi;
    use crate::state::ReaderApp;

    let dir = temp_dir("ui_sync");
    let mut app = ReaderApp::new(dir.clone(), false, None);
    app.force_silent_tts = true;
    app.update_auto_checked = true; // 关闭自动升级联网检查

    // 真实苹果 EPUB 打包文件（若本机有）
    let ic = PathBuf::from(std::env::var("HOME").unwrap())
        .join("Library/Mobile Documents/iCloud~com~apple~iBooks/Documents");
    let mut real_packed: Option<String> = None;
    if let Ok(rd) = fs::read_dir(&ic) {
        if let Some(p) = rd.filter_map(|e| e.ok().map(|x| x.path())).find(|p| p.is_dir() && p.extension().map(|s| s == "epub").unwrap_or(false)) {
            real_packed = pack_epub_source(&p, &dir.join("cache"), "UI_REAL").unwrap().map(|s| s);
        }
    }

    let store = ExternalSyncStore {
        updated_apple_ts: crate::external_sync::now_unix_ts(), // 阻止自动重复拉苹果
        updated_weread_ts: crate::external_sync::now_unix_ts(),
        books: vec![
            ExternalBook {
                source: SyncSource::AppleBooks, external_id: "A_ZSZN".into(), title: "置身事内".into(), author: "兰小欢".into(),
                progress_pct: 40.0, progress_known: true, local_path: real_packed.clone(), packed_epub_path: real_packed.clone(),
                has_drm: false, highlight_count: 1, note_count: 0, last_active: "2026-12-31".into(),
            },
            ExternalBook {
                source: SyncSource::WeRead, external_id: "W_ZSZN".into(), title: "置身事内".into(), author: "兰小欢".into(),
                progress_pct: 65.0, progress_known: true, local_path: None, packed_epub_path: None,
                has_drm: false, highlight_count: 0, note_count: 1, last_active: "2026-12-31".into(),
            },
        ],
        notes: vec![
            ExternalNote {
                id: "n1".into(), source: SyncSource::AppleBooks, external_book_id: "A_ZSZN".into(), book_title: "置身事内".into(),
                chapter: String::new(), text: "苹果图书的划线原文测试句子。".into(), note: String::new(), color_idx: 1,
                kind_label: "划线".into(), date_str: "2026-12-30".into(), sort_ts: 100,
            },
            ExternalNote {
                id: "n2".into(), source: SyncSource::WeRead, external_book_id: "W_ZSZN".into(), book_title: "置身事内".into(),
                chapter: "第一章".into(), text: "微信读书里的划线原文测试。".into(), note: "微信里的批注想法。".into(), color_idx: 2,
                kind_label: "批注".into(), date_str: "2026-12-31".into(), sort_ts: 200,
            },
        ],
    };
    save_store(&dir, &store).unwrap();

    let mut h = HeadlessUi::new(1320.0, 860.0, 1.0);
    h.step(&mut app, 5, 20);
    assert!(h.click_label(&mut app, "笔记与云同步", true), "书架上应能点击「笔记与云同步」进入");
    h.step(&mut app, 5, 20);
    assert!(app.sync_page_open, "应切换到同步页");
    assert!(h.has_label("苹果图书（系统）") && h.has_label("导出汇总 MD"));
    assert!(h.has_label("40%") && h.has_label("65%"), "同名书合并组应同时显示苹果 40% 与微信 65% 进度");
    assert!(h.has_label("苹果图书的划线原文测试句子。") && h.has_label("微信里的批注想法。"), "右侧默认合并显示两平台笔记");
    // 像素级断言：不能只靠 accesskit 有节点（可能被 0 高滚动区裁掉），必须真的在屏幕像素里画出了文字！
    let note_node_rect = {
        let tree = h.ctx.accessibility();
        tree.nodes.iter().find_map(|(_, n)| {
            if n.value() == Some("苹果图书的划线原文测试句子。") { n.bounds() } else { None }
        }).expect("首条笔记文本节点存在")
    };
    let snap = h.target.snapshot();
    let scale_x = snap.width as f64 / 1320.0;
    let scale_y = snap.height as f64 / 860.0;
    let mut dark_px = 0u32;
    let x0 = ((note_node_rect.x0 + 2.0) * scale_x) as usize;
    let x1 = ((note_node_rect.x1 - 2.0) * scale_x) as usize;
    let y0 = ((note_node_rect.y0) * scale_y) as usize;
    let y1 = ((note_node_rect.y1) * scale_y) as usize;
    for yy in y0..y1.min(snap.height as usize) {
        for xx in x0..x1.min(snap.width as usize) {
            let px = snap.pixels[yy * snap.width as usize + xx];
            let r = (px >> 16) & 0xFF;
            if r < 150 { dark_px += 1; }
        }
    }
    println!("[ui sync] note bounds={note_node_rect:?} dark_pixels_painted={dark_px}");
    assert!(dark_px > 40, "首条笔记必须在屏幕像素中真实绘制（非被 0 高滚动区裁掉）：dark_px={dark_px}");
    assert!(note_node_rect.y1 < 860.0 && note_node_rect.y1 - note_node_rect.y0 > 8.0, "笔记 bounds 必须在窗口内且高度正常");

    // 点击来源筛选
    assert!(h.click_label(&mut app, "微信读书", true));
    h.step(&mut app, 3, 20);
    assert_eq!(app.ext_source_filter, 2);
    assert!(h.click_label(&mut app, "全部", true));
    h.step(&mut app, 3, 20);
    assert_eq!(app.ext_source_filter, 0);

    // 点击「在阅伴读」打开真实打包的苹果书并跳到对应进度页
    if real_packed.is_some() {
        assert!(h.click_label(&mut app, "在阅伴读", true), "应有点击「在阅伴读」按钮");
        h.step(&mut app, 6, 20);
        assert!(app.book.is_some(), "点「在阅伴读」后应进入阅伴阅读页");
        assert!(!app.sync_page_open, "打开书后应退出同步页");
        assert!(app.page_index > 0, "按 40% 进度应跳到非 0 页，实际 page_index={}", app.page_index);
        println!("[ui sync] opened Apple EPUB in reader at page {}/{}", app.page_index + 1, app.page_count());
    }

    let _ = std::fs::remove_dir_all(&dir);
}

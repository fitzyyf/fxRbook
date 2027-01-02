use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::preview::HeadlessUi;
use crate::state::ReaderApp;
use crate::zlib_client::ZlibBookItem;
use crate::zlib_ui::ZlibSiteProbeUi;

fn temp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("fxr_zlib_test_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn fake_book(id: &str, title: &str, ext: &str) -> ZlibBookItem {
    ZlibBookItem {
        id: id.into(), title: title.into(), author: "测试作者".into(), year: "2025".into(),
        language: "Chinese".into(), extension: ext.into(), filesize: "2.4 MB".into(),
        publisher: "测试出版社".into(), href: format!("/book/{id}/t.html"), download_path: format!("/dl/{id}"),
    }
}

#[test]
fn ui_zlib_page_sites_panel_switch_and_pixel_render() {
    let dir = temp_dir("ui_local");
    let mut app = ReaderApp::new(dir.clone(), false, None);
    app.force_silent_tts = true;
    app.update_auto_checked = true;
    app.zlib_probed_once = true; // 本测试不触发联网探测
    app.zlib_site = "https://libb.la".into();
    app.zlib_results = vec![
        fake_book("b1", "置身事内：中国政府与经济发展", "epub"),
        fake_book("b2", "Python 编程艺术", "pdf"),
    ];
    app.zlib_sites = vec![
        ZlibSiteProbeUi { site: "https://z-lib.by".into(), ok: true, latency_ms: 2100, note: "可用".into() },
        ZlibSiteProbeUi { site: "https://libb.la".into(), ok: true, latency_ms: 2600, note: "可用".into() },
        ZlibSiteProbeUi { site: "https://z-lib.sk".into(), ok: false, latency_ms: 500, note: "站点防护拦截".into() },
    ];
    app.zlib_status_text = "本地测试数据已就绪".into();

    let mut h = HeadlessUi::new(1360.0, 880.0, 1.0);
    h.step(&mut app, 4, 20);
    assert!(h.click_label(&mut app, "Z-Library 找书", true), "书架右上角应有 Z-Library 找书入口");
    h.step(&mut app, 5, 20);
    assert!(app.zlib_page_open);
    assert!(h.has_label("下载并导入"));

    assert!(h.has_label("找书设置"), "找书页只保留一个「找书设置」跳转按钮");
    assert!(!h.has_label("可用地址"), "找书页不再堆放可用地址大面板");

    // 像素断言：找书页书籍标题真实画在屏幕上（不在 0 高 scroll 里被裁掉）
    let book_rect = {
        let tree = h.ctx.accessibility();
        tree.nodes.iter().find_map(|(_, n)| {
            if n.value() == Some("置身事内：中国政府与经济发展") { n.bounds() } else { None }
        }).expect("首本书标题 bounds")
    };
    assert!(book_rect.y1 < 880.0 && book_rect.y1 > 100.0, "首本书应在可视区域内：{book_rect:?}");
    let snap = h.target.snapshot();
    let sx = snap.width as f64 / 1360.0;
    let sy = snap.height as f64 / 880.0;
    let mut dark = 0u32;
    for y in (book_rect.y0 * sy) as usize..(book_rect.y1 * sy) as usize {
        for x in (book_rect.x0 * sx) as usize..(book_rect.x1 * sx) as usize {
            if ((snap.pixels[y * snap.width as usize + x] >> 16) & 0xFF) < 150 {
                dark += 1;
            }
        }
    }
    println!("[zlib ui] title bounds={book_rect:?} dark_pixels={dark}");
    assert!(dark > 40, "首本书标题必须真实绘制出像素，实际 dark={dark}");

    // 点「找书设置」进入统一设置页，展开已预置的可用地址列表（不触发联网）
    assert!(h.click_label(&mut app, "找书设置", true));
    assert!(app.settings_page_open, "点找书设置应打开统一设置页");
    app.zlib_show_sites = true;
    h.step(&mut app, 5, 20);
    assert!(h.has_label("当前使用"), "设置页里显示当前使用站点");

    // 点击非当前行「使用」按钮切换站点（本地状态立即切换）
    assert!(h.click_label(&mut app, "使用", true));
    assert_eq!(app.zlib_site, "https://z-lib.by", "在设置页点「使用」应立即切换当前站点");

    // 回到找书页继续验证格式筛选
    app.open_zlib_page();
    h.step(&mut app, 4, 20);
    // 格式筛选切换按钮
    assert!(h.click_label(&mut app, "PDF", true));
    assert_eq!(app.zlib_ext_filter, "pdf");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn zlib_worker_self_heals_broken_site_and_fetches_live_epub_results() {
    let dir = temp_dir("worker_heal");
    let mut app = ReaderApp::new(dir.clone(), false, None);
    app.force_silent_tts = true;
    app.update_auto_checked = true;
    app.zlib_site = "https://127.0.0.1:9".into(); // 故意设成连不上的本地 9 端口

    app.start_zlib_search(1);
    // 设好关键词再触发一次（start_zlib_search 要求非空关键词）
    app.zlib_query = "Python".into();
    app.zlib_ext_filter = "epub".into();
    app.zlib_lang_filter = "all".into();
    app.start_zlib_search(1);

    let deadline = Instant::now() + Duration::from_secs(75);
    while Instant::now() < deadline {
        app.poll_zlib_events();
        if !app.zlib_searching {
            break;
        }
        std::thread::sleep(Duration::from_millis(150));
    }

    println!("[zlib worker heal] active_site={} results={} status={}", app.zlib_site, app.zlib_results.len(), app.zlib_status_text);
    assert!(!app.zlib_searching, "搜索应在限定时间内完成");
    assert_ne!(app.zlib_site, "https://127.0.0.1:9", "坏站点失败后 worker 必须自动切换到可用镜像");
    assert!(app.zlib_results.len() >= 10, "自愈后应返回真实搜索结果");
    assert!(app.zlib_results.iter().all(|i| i.extension == "epub"), "结果应全部为 epub");

    let _ = fs::remove_dir_all(&dir);
}

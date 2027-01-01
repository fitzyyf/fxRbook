//! 用真实可用地址探测和真实中文搜索结果生成阅伴 Z-Library 页面三张预览截图。

use std::path::PathBuf;

use fxrbook::preview::HeadlessUi;
use fxrbook::state::ReaderApp;
use fxrbook::zlib_client::{candidate_sites_for_data, ZlibClient};

fn main() {
    let dir = PathBuf::from("/tmp/fxr_zlib_preview_data");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let probes = ZlibClient::probe_sites_parallel(candidate_sites_for_data(&dir, &[]));
    let best_site = probes.iter().find(|p| p.ok).map(|p| p.site.clone()).unwrap_or_else(|| "https://libb.la".into());
    let mut client = ZlibClient::new(&best_site);
    let items = client.search("Python", "epub", "chinese", 1).expect("真实中文搜索应成功");
    println!("preview site={best_site} items={} ok_sites={}", items.len(), probes.iter().filter(|p| p.ok).count());

    let mut app = ReaderApp::new(dir.clone(), false, None);
    app.force_silent_tts = true;
    app.update_auto_checked = true;
    app.zlib_page_open = true;
    app.zlib_site = best_site.clone();
    app.zlib_query = "Python".into();
    app.zlib_ext_filter = "epub".into();
    app.zlib_lang_filter = "chinese".into();
    app.zlib_results = items;
    app.zlib_sites = probes.into_iter().map(|p| fxrbook::zlib_ui::ZlibSiteProbeUi {
        site: p.site, ok: p.ok, latency_ms: p.latency_ms, note: p.note,
    }).collect();
    app.zlib_status_text = format!("「Python」第 1 页 · {} 条结果", app.zlib_results.len());

    let mut h = HeadlessUi::new(1360.0, 880.0, 2.0);

    app.zlib_show_sites = false;
    app.zlib_show_settings = false;
    h.step(&mut app, 8, 20);
    h.save_png(&PathBuf::from("/tmp/fxrbook_shots/18_zlib_search_main.png")).unwrap();

    app.zlib_show_sites = true;
    app.zlib_show_settings = false;
    h.step(&mut app, 6, 20);
    h.save_png(&PathBuf::from("/tmp/fxrbook_shots/19_zlib_sites_panel.png")).unwrap();

    app.zlib_show_sites = false;
    app.zlib_show_settings = true;
    h.step(&mut app, 6, 20);
    h.save_png(&PathBuf::from("/tmp/fxrbook_shots/20_zlib_settings.png")).unwrap();

    println!("saved 3 zlib preview pngs");
    let _ = std::fs::remove_dir_all(&dir);
}

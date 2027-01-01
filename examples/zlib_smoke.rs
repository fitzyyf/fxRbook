//! Z-Library 客户端真实联网冒烟：可用地址探测、PoW 自动过墙、多条件搜索、登录拒绝保护、限额不误下 HTML。

use std::sync::atomic::AtomicBool;
use fxrbook::zlib_client::{candidate_sites_for_data, ZlibClient};

fn main() {
    let d = std::path::PathBuf::from("/tmp/fxr_zlib_smoke_data");
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();

    // 1. 并发探测内置可用地址
    let cands = candidate_sites_for_data(&d, &[]);
    let probes = ZlibClient::probe_sites_parallel(cands);
    let ok_sites: Vec<String> = probes.iter().filter(|p| p.ok).map(|p| p.site.clone()).collect();
    for p in &probes {
        println!("[probe] {} ok={} {}ms note={}", p.site, p.ok, p.latency_ms, p.note);
    }
    assert!(ok_sites.len() >= 2, "至少应有 2 个内置可用地址通过探测");

    // 2. 用第一个可用地址做真实搜索
    let mut client = ZlibClient::load_session(&d);
    client.site = ok_sites[0].clone();
    client.cookies = fxrbook::zlib_client::ZlibClient::new(&client.site).cookies;

    // 依次试 ok_sites 找到搜索返回 >10 条的站点
    let mut chosen_client = client;
    for s in &ok_sites {
        let mut c = ZlibClient::load_session(&d);
        c.site = s.clone();
        match c.search("Python programming", "epub", "english", 1) {
            Ok(items) if items.len() >= 10 => {
                println!("[search EPUB English] site={s} count={} first={:?}", items.len(), items.first().map(|i| (&i.title, &i.extension, &i.filesize, &i.download_path)));
                assert!(items.iter().all(|i| i.extension == "epub"), "EPUB 筛选结果应都是 epub");
                chosen_client = c;
                break;
            }
            other => println!("[search try] {s} -> {:?}", other.as_ref().map(|v| v.len()).map_err(|e| e.as_str())),
        }
    }
    assert!(!chosen_client.site.is_empty());

    // 中文 + EPUB 搜索
    let zh = chosen_client.search("Python", "epub", "chinese", 1).expect("中文 epub 搜索成功");
    println!("[search EPUB Chinese] count={} langs={:?} sample={:?}", zh.len(), zh.iter().take(3).map(|i| i.language.clone()).collect::<Vec<_>>(), zh.first().map(|i| i.title.clone()));
    assert!(zh.len() >= 10, "中文搜索也应返回多条结果");
    assert!(zh.iter().take(10).all(|i| i.extension == "epub"));

    // 官方 /access-info 域名拉取
    match chosen_client.fetch_official_sites() {
        Ok(list) => println!("[official sites] {:?}", list),
        Err(e) => println!("[official sites] err={e}"),
    }

    // 假账号登录必须失败返回 Incorrect，且不写包含密码的文件
    let mut bad = ZlibClient::new(&chosen_client.site);
    let lr = bad.login_password("nonexistent_selftest_user@example.com", "WrongPassword_12345!", &d);
    match lr {
        Ok(m) => panic!("假密码不应登录成功：{m}"),
        Err(e) => println!("[fake login] rejected as expected: {e}"),
    }
    let sess_raw = std::fs::read_to_string(d.join("zlib_session.json")).unwrap_or_default();
    assert!(!sess_raw.contains("WrongPassword"), "密码绝不允许写入会话文件");

    // 下载安全测试：游客若触发限额或 HTML 中转页必须返回 Err，绝不把 HTML 存成 .pdf/.epub
    if let Some(item) = zh.first().cloned() {
        let cancel = AtomicBool::new(false);
        let dl_dir = d.join("downloads");
        let r = chosen_client.download_book(&item, &dl_dir, &cancel, &|done, total| {
            if done % (2 * 1024 * 1024) < 65536 {
                println!("[dl progress] {done}/{total}");
            }
        });
        match r {
            Ok(p) => {
                let head = std::fs::read(&p).unwrap();
                assert!(head.starts_with(b"PK\x03\x04") || head.starts_with(b"%PDF"), "下载文件必须是真 EPUB/PDF 魔数");
                println!("[download] OK real file: {} ({} bytes)", p.display(), head.len());
            }
            Err(e) => {
                println!("[download] safely rejected non-book/limit: {e}");
                let bad_files: Vec<_> = std::fs::read_dir(&dl_dir).into_iter().flatten().filter_map(|x| x.ok()).collect();
                assert!(bad_files.is_empty(), "失败时不应留下任何 .pdf/.epub 假书文件");
            }
        }
    }

    let _ = std::fs::remove_dir_all(&d);
    println!("ZLIB_SMOKE_OK");
}

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::external_sync::{self, ExternalSyncStore, SyncSource};
use crate::preview::HeadlessUi;
use crate::state::ReaderApp;
use crate::weread_api::{self, QrPollState};

fn tmp_dir(tag: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("fxr_selftest_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn weread_invalid_cookie_rejected_over_network_and_keeps_existing_notes() {
    let mut store = ExternalSyncStore::default();
    store.notes.push(crate::external_sync::ExternalNote {
        id: "existing_keep_me".into(), source: SyncSource::AppleBooks, external_book_id: "b1".into(),
        book_title: "原有书".into(), chapter: String::new(), text: "原有笔记不能因失败被清掉".into(),
        note: String::new(), color_idx: 1, kind_label: "划线".into(), date_str: "2026-12-31".into(), sort_ts: 1,
    });
    let before_len = store.notes.len();
    let r = weread_api::sync_weread_online("wr_skey=definitely_invalid_selftest_cookie; wr_vid=10000001", &mut store, &|_| {});
    let err = match r { Ok(_) => panic!("假 Cookie 必须返回 Err，绝不能假装同步成功"), Err(e) => e };
    println!("[selftest cookie] invalid cookie error={err}");
    assert!(err.contains("无效") || err.contains("过期") || err.contains("失败"), "错误文案需明确：{err}");
    assert_eq!(store.notes.len(), before_len, "登录态无效时不应破坏已有笔记库");
    assert_eq!(store.notes[0].id, "existing_keep_me");
}

#[test]
fn weread_real_qr_session_and_cancel_interrupts_long_poll() {
    let d = tmp_dir("qr_cancel");
    let qr = weread_api::start_qr_session(&d).expect("real WeChat QR fetch should succeed");
    assert!(qr.png_path.exists(), "二维码 PNG 应已落盘");
    let bmp = cpui::Bitmap::from_png(&fs::read(&qr.png_path).unwrap()).expect("PNG 可被 Bitmap 解码");
    let (w, h) = bmp.size();
    println!("[selftest qr] got real QR session, png_size={}x{}", w, h);
    assert!(w >= 200 && h >= 200, "二维码图片尺寸应正常可扫：{w}x{h}");

    // 真实后台长轮询 0.6 秒后触发取消 -> 必须迅速返回「已取消」而非卡死或假成功
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_c = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(600));
        cancel_c.store(true, Ordering::Relaxed);
    });
    let t0 = Instant::now();
    let res = weread_api::poll_qr_until_login(&qr, &cancel, 30, &|_| {});
    let elapsed = t0.elapsed();
    let e = match res { Ok(_) => panic!("未扫码又取消时必须返回 Err"), Err(e) => e };
    println!("[selftest qr] cancel result={e} elapsed_ms={}", elapsed.as_millis());
    assert!(e.contains("取消"), "取消应返回已取消提示：{e}");
    assert!(elapsed.as_millis() < 6500, "优化后取消应在 6.5 秒内及时退出（优化前约 15.4s），实际 {}ms", elapsed.as_millis());

    assert_eq!(weread_api::parse_qr_poll_text("window.wx_errcode=408;window.wx_code='';"), QrPollState::Waiting);
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn headless_full_worker_file_import_merge_export_and_ui_clicks() {
    let dir = tmp_dir("worker_flow");
    let mut app = ReaderApp::new(dir.clone(), false, None);
    app.force_silent_tts = true;
    app.update_auto_checked = true;

    // 先真实同步苹果图书到本测试隔离目录（只读苹果库）
    let _ = external_sync::sync_apple_books(&dir);
    app.ext_store = external_sync::load_store(&dir);
    let apple_title = app.ext_store.books.iter()
        .find(|b| b.source == SyncSource::AppleBooks && b.progress_known)
        .map(|b| b.title.clone())
        .expect("本机应有苹果图书");

    // 写一份真实风格的微信读书导出 TXT 文件，后台 worker 导入
    let txt_path = dir.join("weread_export_real_style.txt");
    fs::write(
        &txt_path,
        format!(
            "书名：{apple_title}\n作者：测试微信来源\n\n◆ 第一章 起点\n> 自测微信读书划线：系统思考比局部优化更重要\n> 自测微信读书批注关联原文\n真正的批注想法：结合苹果图书一起看才有上下文\n\n书名：微信独有的一本书\n作者：另一位作者\n◆ 序章\n> 这本微信书只有微信有，用来验证来源筛选\n"
        ),
    )
    .unwrap();

    let base_notes = app.ext_store.notes.len();
    app.start_import_weread_notes(txt_path.clone());
    assert!(app.ext_sync_busy, "开始导入后应进入后台 busy 状态");

    let mut h = HeadlessUi::new(1360.0, 880.0, 1.0);
    h.step(&mut app, 4, 20);
    // 等后台 worker 导入完成
    for _ in 0..60 {
        app.poll_ext_events();
        if !app.ext_sync_busy {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!app.ext_sync_busy, "后台导入应在限定时间内完成");
    let added_now = app.ext_store.notes.len() - base_notes;
    println!("[selftest worker] imported new notes={added_now} status={}", app.ext_sync_status);
    assert_eq!(added_now, 3, "应新增 3 条微信笔记，实际 {added_now}");

    // 再导入同一文件 -> 幂等新增 0 条
    app.start_import_weread_notes(txt_path);
    for _ in 0..60 {
        app.poll_ext_events();
        if !app.ext_sync_busy { break; }
        std::thread::sleep(Duration::from_millis(30));
    }
    assert_eq!(app.ext_store.notes.len(), base_notes + 3, "重复导入同一文件不能产生重复笔记");

    // 打开同步页并点击「微信读书」筛选 -> 只显示微信条目；再搜索原文验证全文检索
    app.sync_page_open = true;
    app.book = None;
    h.step(&mut app, 5, 20);
    assert!(h.click_label(&mut app, "微信读书", true));
    h.step(&mut app, 4, 20);
    assert_eq!(app.ext_source_filter, 2);
    let filtered_groups = external_sync::build_merged_groups(&app.ext_store, Some(SyncSource::WeRead), "");
    assert!(filtered_groups.iter().any(|g| g.title == "微信独有的一本书"));

    // 同名书合并组包含苹果与微信两来源
    let all_groups = external_sync::build_merged_groups(&app.ext_store, None, "");
    let merged = all_groups.iter().find(|g| g.title == apple_title).expect("同名合并组");
    assert!(merged.sources.iter().any(|s| s.source == SyncSource::AppleBooks) && merged.sources.iter().any(|s| s.source == SyncSource::WeRead));

    // 导出 Markdown 到文件并核验内容（纯写文件不开 Finder）
    let out_md = dir.join("export.md");
    app.export_combined_notes_to_path(&out_md).unwrap();
    let md = fs::read_to_string(&out_md).unwrap();
    assert!(md.contains("自测微信读书划线") && md.contains("苹果图书") && md.contains("微信读书"));

    let _ = fs::remove_dir_all(&dir);
}

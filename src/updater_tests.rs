use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::delta;
use crate::updater::{
    install_staged_into_target, plan_upgrade, run_upgrade_pipeline, version_is_newer, UpdateEvent,
};
use crate::updater_net::{self, DeltaAssetSpec, GithubAsset, GithubRelease, UpdateManifest};

fn temp_root(tag: &str) -> PathBuf {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().subsec_nanos();
    let p = std::env::temp_dir().join(format!("fxr_upd_{tag}_{}_{nanos}", std::process::id()));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}

/// 生成真实 Mach-O 二进制并 ad-hoc 签名的迷你 .app，用于验证 codesign 全链路
fn make_signed_app(dir: &Path, version: &str, extra_payload: &[u8]) -> PathBuf {
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir.join("Contents/MacOS")).unwrap();
    std::fs::create_dir_all(dir.join("Contents/Resources")).unwrap();
    let exe = std::env::current_exe().unwrap();
    std::fs::copy(&exe, dir.join("Contents/MacOS/fxrbook")).unwrap();
    let mut res = vec![0x5Au8; 4096];
    res.extend_from_slice(extra_payload);
    std::fs::write(dir.join("Contents/Resources/payload.bin"), &res).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir.join("Contents/MacOS/fxrbook"), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::write(
        dir.join("Contents/Info.plist"),
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict><key>CFBundleExecutable</key><string>fxrbook</string><key>CFBundleIdentifier</key><string>com.fxrb.test.upd</string><key>CFBundleName</key><string>阅伴</string><key>CFBundleShortVersionString</key><string>{version}</string><key>CFBundleVersion</key><string>{version}</string></dict></plist>\n"
        ),
    )
    .unwrap();
    std::fs::write(dir.join("Contents/Resources/unchanged.txt"), vec![b'A'; 8192]).unwrap();
    let st = Command::new("codesign").args(["--force", "--deep", "--sign", "-"]).arg(dir).output().unwrap();
    assert!(st.status.success(), "codesign sign failed: {}", String::from_utf8_lossy(&st.stderr));
    delta::verify_codesign(dir).expect("signed app must pass strict verify");
    dir.to_path_buf()
}

fn zip_app(app_path: &Path, out_zip: &Path) {
    let parent = app_path.parent().unwrap();
    let st = Command::new("ditto")
        .arg("-c")
        .arg("-k")
        .arg("--keepParent")
        .arg(app_path)
        .arg(out_zip)
        .current_dir(parent)
        .output()
        .unwrap();
    assert!(st.status.success(), "ditto zip failed: {}", String::from_utf8_lossy(&st.stderr));
}

#[test]
fn version_compare_and_strict_plan_rules() {
    assert!(version_is_newer("0.1.0", "0.1.1"));
    assert!(version_is_newer("0.1.2", "0.1.10"));
    assert!(!version_is_newer("0.1.2", "0.1.2"));
    assert!(!version_is_newer("0.2.0", "0.1.9"));

    let rel = GithubRelease {
        tag_name: "v0.1.2".into(),
        version: "0.1.2".into(),
        html_url: String::new(),
        assets: vec![
            GithubAsset { name: "update-manifest.json".into(), download_url: "m".into(), size: 500 },
            GithubAsset { name: "fxrbook-v0.1.2-macos-arm64.zip".into(), download_url: "u-full".into(), size: 11_000_000 },
            GithubAsset { name: "fxrbook-0.1.1-to-0.1.2.delta.zip".into(), download_url: "u-delta".into(), size: 800_000 },
        ],
    };
    let m = UpdateManifest {
        version: "0.1.2".into(),
        asset_full: "fxrbook-v0.1.2-macos-arm64.zip".into(),
        full_sha256: "aa".into(),
        deltas: vec![DeltaAssetSpec {
            from: "0.1.1".into(),
            asset: "fxrbook-0.1.1-to-0.1.2.delta.zip".into(),
            sha256: "bb".into(),
        }],
    };

    // 1. 精确基线命中增量
    let p = plan_upgrade("0.1.1", &rel, Some(&m)).unwrap();
    assert!(p.delta.is_some() && p.delta.as_ref().unwrap().url == "u-delta");
    // 2. 跨版本（0.1.0）绝不抓别人 0.1.1 的增量，直接全量
    let p_cross = plan_upgrade("0.1.0", &rel, Some(&m)).unwrap();
    assert!(p_cross.delta.is_none(), "跨版本不能抓非当前基线的增量包");
    assert_eq!(p_cross.full.url, "u-full");
    // 3. manifest 版本与 Release 不一致时忽略增量并回退全量
    let m_bad = UpdateManifest { version: "0.1.1".into(), ..m.clone() };
    let p_mismatch = plan_upgrade("0.1.1", &rel, Some(&m_bad)).unwrap();
    assert!(p_mismatch.delta.is_none());
    // 4. 没有 manifest 时按命名约定兜底全量
    let p_nomanifest = plan_upgrade("0.1.1", &rel, None).unwrap();
    assert!(p_nomanifest.delta.is_none() && p_nomanifest.full.url == "u-full");
}

#[test]
fn swap_atomic_success_and_bad_staging_keeps_original() {
    let root = temp_root("swap");
    let target = make_signed_app(&root.join("阅伴.app"), "0.1.0", b"old-binary-tail");
    let stage_dir = root.join(".stage_test");
    std::fs::create_dir_all(&stage_dir).unwrap();
    let cand = make_signed_app(&stage_dir.join("new.app"), "0.1.1", b"new-binary-tail");

    // 版本不符拒绝换入且原包不动
    let bad_cand = make_signed_app(&stage_dir.join("wrongver.app"), "0.1.0", b"wrong");
    assert!(install_staged_into_target(&target, &bad_cand, "0.1.1", true).is_err());
    assert_eq!(delta::app_version(&target).unwrap(), "0.1.0");

    // 正确换入后目标变为 0.1.1 且签名严格通过
    install_staged_into_target(&target, &cand, "0.1.1", true).unwrap();
    assert_eq!(delta::app_version(&target).unwrap(), "0.1.1");
    delta::verify_codesign(&target).unwrap();

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn e2e_http_mock_delta_first_and_corrupt_falls_back_to_full() {
    let root = temp_root("e2e_http");
    // 1. 准备基准 v0.1.0 和目标 v0.1.1（真实 Mach-O + 修改二进制 + 新签名）
    let new_ref = make_signed_app(&root.join("ref_new.app"), "0.1.1", b"v0.1.1-only-code-section-abcdefg");
    std::fs::write(new_ref.join("Contents/Resources/added.txt"), b"brand new resource file").unwrap();
    // 资源文件变动后重签
    Command::new("codesign").args(["--force", "--deep", "--sign", "-"]).arg(&new_ref).output().unwrap();

    let full_zip = root.join("fxrbook-v0.1.1-macos-arm64.zip");
    zip_app(&new_ref, &full_zip);
    let full_sha = delta::sha256_file(&full_zip).unwrap();
    let full_size = std::fs::metadata(&full_zip).unwrap().len();

    // 2. 搭建本地模拟 GitHub 服务所需资产（随后对每个 target 单独生成 delta）
    let target = make_signed_app(&root.join("阅伴.app"), "0.1.0", b"v0.1.0-base-code");
    let stage_ref_old = root.join("baseline_old.app");
    assert!(Command::new("ditto").arg(&target).arg(&stage_ref_old).output().unwrap().status.success());
    let delta_zip = root.join("fxrbook-0.1.0-to-0.1.1.delta.zip");
    let rep = delta::build_delta(&target, &new_ref, &delta_zip).unwrap();
    let delta_sha = delta::sha256_file(&delta_zip).unwrap();

    let manifest = UpdateManifest {
        version: "0.1.1".into(),
        asset_full: "fxrbook-v0.1.1-macos-arm64.zip".into(),
        full_sha256: full_sha.clone(),
        deltas: vec![DeltaAssetSpec {
            from: "0.1.0".into(),
            asset: "fxrbook-0.1.0-to-0.1.1.delta.zip".into(),
            sha256: delta_sha.clone(),
        }],
    };
    std::fs::write(root.join("update-manifest.json"), serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();

    let meta_path = root.join("latest.json");
    let stop = Arc::new(AtomicBool::new(false));
    let listener2 = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener2.local_addr().unwrap().port();
    listener2.set_nonblocking(true).unwrap();
    let base_url = format!("http://127.0.0.1:{port}");
    let api_json = serde_json::json!({
        "tag_name": "v0.1.1",
        "html_url": "https://github.com/example/releases/v0.1.1",
        "assets": [
            { "name": "update-manifest.json", "browser_download_url": format!("{base_url}/manifest.json"), "size": 600 },
            { "name": "fxrbook-v0.1.1-macos-arm64.zip", "browser_download_url": format!("{base_url}/full.zip"), "size": full_size },
            { "name": "fxrbook-0.1.0-to-0.1.1.delta.zip", "browser_download_url": format!("{base_url}/delta.zip"), "size": rep.delta_zip_bytes }
        ]
    }).to_string();
    std::fs::write(&meta_path, api_json).unwrap();
    let mut routes2 = HashMap::new();
    routes2.insert("/full.zip".to_string(), "fxrbook-v0.1.1-macos-arm64.zip".to_string());
    routes2.insert("/delta.zip".to_string(), "fxrbook-0.1.0-to-0.1.1.delta.zip".to_string());
    routes2.insert("/manifest.json".to_string(), "update-manifest.json".to_string());
    routes2.insert("/latest".to_string(), "latest.json".to_string());
    let routes2 = Arc::new(routes2);
    let root_c = root.clone();
    let stop_c = stop.clone();
    std::thread::spawn(move || {
        while !stop_c.load(Ordering::Relaxed) {
            match listener2.accept() {
                Ok((mut stream, _)) => {
                    stream.set_nonblocking(false).ok();
                    stream.set_read_timeout(Some(Duration::from_secs(3))).ok();
                    let mut head = [0u8; 1024];
                    let n = stream.read(&mut head).unwrap_or(0);
                    let req = String::from_utf8_lossy(&head[..n]).to_string();
                    let p = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let body = routes2.get(&p).map(|rel| std::fs::read(root_c.join(rel)).unwrap_or_default()).unwrap_or_default();
                    let code = if routes2.contains_key(&p) { "200 OK" } else { "404 Not Found" };
                    let hdr = format!("HTTP/1.1 {code}\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(&body);
                }
                Err(_) => std::thread::sleep(Duration::from_millis(5)),
            }
        }
    });

    // 场景 A：正常增量升级（真实 HTTP 下载 + 真实合并 + codesign + 原子换入）
    let rel = updater_net::fetch_latest_release_from(&format!("{base_url}/latest")).unwrap();
    let m_fetch = updater_net::fetch_update_manifest(&rel).expect("fetch manifest over local http");
    let plan_a = plan_upgrade("0.1.0", &rel, Some(&m_fetch)).unwrap();
    assert!(plan_a.delta.is_some(), "v0.1.0 应命中精确增量计划");
    let mut events_a = Vec::new();
    let data_dir_a = root.join("data_a");
    let info_a = run_upgrade_pipeline(&target, &plan_a, &data_dir_a, false, &mut |ev| events_a.push(ev)).unwrap();
    assert!(!info_a.used_full, "增量应直接成功不走全量");
    assert!(info_a.bytes_downloaded <= delta_zip_bytes_of(&delta_zip), "只下载增量包");
    assert_eq!(delta::app_version(&target).unwrap(), "0.1.1");
    delta::verify_codesign(&target).unwrap();
    assert_eq!(std::fs::read(target.join("Contents/Resources/added.txt")).unwrap(), b"brand new resource file");

    // 场景 B：模拟增量损坏（截断下载文件）-> 真实 SHA 校验拦截 -> 自动回退完整包成功
    let target_b = root.join("target_b.app");
    assert!(fs_extra(&stage_ref_old, &target_b), "复制与基线逐字节一致的旧包");
    let mut events_b = Vec::new();
    let data_dir_b = root.join("data_b");
    let info_b = run_upgrade_pipeline(&target_b, &plan_a, &data_dir_b, true, &mut |ev| events_b.push(ev)).unwrap();
    assert!(info_b.used_full, "增量损坏后必须回退全量并成功升级");
    assert_eq!(delta::app_version(&target_b).unwrap(), "0.1.1");
    delta::verify_codesign(&target_b).unwrap();
    assert!(events_b.iter().any(|e| matches!(e, UpdateEvent::Notice { text } if text.contains("自动改用完整包"))), "必须发出回退全量事件");

    stop.store(true, Ordering::Relaxed);
    let _ = std::fs::remove_dir_all(&root);
}

fn delta_zip_bytes_of(p: &Path) -> u64 {
    std::fs::metadata(p).map(|m| m.len()).unwrap_or(u64::MAX)
}

fn fs_extra(src: &Path, dst: &Path) -> bool {
    let _ = std::fs::remove_dir_all(dst);
    Command::new("ditto").arg(src).arg(dst).output().map(|o| o.status.success()).unwrap_or(false)
}

#[test]
fn ui_update_banner_hidden_by_default_and_only_appears_below_topbar_on_new_version() {
    use crate::preview::HeadlessUi;
    use crate::state::ReaderApp;
    use crate::updater::{UpdateEvent, UpdateUiKind};

    let dir = temp_root("ui_upd");

    let mut app = ReaderApp::new(dir.clone(), false, None);
    app.force_silent_tts = true;
    app.update_auto_checked = true; // 测试中关闭 5s 自动联网检查

    let mut h = HeadlessUi::new(1280.0, 820.0, 1.0);
    h.step(&mut app, 5, 20);
    assert!(h.has_label("设置"), "书架默认有「设置」入口");
    assert!(!h.has_label("立即升级"), "平时不出现立即升级提示胶囊");
    assert!(h.click_label(&mut app, "设置", true), "点击书架「设置」进入设置页");
    h.step(&mut app, 5, 20);
    assert!(app.settings_page_open);
    assert!(h.has_label("检查更新"), "设置页提供「检查更新」按钮");

    // 注入发现新版本 -> 顶部提示出现 + 设置页按钮变成「升级 v0.2.0」
    app.apply_update_event(UpdateEvent::Available {
        version: "0.2.0".into(),
        summary: "增量包 120 KB".into(),
        bytes: 120_000,
        is_delta: true,
    });
    h.step(&mut app, 4, 20);
    assert!(h.has_label("立即升级"), "有新版本时应出现「立即升级」按钮");
    assert!(h.has_label("升级 v0.2.0"), "设置页升级按钮同步变为升级入口");

    // 点「稍后」收起提示，设置页仍保留「升级 v0.2.0」按钮可手动升级
    assert!(h.click_label(&mut app, "稍后", true));
    h.step(&mut app, 4, 20);
    assert_eq!(app.update_state.kind, UpdateUiKind::Hidden);
    assert!(!h.has_label("立即升级"));
    assert!(h.has_label("升级 v0.2.0"));

    // 阅读页里验证横幅严格位于 48px 顶栏下方，绝不与融合红绿灯/标题重叠
    app.close_to_library();
    let epubs: Vec<_> = std::fs::read_dir(dir.join("samples")).unwrap().filter_map(|e| {
        let p = e.ok()?.path();
        if p.extension().map(|s| s == "epub").unwrap_or(false) { Some(p) } else { None }
    }).collect();
    app.open_book(&epubs[0]).unwrap();
    app.update_state.kind = UpdateUiKind::Available;
    app.update_state.target_version = "0.2.0".into();
    app.update_state.status_text = "新版本 v0.2.0 · 增量包 120 KB".into();
    h.step(&mut app, 5, 20);
    assert!(h.has_label("立即升级"));
    let btn_y0 = h.ctx.accessibility().nodes.iter().find_map(|(_, n)| {
        if n.label() == Some("立即升级") { n.bounds().map(|r| r.y0) } else { None }
    }).expect("立即升级按钮 bounds");
    assert!(btn_y0 >= 48.0, "升级横幅必须在 48px 顶栏下方，不能压顶栏：btn_y0={btn_y0}");
    // 加入横幅后底部「连读」控件必须仍在窗口可视高度内不被挤出去
    let bottom_y1 = h.ctx.accessibility().nodes.iter().find_map(|(_, n)| {
        if n.label() == Some("朗读本页") { n.bounds().map(|r| r.y1) } else { None }
    }).expect("底部朗读本页 bounds");
    assert!(bottom_y1 <= 820.5, "横幅不能把底部工具条挤出窗口：朗读本页 y1={bottom_y1}");

    let _ = std::fs::remove_dir_all(&dir);
}

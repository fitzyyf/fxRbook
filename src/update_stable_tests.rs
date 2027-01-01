use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::thread;

use crate::state::ReaderApp;
use crate::updater::version_is_newer;
use crate::updater_net::fetch_release_from_channel;
use crate::zlib_client::{book_dest_filename, ZlibClient};

#[test]
fn semver_stable_and_prerelease_ordering_rules() {
    assert!(version_is_newer("0.1.2", "0.1.10"));
    assert!(version_is_newer("0.2.0", "0.2.1-preview.1"));
    assert!(version_is_newer("0.2.1-preview.1", "0.2.1"), "预览版必须能升级到同号正式稳定版！");
    assert!(version_is_newer("0.2.1-preview.1", "0.2.1-preview.2"));
    assert!(version_is_newer("0.2.1-preview.2", "0.2.1-preview.10"), "数字标识按数值比较 10>2");
    assert!(!version_is_newer("0.2.1", "0.2.1-preview.9"), "正式版不应回退到同号预览版");
    assert!(!version_is_newer("0.2.1", "v0.2.1"));
    assert!(version_is_newer("0.2.1-alpha", "0.2.1-alpha.1"));
    assert!(version_is_newer("0.2.1-1", "0.2.1-alpha"), "数字标识低于字母标识（SemVer 规范）");
    assert!(!version_is_newer("0.2.1+build1", "0.2.1+build2"), "+build 元数据不影响版本先后");
}

fn serve_fixed_json(body: String, calls: usize) -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let h = thread::spawn(move || {
        for _ in 0..calls {
            if let Ok((mut s, _)) = listener.accept() {
                let mut buf = [0u8; 2048];
                let _ = s.read(&mut buf);
                let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body);
                let _ = s.write_all(resp.as_bytes());
                let _ = s.flush();
            }
        }
    });
    (format!("http://{addr}/releases"), h)
}

#[test]
fn release_channel_selection_stable_vs_preview_and_graduation() {
    let body1 = r#"[
        {"tag_name":"v0.1.2","prerelease":false,"draft":false,"html_url":"https://gh/0.1.2"},
        {"tag_name":"v0.3.0-preview.2","prerelease":true,"draft":false,"html_url":"https://gh/p2"},
        {"tag_name":"v9.9.9","prerelease":false,"draft":true,"html_url":"https://gh/draft"}
    ]"#;
    let (url1, h1) = serve_fixed_json(body1.to_string(), 2);
    let stable = fetch_release_from_channel(&url1, false).unwrap();
    assert_eq!(stable.version, "0.1.2", "稳定通道在更高预览版存在时必须仍选正式稳定版，也不拿 draft");
    let prev = fetch_release_from_channel(&url1, true).unwrap();
    assert_eq!(prev.version, "0.3.0-preview.2", "含预览通道应选到最新预览版");
    h1.join().unwrap();

    // 同号正式稳定版出现后，含预览通道也自动毕业到正式版（0.2.1 > 0.2.1-preview.1）
    let body3 = r#"[
        {"tag_name":"v0.2.1-preview.1","prerelease":true,"draft":false},
        {"tag_name":"v0.2.1","prerelease":false,"draft":false}
    ]"#;
    let (u_g, h_g) = serve_fixed_json(body3.to_string(), 1);
    let grad = fetch_release_from_channel(&u_g, true).unwrap();
    assert_eq!(grad.version, "0.2.1", "正式稳定版发布后预览通道必须自动毕业到正式版");
    h_g.join().unwrap();

    // 稳定通道下只有预览版时返回 Err（绝不把预览版推给稳定用户）
    let body4 = r#"[{"tag_name":"v0.4.0-preview.1","prerelease":true,"draft":false}]"#;
    let (u_only, h_only) = serve_fixed_json(body4.to_string(), 1);
    assert!(fetch_release_from_channel(&u_only, false).is_err());
    h_only.join().unwrap();
}

fn write_valid_pdf(path: &Path) {
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offs = vec![0usize];
    let add_obj = |out: &mut Vec<u8>, offs: &mut Vec<usize>, n: usize, body: &str| {
        offs.push(out.len());
        out.extend_from_slice(format!("{n} 0 obj\n{body}\nendobj\n").as_bytes());
    };
    add_obj(&mut out, &mut offs, 1, "<< /Type /Catalog /Pages 2 0 R >>");
    add_obj(&mut out, &mut offs, 2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    add_obj(&mut out, &mut offs, 3, "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>");
    add_obj(&mut out, &mut offs, 4, "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>");
    let stream = "BT /F1 18 Tf 20 100 Td (Zlib Download OK) Tj ET";
    add_obj(&mut out, &mut offs, 5, &format!("<< /Length {} >>\nstream\n{}\nendstream", stream.len(), stream));
    let xref_start = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offs.len()).as_bytes());
    for o in &offs[1..] {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n", offs.len(), xref_start).as_bytes());
    std::fs::write(path, out).unwrap();
}

#[test]
fn zlib_unique_filename_and_open_downloaded_book_flow() {
    let f1 = book_dest_filename("Python 入门", "111", "/book/111", "epub");
    let f2 = book_dest_filename("Python 入门", "222", "/book/222", "epub");
    assert_ne!(f1, f2, "同名不同 ID 的书下载文件名不能互相覆盖");
    assert!(f1.ends_with("[111].epub"));

    let dir = std::env::temp_dir().join(format!("fxr_zlib_open_dl_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let pdf_path = dir.join("downloads").join("测试下载书 [101].pdf");
    std::fs::create_dir_all(pdf_path.parent().unwrap()).unwrap();
    write_valid_pdf(&pdf_path);

    let mut app = ReaderApp::new(dir.clone(), false, None);
    app.force_silent_tts = true;
    app.update_auto_checked = true;
    app.zlib_page_open = true;

    let imported = app.import_to_library(&pdf_path).expect("下载的 PDF 应能导入书架");
    assert!(app.library.iter().any(|e| e.id == imported));
    app.zlib_dl_done_paths.insert("/book/101".into(), pdf_path.clone());
    app.open_zlib_downloaded(pdf_path);

    assert!(!app.zlib_page_open, "立即阅读后应退出找书页");
    assert!(app.book.is_some(), "立即阅读后应真实打开书会话");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn zlib_session_file_never_persists_password_field() {
    let dir = std::env::temp_dir().join(format!("fxr_zlib_sess_pwd_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut c = ZlibClient::new("https://libb.la");
    c.cookies.insert("remix_userkey".into(), "dummy_key_value".into());
    c.email_hint = "tester@example.com".into();
    c.save_session(&dir).unwrap();
    let raw = std::fs::read_to_string(dir.join("zlib_session.json")).unwrap();
    assert!(!raw.contains("\"password\""), "会话文件绝不包含密码字段");
    let _ = std::fs::remove_dir_all(&dir);
}

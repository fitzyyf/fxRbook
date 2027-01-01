//! 真实 iCloud 云盘目录下的「两台 Mac 双独立 OS 进程」同步与热加载端到端测试：
//! - 沙盒目录放在真实 `~/Library/Mobile Documents/com~apple~CloudDocs/FxRbook/.selftest_sandbox_<pid>` 下（真在 iCloud 云盘文件系统里）；
//! - 进程 A 与进程 B 独立 `data_dir`、独立运行，通过生产 `enable_icloud_sync`、`persist::save_*` / `load_*` 和 `ReaderApp::poll_icloud_changes` 通信；
//! - 测试前记录正式云目录三个 JSON 的 SHA-256，测试后校验完全未变，并彻底删除沙盒目录（用户正式数据零污染）。

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use fxrbook::external_sync;
use fxrbook::persist::{load_library, Bookmark, LibraryEntry};

fn book_entry(title: &str, path: &str, page: usize, opened: u64, bm: &str) -> LibraryEntry {
    LibraryEntry {
        id: format!("id_{title}"), path: PathBuf::from(path), title: title.into(), author: "自测".into(),
        format: fxrbook::model::BookFormat::Epub, last_page: page, last_chapter: 0, last_block_index: 0,
        last_block_offset: 0, total_pages: 100, bookmarks: vec![Bookmark { page, label: bm.into() }],
        cover_png: None, added_at: 100, last_opened: opened,
    }
}

fn note(id: &str, book: &str, text: &str, ts: i64) -> fxrbook::external_sync::ExternalNote {
    fxrbook::external_sync::ExternalNote {
        id: id.into(), source: fxrbook::external_sync::SyncSource::WeRead, external_book_id: format!("ext_{book}"),
        book_title: book.into(), chapter: "第1章".into(), text: text.into(), note: String::new(), color_idx: 2,
        kind_label: "划线".into(), date_str: "2027-01-01".into(), sort_ts: ts,
    }
}

fn run_child(role: &str, data_dir: &Path, cloud_dir: &Path) -> Result<(), String> {
    if role == "A" {
        let mut app = fxrbook::state::ReaderApp::new(data_dir.to_path_buf(), false, None);
        app.force_silent_tts = true;
        app.update_auto_checked = true;
        app.icloud_root_override = Some(cloud_dir.to_path_buf());
        app.settings.font_size = 19.5;
        app.save_settings_now();
        // 直接调用 UI 按钮的生产入口开启 iCloud
        app.enable_icloud_from_ui();
        if !app.icloud_cfg.enabled {
            return Err("Mac A 调用 enable_icloud_from_ui 后未启用".into());
        }

        // A 添加一本目标书和一个书签、一条笔记（走生产保存函数落到共享云目录）
        app.library.retain(|e| e.title != "共享测试书");
        app.library.insert(0, book_entry("共享测试书", "/macA/book.epub", 3, 1000, "A 的第3页书签"));
        fxrbook::persist::save_library(data_dir, &app.library)?;
        let mut st = external_sync::load_store(data_dir);
        st.notes.push(note("note_from_mac_a", "共享测试书", "来自进程A的笔记", 100));
        external_sync::save_store(data_dir, &st)?;

        println!("CHILD_A_READY");
        std::io::stdout().flush().ok();

        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(3300)); // 自然跨过生产 3s 节流间隔
            app.poll_icloud_changes();
            let got_b_note = app.ext_store.notes.iter().any(|n| n.id == "note_from_mac_b");
            let target_ok = app.library.iter().find(|e| e.title == "共享测试书").map(|e| {
                e.bookmarks.iter().any(|b| b.label == "A 的第3页书签")
                    && e.bookmarks.iter().any(|b| b.label == "B 同步来的书签")
                    && e.last_page == 42
            }).unwrap_or(false);
            if got_b_note && target_ok {
                println!("MAC_A_OBSERVED_B_OK hot_loaded_note=true target_page=42 bookmarks_merged=2");
                return Ok(());
            }
        }
        Err("进程 A 超时未通过生产 poll_icloud_changes 热加载收到 B 的合并结果".into())
    } else {
        std::thread::sleep(Duration::from_millis(300));
        let mut app = fxrbook::state::ReaderApp::new(data_dir.to_path_buf(), false, None);
        app.force_silent_tts = true;
        app.update_auto_checked = true;
        app.icloud_root_override = Some(cloud_dir.to_path_buf());
        app.settings.font_size = 11.0;
        app.save_settings_now();

        app.enable_icloud_from_ui();
        if !app.icloud_cfg.enabled {
            return Err("Mac B 开启失败".into());
        }
        if (app.settings.font_size - 19.5).abs() > 0.01 {
            return Err(format!("Mac B 开启后应同步到云端配置 19.5，实际 {}", app.settings.font_size));
        }
        if !app.ext_store.notes.iter().any(|n| n.id == "note_from_mac_a") {
            return Err("Mac B 开启合并后未拿到 A 的笔记".into());
        }

        // B 写入自己的笔记与对目标书的阅读进度和书签
        app.ext_store.notes.push(note("note_from_mac_b", "共享测试书", "来自进程B的笔记", 300));
        external_sync::save_store(data_dir, &app.ext_store)?;

        let target = app.library.iter_mut().find(|e| e.title == "共享测试书")
            .ok_or_else(|| "Mac B 合并后未找到 A 添加的共享测试书".to_string())?;
        target.last_page = 42;
        target.last_opened = 9000;
        target.bookmarks.push(Bookmark { page: 42, label: "B 同步来的书签".into() });
        let bms_on_target = target.bookmarks.len();
        fxrbook::persist::save_library(data_dir, &app.library)?;

        println!("CHILD_B_DONE_WROTE_OK notes={} bookmarks_on_target={}", app.ext_store.notes.len(), bms_on_target);
        std::io::stdout().flush().ok();
        std::thread::sleep(Duration::from_secs(3));
        Ok(())
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if let Some(pos) = args.iter().position(|a| a == "--child") {
        let role = &args[pos + 1];
        let data_dir = PathBuf::from(&args[pos + 2]);
        let cloud_dir = PathBuf::from(&args[pos + 3]);
        match run_child(role, &data_dir, &cloud_dir) {
            Ok(()) => std::process::exit(0),
            Err(e) => {
                eprintln!("CHILD_{role}_FAIL {e}");
                std::process::exit(3);
            }
        }
    }

    let home = std::env::var("HOME").unwrap();
    let formal_dir = PathBuf::from(&home).join("Library/Mobile Documents/com~apple~CloudDocs/FxRbook");
    assert!(formal_dir.is_dir(), "用户正式 iCloud 目录应已开启存在");

    // 记录正式文件哈希（测试前后不得改变）
    let formal_hash = |name: &str| -> String {
        fxrbook::delta::sha256_file(&formal_dir.join(name)).unwrap_or_default()
    };
    let before = [
        formal_hash("settings.json"),
        formal_hash("library.json"),
        formal_hash("external_sync.json"),
    ];

    // 在真实 iCloud 云盘目录下建临时沙盒
    let sandbox = formal_dir.join(format!(".selftest_sandbox_{}", std::process::id()));
    let cloud = sandbox.join("shared_cloud");
    let local_root = PathBuf::from(format!("/tmp/fxr_2proc_local_{}", std::process::id()));
    let _ = fs::remove_dir_all(&sandbox);
    let _ = fs::remove_dir_all(&local_root);
    std::fs::create_dir_all(&cloud).unwrap();
    std::fs::create_dir_all(local_root.join("A")).unwrap();
    std::fs::create_dir_all(local_root.join("B")).unwrap();

    let exe = std::env::current_exe().unwrap();
    let spawn_child = |role: &str, sub: &str| -> std::process::Child {
        Command::new(&exe)
            .args(["--child", role, &local_root.join(sub).to_string_lossy(), &cloud.to_string_lossy()])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn child process")
    };

    let (tx, rx) = mpsc::channel::<String>();
    let mut child_a = spawn_child("A", "A");
    let stdout_a = child_a.stdout.take().unwrap();
    let tx_a = tx.clone();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout_a).lines() {
            if let Ok(l) = line {
                let _ = tx_a.send(format!("[A] {l}"));
            }
        }
    });

    // 等 A ready
    let mut a_ready = false;
    let t0 = Instant::now();
    while t0.elapsed().as_secs() < 20 {
        if let Ok(line) = rx.recv_timeout(Duration::from_millis(500)) {
            println!("{line}");
            if line.contains("CHILD_A_READY") {
                a_ready = true;
                break;
            }
        }
    }
    assert!(a_ready, "子进程 A 应在 20 秒内完成首次云端上传");

    let mut child_b = spawn_child("B", "B");
    let stdout_b = child_b.stdout.take().unwrap();
    let tx_b = tx.clone();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout_b).lines() {
            if let Ok(l) = line {
                let _ = tx_b.send(format!("[B] {l}"));
            }
        }
    });

    let start_wait = Instant::now();
    let mut b_done = false;
    let mut a_ok = false;
    while start_wait.elapsed().as_secs() < 35 && !(b_done && a_ok) {
        if let Ok(line) = rx.recv_timeout(Duration::from_millis(300)) {
            println!("{line}");
            if line.contains("CHILD_B_DONE_WROTE_OK") { b_done = true; }
            if line.contains("MAC_A_OBSERVED_B_OK") { a_ok = true; }
        }
        if b_done && a_ok {
            // 再等子进程 A 把最后的退出信号发出来
            break;
        }
    }

    let status_a = child_a.wait().expect("wait A");
    let status_b = child_b.wait().expect("wait B");
    println!("exit statuses: A={status_a} B={status_b}");

    // 验证 B 本地与云端最终并集（两进程笔记 2 条、书签并集包含 A 和 B 两条）
    let final_lib = load_library(&local_root.join("B"));
    let final_store = external_sync::load_store(&local_root.join("B"));
    let target_final = final_lib.iter().find(|e| e.title == "共享测试书").expect("目标书应在合并结果中");
    let merged_bms = target_final.bookmarks.len();
    assert_eq!(target_final.last_page, 42, "合并后目标书进度应取 B 最新读到的 42 页");
    println!("merged notes={} merged bookmarks={}", final_store.notes.len(), merged_bms);

    // 清理 iCloud 沙盒与本地临时目录
    let _ = fs::remove_dir_all(&sandbox);
    let _ = fs::remove_dir_all(&local_root);

    let after = [
        formal_hash("settings.json"),
        formal_hash("library.json"),
        formal_hash("external_sync.json"),
    ];
    assert_eq!(before, after, "用户正式 iCloud 云盘中的三个 JSON 哈希必须完全未变");
    assert!(!sandbox.exists(), "测试沙盒目录必须已从 iCloud 彻底删除");

    assert!(b_done && a_ok, "B 写入和 A 热加载收到都必须完成");
    assert!(status_a.success() && status_b.success(), "两个子进程都必须退出码 0");
    assert!(merged_bms >= 2, "A 和 B 的书签应并集保留");
    assert!(final_store.notes.iter().any(|n| n.id == "note_from_mac_a") && final_store.notes.iter().any(|n| n.id == "note_from_mac_b"));

    println!("ICLOUD_REAL_DRIVE_TWO_PROCESS_E2E_OK (sandbox cleaned, formal cloud JSON hashes unchanged)");
}

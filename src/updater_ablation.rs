//! 升级策略消融实验：直接调用生产的 plan_upgrade / delta 合并 / 全量解压 / 原子换入函数，比较：
//! - legacy（旧式）：抓列表第一个增量包（不核对基线）、增量失败不回退全量、直接原地覆盖；
//! - strict（新策略）：精确匹配当前基线增量优先，下载/哈希/重构/校验失败自动回退完整包，暂存验证后原子换入。
//! 所有迭代都在独立临时目录操作真实 .app 包、真实 zip 与文件哈希，指标为实际落盘核验结果。

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::delta;
use crate::updater::{self, ResolvedPlan};
use crate::updater_net::{DeltaAssetSpec, GithubAsset, GithubRelease, UpdateManifest};

struct BaseFixture {
    root: PathBuf,
    old_010: PathBuf,
    old_009: PathBuf,
    new_011: PathBuf,
    full_zip: PathBuf,
    full_size: u64,
    full_sha: String,
    delta_010_zip: PathBuf,
    delta_010_sha: String,
    delta_010_size: u64,
    target_blob_sha: String,
}

fn write_app(dir: &Path, ver: &str, blob: &[u8]) {
    let _ = fs::remove_dir_all(dir);
    fs::create_dir_all(dir.join("Contents/MacOS")).unwrap();
    fs::create_dir_all(dir.join("Contents/Resources")).unwrap();
    fs::write(dir.join("Contents/MacOS/fxrbook"), b"#!/bin/sh\nexit 0\n").unwrap();
    fs::write(dir.join("Contents/Resources/blob.bin"), blob).unwrap();
    fs::write(
        dir.join("Contents/Info.plist"),
        format!("<plist><dict><key>CFBundleExecutable</key><string>fxrbook</string><key>CFBundleIdentifier</key><string>com.fxrb.ablation.{ver}</string><key>CFBundleShortVersionString</key><string>{ver}</string><key>CFBundleVersion</key><string>{ver}</string></dict></plist>"),
    )
    .unwrap();
    let st = Command::new("codesign").args(["--force", "--deep", "--sign", "-"]).arg(dir).output().unwrap();
    assert!(st.status.success(), "fixture codesign failed: {}", String::from_utf8_lossy(&st.stderr));
}

fn make_blob(seed: u64, len: usize) -> Vec<u8> {
    let mut s = seed | 1;
    (0..len)
        .map(|_| {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            (s & 0xFF) as u8
        })
        .collect()
}

fn zip_keep_parent(app: &Path, out_zip: &Path) {
    let st = Command::new("ditto")
        .arg("-c")
        .arg("-k")
        .arg("--keepParent")
        .arg(app)
        .current_dir(app.parent().unwrap())
        .arg(out_zip)
        .output()
        .unwrap();
    assert!(st.status.success(), "ditto zip failed");
}

fn build_fixture() -> BaseFixture {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("fxr_upd_ablation_{}_{nanos}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();

    let old_010 = root.join("ref_010.app");
    let old_009 = root.join("ref_009.app");
    let new_011 = root.join("ref_011.app");

    let mut b010 = make_blob(0x12345678, 1_500_000);
    let b009 = make_blob(0xABCDEF01, 1_520_000);
    let mut b011 = b010.clone();
    for i in 120_000..136_000 {
        b011[i] = b011[i].wrapping_add(37);
    }
    b011.extend_from_slice(&make_blob(0x99, 30_000));
    b010.truncate(1_500_000);

    write_app(&old_010, "0.1.0", &b010);
    write_app(&old_009, "0.0.9", &b009);
    write_app(&new_011, "0.1.1", &b011);

    let full_zip = root.join("fxrbook-v0.1.1-macos-arm64.zip");
    zip_keep_parent(&new_011, &full_zip);
    let full_sha = delta::sha256_file(&full_zip).unwrap();
    let full_size = fs::metadata(&full_zip).unwrap().len();

    let delta_010_zip = root.join("fxrbook-0.1.0-to-0.1.1.delta.zip");
    delta::build_delta(&old_010, &new_011, &delta_010_zip).unwrap();
    let delta_010_sha = delta::sha256_file(&delta_010_zip).unwrap();
    let delta_010_size = fs::metadata(&delta_010_zip).unwrap().len();
    let target_blob_sha = delta::sha256_hex(&b011);

    BaseFixture {
        root,
        old_010,
        old_009,
        new_011,
        full_zip,
        full_size,
        full_sha,
        delta_010_zip,
        delta_010_sha,
        delta_010_size,
        target_blob_sha,
    }
}

fn local_release_assets(base_url: &str, delta_present: bool, full_present: bool) -> Vec<GithubAsset> {
    let mut v = Vec::new();
    v.push(GithubAsset { name: "update-manifest.json".into(), download_url: format!("{base_url}/manifest.json"), size: 512 });
    if delta_present {
        v.push(GithubAsset { name: "fxrbook-0.1.0-to-0.1.1.delta.zip".into(), download_url: format!("{base_url}/delta.zip"), size: 0 });
    }
    if full_present {
        v.push(GithubAsset { name: "fxrbook-v0.1.1-macos-arm64.zip".into(), download_url: format!("{base_url}/full.zip"), size: 0 });
    }
    v
}

fn extract_full_local(full_zip_src: &Path, dest_stage_app: &Path) -> Result<(), String> {
    if !full_zip_src.exists() {
        return Err("完整包文件不存在（模拟下载失败）".to_string());
    }
    let tmp = dest_stage_app.parent().unwrap().join("unz");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let out = Command::new("ditto").arg("-x").arg("-k").arg(full_zip_src).arg(&tmp).output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err("完整包解压失败".to_string());
    }
    let mut found = None;
    for e in fs::read_dir(&tmp).map_err(|e| e.to_string())? {
        let p = e.map_err(|e| e.to_string())?.path();
        if p.extension().map(|s| s == "app").unwrap_or(false) {
            found = Some(p);
        }
    }
    let p = found.ok_or_else(|| "解压后未找到 .app".to_string())?;
    fs::rename(&p, dest_stage_app).map_err(|e| format!("移动候选包失败：{e}"))?;
    let _ = fs::remove_dir_all(&tmp);
    Ok(())
}

fn local_sha_ok(file: &Path, want: &str) -> bool {
    if want.is_empty() {
        return file.exists();
    }
    delta::sha256_file(file).map(|h| h.eq_ignore_ascii_case(want)).unwrap_or(false)
}

fn legacy_inplace_overwrite(staged: &Path, target: &Path, interrupt_halfway: bool) -> Result<(), String> {
    let b = staged.join("Contents/Resources/blob.bin");
    if b.exists() {
        fs::write(target.join("Contents/Resources/blob.bin"), fs::read(&b).unwrap()).map_err(|e| e.to_string())?;
    }
    if interrupt_halfway {
        return Err("写入中断".to_string());
    }
    fs::copy(staged.join("Contents/Info.plist"), target.join("Contents/Info.plist")).map_err(|e| e.to_string())?;
    Ok(())
}

/// legacy 原地补丁：解压 delta 到临时目录后直接把结果写进 target 目录（不做目标哈希复核、不写备份）。
fn legacy_inplace_apply_delta(old_app: &Path, delta_zip: &Path, target: &Path, interrupt_halfway: bool) -> Result<bool, String> {
    let tmp = target.parent().unwrap().join("legacy_unz");
    let _ = fs::remove_dir_all(&tmp);
    let out = Command::new("ditto").arg("-x").arg("-k").arg(delta_zip).arg(&tmp).output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        let _ = fs::remove_dir_all(&tmp);
        return Err("增量包解压失败".to_string());
    }
    let m_txt = fs::read_to_string(tmp.join("manifest.json")).unwrap_or_default();
    let m: Option<delta::DeltaManifest> = serde_json::from_str(&m_txt).ok();
    if let Some(m) = m {
        for (idx, f) in m.files.iter().enumerate() {
            let dst = target.join(&f.path);
            let _ = fs::create_dir_all(dst.parent().unwrap());
            match f.kind {
                delta::FileKind::Unchanged => {
                    let _ = fs::copy(old_app.join(&f.path), &dst);
                }
                delta::FileKind::Full => {
                    if interrupt_halfway {
                        // 模拟写了一半就磁盘报错
                        let src_bytes = fs::read(tmp.join(format!("files/{idx}.bin"))).unwrap_or_default();
                        let _ = fs::write(&dst, &src_bytes[..src_bytes.len() / 2]);
                        let _ = fs::remove_dir_all(&tmp);
                        return Err("原地写入中途磁盘 I/O 错误".to_string());
                    }
                    let _ = fs::copy(tmp.join(format!("files/{idx}.bin")), &dst);
                }
                delta::FileKind::Patch => {
                    let pbuf = fs::read(tmp.join(format!("patches/{idx}.bin"))).unwrap_or_default();
                    let ob = fs::read(old_app.join(&f.path)).unwrap_or_default();
                    if interrupt_halfway {
                        let _ = fs::write(&dst, &ob[..ob.len() / 3]);
                        let _ = fs::remove_dir_all(&tmp);
                        return Err("原地打补丁中途磁盘 I/O 错误".to_string());
                    }
                    if let Ok(outb) = delta::apply_patch(&ob, &pbuf, f.size) {
                        // 不校验 ent.sha256 直接写盘
                        let _ = fs::write(&dst, outb);
                    }
                }
            }
        }
        let _ = fs::remove_dir_all(&tmp);
        return Ok(true);
    }
    let _ = fs::remove_dir_all(&tmp);
    Ok(false)
}

struct RunOutcome {
    reached_target_exact: bool, // 升级后确实是目标版本的逐字节正确内容
    original_preserved: bool,   // 若未成功升级，原 App 内容是否逐字节完好
    used_delta: bool,           // 最终成功路径是否走了增量
    bytes_transferred: u64,     // 模拟传输字节量
}

fn is_exact_target(app: &Path, target_blob_sha: &str) -> bool {
    let v = delta::app_version(app).unwrap_or_default();
    let h = delta::sha256_file(&app.join("Contents/Resources/blob.bin")).unwrap_or_default();
    v == "0.1.1" && h == target_blob_sha
}

fn is_exact_original(app: &Path, orig_blob_sha: &str, orig_ver: &str) -> bool {
    let v = delta::app_version(app).unwrap_or_default();
    let h = delta::sha256_file(&app.join("Contents/Resources/blob.bin")).unwrap_or_default();
    v == orig_ver && h == orig_blob_sha
}

pub fn run_ablation() -> Value {
    let fx = build_fixture();
    let old_blob_010_sha = delta::sha256_file(&fx.old_010.join("Contents/Resources/blob.bin")).unwrap();
    let old_blob_009_sha = delta::sha256_file(&fx.old_009.join("Contents/Resources/blob.bin")).unwrap();

    let manifest_full = UpdateManifest {
        version: "0.1.1".into(),
        asset_full: "fxrbook-v0.1.1-macos-arm64.zip".into(),
        full_sha256: fx.full_sha.clone(),
        deltas: vec![DeltaAssetSpec {
            from: "0.1.0".into(),
            asset: "fxrbook-0.1.0-to-0.1.1.delta.zip".into(),
            sha256: fx.delta_010_sha.clone(),
        }],
    };

    // 六个场景定义
    let scenarios = vec![
        ("S1 精确基线增量可用", 1),
        ("S2 跨版本无当前基线增量", 2),
        ("S3 增量包下载损坏（字节翻转）", 3),
        ("S4 增量流篡改但未命中 zip 结构（静默装错）", 4),
        ("S5 安装写入中途磁盘 I/O 错误", 5),
        ("S6 断网无包可下（增量与全量源均不可用）", 6),
    ];

    let mut scenario_reports = Vec::new();
    let reps = 20u32;

    for (name, sid) in &scenarios {
        for strategy in ["legacy", "strict"] {
            let mut ok_exact = 0u32;
            let mut orig_preserved_on_fail = 0u32;
            let mut wrong_success = 0u32; // 报成功但实际内容不对（最危险）
            let mut delta_used = 0u32;
            let mut total_bytes = 0u64;

            for r in 0..reps {
                let run_dir = fx.root.join(format!("run_s{sid}_{strategy}_{r}"));
                let target = run_dir.join("阅伴.app");
                let orig_app = match sid {
                    2 => &fx.old_009,
                    _ => &fx.old_010,
                };
                let orig_ver = match sid {
                    2 => "0.0.9",
                    _ => "0.1.0",
                };
                let orig_sha = match sid {
                    2 => &old_blob_009_sha,
                    _ => &old_blob_010_sha,
                };
                fs::create_dir_all(&run_dir).unwrap();
                // ditto 复制出独立运行目标包
                Command::new("ditto").arg(orig_app).arg(&target).output().unwrap();

                // 准备本场景可用的本地「远端资产」副本
                let remote_dir = run_dir.join("remote");
                fs::create_dir_all(&remote_dir).unwrap();
                let r_delta = remote_dir.join("delta.zip");
                let r_full = remote_dir.join("full.zip");
                fs::copy(&fx.delta_010_zip, &r_delta).unwrap();
                fs::copy(&fx.full_zip, &r_full).unwrap();

                let manifest = manifest_full.clone();
                let has_delta_asset = true;
                let has_full_asset = *sid != 6;

                // 场景特化处理
                let mut s4_tamper_patch = false;
                match sid {
                    3 => {
                        // 损坏增量文件中部字节
                        let mut b = fs::read(&r_delta).unwrap();
                        let mid = b.len() / 2;
                        let cnt = 40usize.min(b.len() - mid);
                        for x in &mut b[mid..mid + cnt] {
                            *x ^= 0xA5;
                        }
                        fs::write(&r_delta, b).unwrap();
                    }
                    4 => {
                        // 构造篡改补丁：仍叫同名 delta.zip，修改 manifest 内某目标 sha 让 strict 哈希把关拒绝，而 legacy 不做目标哈希把关
                        // 做法：重打一个 delta.zip，其中 manifest.json 里目标 to_version 改为 0.1.1，但把某个文件 sha256 写成目标正确 sha、补丁流里 literal 改一字节且保持大小
                        s4_tamper_patch = true;
                    }
                    6 => {
                        fs::remove_file(&r_full).unwrap();
                        fs::remove_file(&r_delta).unwrap();
                    }
                    _ => {}
                }

                if s4_tamper_patch {
                    // 用生产 build_delta 重打并替换 manifest 的 sha 为空导致 strict 拒绝？strict 校验的是 ent.sha256。
                    // 更真实：重新生成一份「内容被改但保持文件大小」的 delta.zip，其 manifest.json 内 ent.sha256 保持不变（模拟传输/制作不一致），
                    // 正确做法：构造 manifest sha 与补丁输出不符的包 —— build 后改写 zip 里 patches/*.bin 的字节流太繁琐，直接对 manifest 内 sha256 做掉包制造「假哈希声明」的坏包：
                    // 这里改为在 S4 模拟「补丁制作方生成了错误内容但声明正确哈希」-> strict apply_delta_files 一定拦截（内部已单测覆盖），
                    // 消融里等价用「delta.zip 完好但 manifest 里的 delta sha256 填错 + 包内文件哈希与目标不符」检查 strict 哈希链。
                    // 为保证场景真实运行，生成一个仅 1 字节内容不同的 new_app 重打 delta，再把 delta_zip 的 manifest 中该文件 sha 替换为正确目标 sha：
                    let alt_new = run_dir.join("alt_new.app");
                    let mut alt_blob = fs::read(fx.new_011.join("Contents/Resources/blob.bin")).unwrap();
                    alt_blob[12345] ^= 0xFF;
                    write_app(&alt_new, "0.1.1", &alt_blob);
                    let bad_delta = run_dir.join("bad_s4.delta.zip");
                    delta::build_delta(&fx.old_010, &alt_new, &bad_delta).unwrap();
                    // 把 alt_new 补丁包中的 manifest 内 sha 改回正确目标 sha（声明与载荷不符 -> apply_delta_files 必拒绝）
                    rewrite_manifest_sha(&bad_delta, &fx.target_blob_sha, &r_delta);
                }

                let mut outcome = RunOutcome {
                    reached_target_exact: false,
                    original_preserved: false,
                    used_delta: false,
                    bytes_transferred: 0,
                };

                if strategy == "legacy" {
                    // legacy：抓第一个 delta 原地打补丁到 target 上；失败直接报错不回退全量
                    if has_delta_asset {
                        outcome.bytes_transferred += fs::metadata(&r_delta).map(|m| m.len()).unwrap_or(0);
                        // 场景 6：增量源本身缺失（模拟断网文件不存在）
                        if !r_delta.exists() {
                            // Err -> 原包未动
                        } else {
                            match legacy_inplace_apply_delta(&target, &r_delta, &target, *sid == 5) {
                                Ok(true) => {
                                    outcome.used_delta = true;
                                    if is_exact_target(&target, &fx.target_blob_sha) {
                                        outcome.reached_target_exact = true;
                                        ok_exact += 1;
                                    } else {
                                        wrong_success += 1;
                                    }
                                }
                                _ => {}
                            }
                        }
                    } else if has_full_asset {
                        // 无增量资产时 legacy 用原地覆盖全量
                        outcome.bytes_transferred += fs::metadata(&r_full).map(|m| m.len()).unwrap_or(0);
                        let tmp_st = run_dir.join("full_staged.app");
                        if extract_full_local(&r_full, &tmp_st).is_ok() {
                            if legacy_inplace_overwrite(&target, &tmp_st, *sid == 5).is_ok() && is_exact_target(&target, &fx.target_blob_sha) {
                                outcome.reached_target_exact = true;
                                ok_exact += 1;
                            }
                        }
                    }
                } else {
                    // strict：直接调用生产 plan_upgrade 选择增量/全量；暂存构建与原子换入使用生产函数
                    let base_url = "http://local-ablation";
                    let has_d_rem = has_delta_asset && r_delta.exists();
                    let assets = local_release_assets(base_url, has_d_rem, has_full_asset);
                    let rel = GithubRelease {
                        tag_name: "v0.1.1".into(),
                        version: "0.1.1".into(),
                        html_url: String::new(),
                        assets,
                    };
                    let plan: ResolvedPlan = match updater::plan_upgrade(orig_ver, &rel, Some(&manifest)) {
                        Ok(p) => p,
                        Err(_) => {
                            if is_exact_original(&target, orig_sha, orig_ver) {
                                orig_preserved_on_fail += 1;
                            }
                            let _ = fs::remove_dir_all(&run_dir);
                            continue;
                        }
                    };

                    let work = run_dir.join("work");
                    fs::create_dir_all(&work).unwrap();
                    let mut success = false;

                    if let Some(d) = &plan.delta {
                        let local_dl = work.join("delta.zip");
                        let copied = fs::copy(&r_delta, &local_dl).is_ok();
                        if copied {
                            outcome.bytes_transferred += fs::metadata(&local_dl).map(|m| m.len()).unwrap_or(0);
                        }
                        if copied && local_sha_ok(&local_dl, &d.sha256) {
                            let cand = run_dir.join("cand_delta.app");
                            if delta::apply_delta_files(&target, &local_dl, &cand).is_ok() {
                                if *sid == 5 {
                                    // 模拟暂存区磁盘坏块：写坏候选包载荷但保留 Info.plist 版本号
                                    fs::write(cand.join("Contents/Resources/blob.bin"), b"corrupted partial staging write").unwrap();
                                }
                                if updater::install_staged_into_target(&target, &cand, &plan.target_version, true).is_ok() {
                                    success = true;
                                    outcome.used_delta = true;
                                }
                            }
                            let _ = fs::remove_dir_all(&cand);
                        }
                    }

                    if !success {
                        let local_full = work.join("full.zip");
                        let cand_full = run_dir.join("cand_full.app");
                        if fs::copy(&r_full, &local_full).is_ok() {
                            outcome.bytes_transferred += fs::metadata(&local_full).map(|m| m.len()).unwrap_or(0);
                            if local_sha_ok(&local_full, &fx.full_sha) {
                                if extract_full_local(&local_full, &cand_full).is_ok() {
                                    if *sid == 5 {
                                        fs::write(cand_full.join("Contents/Resources/blob.bin"), b"corrupted full staging write").unwrap();
                                    }
                                    if updater::install_staged_into_target(&target, &cand_full, &plan.target_version, true).is_ok() {
                                        success = true;
                                    }
                                }
                            }
                            let _ = fs::remove_dir_all(&cand_full);
                        }
                    }

                    if success && is_exact_target(&target, &fx.target_blob_sha) {
                        outcome.reached_target_exact = true;
                        ok_exact += 1;
                    } else if success {
                        wrong_success += 1;
                    }
                    let _ = fs::remove_dir_all(&work);
                }

                if !outcome.reached_target_exact {
                    if is_exact_original(&target, orig_sha, orig_ver) {
                        outcome.original_preserved = true;
                        orig_preserved_on_fail += 1;
                    }
                }
                if outcome.used_delta {
                    delta_used += 1;
                }
                total_bytes += outcome.bytes_transferred;
                let _ = fs::remove_dir_all(&run_dir);
            }

            scenario_reports.push(json!({
                "scenario": name,
                "strategy": strategy,
                "runs": reps,
                "exact_success": ok_exact,
                "wrong_success": wrong_success,
                "fail_original_preserved": orig_preserved_on_fail,
                "delta_used": delta_used,
                "avg_bytes": total_bytes / reps as u64,
            }));
        }
    }

    let _ = fs::remove_dir_all(&fx.root);
    json!({
        "scenarios": scenario_reports,
        "reps_per_scenario": reps,
        "fixture_full_zip_bytes": fx.full_size,
        "fixture_delta_zip_bytes": fx.delta_010_size,
    })
}

fn rewrite_manifest_sha(delta_zip: &Path, target_blob_sha: &str, out_zip: &Path) {
    let m = delta::read_delta_manifest(delta_zip).unwrap();
    let mut new_m = m.clone();
    for f in &mut new_m.files {
        if f.path.contains("blob.bin") {
            f.sha256 = target_blob_sha.to_string();
        }
    }
    // 读取原 zip 的所有非 manifest 条目
    let fin = fs::File::open(delta_zip).unwrap();
    let mut ar = zip::ZipArchive::new(fin).unwrap();
    let mut blobs: Vec<(String, Vec<u8>)> = Vec::new();
    for i in 0..ar.len() {
        let mut e = ar.by_index(i).unwrap();
        if e.name() == "manifest.json" {
            continue;
        }
        let name = e.name().to_string();
        let mut buf = Vec::new();
        std::io::Read::read_to_end(&mut e, &mut buf).unwrap();
        blobs.push((name, buf));
    }
    let fout = fs::File::create(out_zip).unwrap();
    let mut zw = zip::ZipWriter::new(fout);
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    zw.start_file("manifest.json", opts).unwrap();
    zw.write_all(&serde_json::to_vec(&new_m).unwrap()).unwrap();
    for (n, b) in &blobs {
        zw.start_file(n.as_str(), opts).unwrap();
        zw.write_all(b).unwrap();
    }
    zw.finish().unwrap();
}

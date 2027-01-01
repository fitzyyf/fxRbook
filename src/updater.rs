//! 阅伴在线升级：增量优先，缺失/下载/合并/签名校验任一步不可用自动回退官方完整包。
//! 所有变更先落到暂存区，核验版本与 codesign 后才原子换入原 App，失败保留原包并回滚。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver, Sender};

use crate::delta;
use crate::updater_net::{self, GithubRelease, UpdateManifest};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FullChoice {
    pub asset_name: String,
    pub url: String,
    pub sha256: Option<String>,
    pub size: u64,
    pub direct_reason: Option<String>, // 直接选择全量时的原因（跨版本无增量等）
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeltaChoice {
    pub from: String,
    pub asset_name: String,
    pub url: String,
    pub sha256: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedPlan {
    pub target_version: String,
    pub delta: Option<DeltaChoice>,
    pub full: FullChoice,
}

pub fn fmt_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

use std::cmp::Ordering;

/// 解析 SemVer：主版本号 + 预发布标识列表（+build 元数据按规范忽略）
fn parse_semver(v: &str) -> ([u64; 3], Vec<String>) {
    let t = v.trim().trim_start_matches('v');
    let t = t.split('+').next().unwrap_or(t);
    let (core_s, pre_s) = match t.split_once('-') {
        Some((c, p)) => (c, p),
        None => (t, ""),
    };
    let mut core = [0u64; 3];
    for (i, seg) in core_s.split('.').take(3).enumerate() {
        core[i] = seg.parse::<u64>().unwrap_or(0);
    }
    let pre = if pre_s.is_empty() { Vec::new() } else { pre_s.split('.').map(|s| s.to_string()).collect() };
    (core, pre)
}

fn cmp_pre_id(a: &str, b: &str) -> Ordering {
    match (a.parse::<u64>(), b.parse::<u64>()) {
        (Ok(na), Ok(nb)) => na.cmp(&nb),
        (Ok(_), Err(_)) => Ordering::Less,     // 数字标识优先级低于字母标识
        (Err(_), Ok(_)) => Ordering::Greater,
        (Err(_), Err(_)) => a.cmp(b),
    }
}

pub fn version_cmp(current: &str, target: &str) -> Ordering {
    let (ca, pa) = parse_semver(current);
    let (cb, pb) = parse_semver(target);
    match ca.cmp(&cb) {
        Ordering::Equal => {}
        o => return o,
    }
    // 正式版 > 任何同版本号预发布版
    match (pa.is_empty(), pb.is_empty()) {
        (true, true) => return Ordering::Equal,
        (true, false) => return Ordering::Greater,
        (false, true) => return Ordering::Less,
        (false, false) => {}
    }
    for (x, y) in pa.iter().zip(pb.iter()) {
        match cmp_pre_id(x, y) {
            Ordering::Equal => continue,
            o => return o,
        }
    }
    pa.len().cmp(&pb.len())
}

pub fn version_is_newer(current: &str, target: &str) -> bool {
    version_cmp(current, target) == Ordering::Less
}

fn find_asset_by_name<'a>(rel: &'a GithubRelease, name: &str) -> Option<&'a updater_net::GithubAsset> {
    rel.assets.iter().find(|a| a.name == name)
}

/// 计划规则：
/// 1. manifest 版本与 Release 一致时，只接受 from == 当前版本的精确基线增量（绝不抓别的基线增量）；
/// 2. 无精确增量或 manifest 缺失/不匹配，走官方完整 zip（优先 manifest 指定，兜底按命名约定匹配 -macos-arm64.zip）。
pub fn plan_upgrade(current_version: &str, rel: &GithubRelease, manifest: Option<&UpdateManifest>) -> Result<ResolvedPlan, String> {
    let valid_manifest = manifest.filter(|m| m.version == rel.version);

    let full = if let Some(m) = valid_manifest {
        if let Some(a) = find_asset_by_name(rel, &m.asset_full) {
            FullChoice {
                asset_name: a.name.clone(),
                url: a.download_url.clone(),
                sha256: if m.full_sha256.is_empty() { None } else { Some(m.full_sha256.clone()) },
                size: a.size,
                direct_reason: None,
            }
        } else {
            return Err(format!("Release 缺少 manifest 声明的完整包 {}", m.asset_full));
        }
    } else {
        let convention = format!("fxrbook-v{}-macos-arm64.zip", rel.version);
        let found = find_asset_by_name(rel, &convention).or_else(|| {
            rel.assets.iter().find(|a| {
                a.name.ends_with("-macos-arm64.zip") && !a.name.contains(".delta") && !a.name.contains("to-")
            })
        });
        match found {
            Some(a) => FullChoice {
                asset_name: a.name.clone(),
                url: a.download_url.clone(),
                sha256: None,
                size: a.size,
                direct_reason: Some(if manifest.is_some() { "Release 清单版本与标签不一致，跳过增量直接全量" } else { "Release 未提供增量清单，直接使用完整包" }.to_string()),
            },
            None => return Err("Release 中未找到 macOS arm64 完整包 zip".to_string()),
        }
    };

    let delta = valid_manifest.and_then(|m| {
        m.deltas.iter().find(|d| d.from == current_version).and_then(|d| {
            find_asset_by_name(rel, &d.asset).map(|a| DeltaChoice {
                from: d.from.clone(),
                asset_name: a.name.clone(),
                url: a.download_url.clone(),
                sha256: d.sha256.clone(),
                size: a.size,
            })
        })
    });
    Ok(ResolvedPlan { target_version: rel.version.clone(), delta, full })
}

pub fn plan_detail_label(plan: &ResolvedPlan) -> (String, u64, bool) {
    if let Some(d) = &plan.delta {
        (format!("增量包 {}", fmt_size(d.size)), d.size, true)
    } else {
        (format!("完整包 {}", fmt_size(plan.full.size)), plan.full.size, false)
    }
}

#[derive(Debug, Clone)]
pub enum UpdateEvent {
    Checking { silent: bool },
    UpToDate { version: String, silent: bool },
    Available { version: String, summary: String, bytes: u64, is_delta: bool },
    Progress { stage: String, pct: u32 },
    Notice { text: String },
    ReadyRestart { version: String, app_path: PathBuf, used_full: bool, bytes_downloaded: u64 },
    Failed { message: String, silent: bool },
}

#[derive(Debug, Clone)]
pub enum UpdateCommand {
    Check { silent: bool, include_preview: bool },
    StartUpgrade,
}

#[derive(Debug)]
pub struct DoneInfo {
    pub to_version: String,
    pub used_full: bool,
    pub bytes_downloaded: u64,
    pub app_path: PathBuf,
}

pub fn runtime_current_version() -> String {
    std::env::var("FXR_CURRENT_VERSION").ok().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string())
}

pub fn current_app_bundle_path() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("FXR_TEST_TARGET_APP") {
        if !p.trim().is_empty() {
            return Some(PathBuf::from(p));
        }
    }
    let exe = std::env::current_exe().ok()?;
    exe.ancestors().find(|p| p.extension().map(|s| s == "app").unwrap_or(false)).map(Path::to_path_buf)
}

/// 校验暂存包版本与签名，然后同卷原子替换目标 App；换入失败立即恢复备份，成功后清除备份。
pub fn install_staged_into_target(target_app: &Path, staged_app: &Path, expected_version: &str, check_codesign: bool) -> Result<(), String> {
    let staged_ver = delta::app_version(staged_app)?;
    if staged_ver != expected_version {
        return Err(format!("暂存包版本 {staged_ver} 与目标 {expected_version} 不符，已取消换入"));
    }
    if check_codesign {
        delta::verify_codesign(staged_app)?;
    }

    let parent = target_app.parent().ok_or_else(|| "目标 App 路径无父目录".to_string())?;
    // macOS 同一文件系统设备（st_dev 相同）内跨目录 rename 也是原子的
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let dev_target = fs::metadata(parent).map(|m| m.dev()).map_err(|e| format!("读取目标目录属性失败：{e}"))?;
        let sp = staged_app.parent().ok_or_else(|| "暂存包路径无父目录".to_string())?;
        let dev_staged = fs::metadata(sp).map(|m| m.dev()).map_err(|e| format!("读取暂存目录属性失败：{e}"))?;
        if dev_target != dev_staged {
            return Err("暂存目录必须与目标 App 在同一文件系统以保证原子换入".to_string());
        }
    }
    let backup = parent.join(format!(".fxr_backup_{}_{}.app", expected_version.replace('.', "_"), std::process::id()));
    let _ = fs::remove_dir_all(&backup);

    fs::rename(target_app, &backup).map_err(|e| format!("备份原 App 失败（请确认目录可写）：{e}"))?;
    if let Err(e) = fs::rename(staged_app, target_app) {
        let rb = fs::rename(&backup, target_app);
        return Err(match rb {
            Ok(()) => format!("换入新 App 失败，已恢复原包：{e}"),
            Err(re) => format!("换入失败且恢复备份异常（备份在 {}）：{e} / {re}", backup.display()),
        });
    }

    // 换入后复核目标包
    let verify_res = (|| -> Result<(), String> {
        let v = delta::app_version(target_app)?;
        if v != expected_version {
            return Err(format!("换入后版本为 {v}，预期 {expected_version}"));
        }
        if check_codesign {
            delta::verify_codesign(target_app)?;
        }
        Ok(())
    })();

    if let Err(e) = verify_res {
        let _ = fs::rename(target_app, parent.join(format!(".fxr_broken_{}", std::process::id())));
        let rb = fs::rename(&backup, target_app);
        return Err(match rb {
            Ok(()) => format!("换入后复核失败，已回滚原包：{e}"),
            Err(re) => format!("复核失败回滚异常：{e} / {re}"),
        });
    }
    let _ = fs::remove_dir_all(&backup);
    Ok(())
}

fn find_extracted_app(unzip_dir: &Path) -> Result<PathBuf, String> {
    let entries: Vec<_> = fs::read_dir(unzip_dir).map_err(|e| format!("读取解压目录失败：{e}"))?.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())?;
    for e in &entries {
        let p = e.path();
        if p.is_dir() && p.extension().map(|s| s == "app").unwrap_or(false) {
            return Ok(p);
        }
    }
    // 兜底深入一层
    for e in &entries {
        let p = e.path();
        if p.is_dir() {
            if let Ok(inner) = find_extracted_app(&p) {
                return Ok(inner);
            }
        }
    }
    Err("完整包解压后未找到 .app 应用包".to_string())
}

/// 核心升级流水线：严格「增量优先 → 任一步失败（非用户取消）自动回退全量」。
/// inject_delta_corruption 仅用于端到端测试模拟下载后的增量损坏。
pub fn run_upgrade_pipeline(
    current_app: &Path,
    plan: &ResolvedPlan,
    data_dir: &Path,
    inject_delta_corruption: bool,
    progress: &mut dyn FnMut(UpdateEvent),
) -> Result<DoneInfo, String> {
    let disk_ver = delta::app_version(current_app).unwrap_or_default();
    if disk_ver == plan.target_version {
        // 已换入磁盘、只是还没重启：幂等直达「重启生效」
        return Ok(DoneInfo {
            to_version: plan.target_version.clone(),
            used_full: false,
            bytes_downloaded: 0,
            app_path: current_app.to_path_buf(),
        });
    }

    let work = data_dir.join("Updates/work");
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(&work).map_err(|e| format!("创建更新工作目录失败：{e}"))?;

    let parent = current_app.parent().ok_or_else(|| "目标 App 路径异常".to_string())?;
    let stage_parent = parent.join(format!(".fxr_stage_{}", std::process::id()));
    let _ = fs::remove_dir_all(&stage_parent);
    fs::create_dir_all(&stage_parent).map_err(|e| format!("无法在当前目录创建暂存区（目录可能不可写）：{e}"))?;

    let cleanup_all = || {
        let _ = fs::remove_dir_all(&work);
        let _ = fs::remove_dir_all(&stage_parent);
    };

    let mut delta_bytes = 0u64;

    // 第一优先：精确基线增量包
    if let Some(d) = &plan.delta {
        let delta_zip = work.join("delta.zip");
        progress(UpdateEvent::Progress { stage: "下载增量包".to_string(), pct: 2 });
        let dl_res = updater_net::download_file(
            &d.url,
            &delta_zip,
            Some(&d.sha256),
            (d.size.max(1024 * 1024)).saturating_mul(3),
            |done, total| {
                let denom = if total > 0 { total } else { d.size.max(1) };
                let pct = ((done as f64 / denom as f64) * 70.0).min(70.0) as u32;
                progress(UpdateEvent::Progress { stage: "下载增量包".to_string(), pct });
            },
        );

        match dl_res {
            Err(e) => {
                progress(UpdateEvent::Notice { text: format!("增量下载不可用，自动改用完整包") });
                let _ = e;
            }
            Ok(got_bytes) => {
                delta_bytes = got_bytes;
                let mut reject_reason: Option<String> = None;

                if inject_delta_corruption {
                    // 测试钩子：截断已下载的增量文件，走真实的 SHA-256 校验失败分支
                    if let Ok(bytes) = fs::read(&delta_zip) {
                        let half = &bytes[..bytes.len() / 2];
                        let _ = fs::write(&delta_zip, half);
                    }
                }

                // 哈希复验（覆盖测试截断场景）
                match delta::sha256_file(&delta_zip) {
                    Ok(h) if h.eq_ignore_ascii_case(&d.sha256) || d.sha256.is_empty() => {}
                    Ok(_) => reject_reason = Some("增量包 SHA-256 校验不符".to_string()),
                    Err(e) => reject_reason = Some(e),
                }

                if reject_reason.is_none() {
                    let stage_app = stage_parent.join("candidate.app");
                    progress(UpdateEvent::Progress { stage: "合并增量并核验".to_string(), pct: 76 });
                    let apply_res = delta::apply_delta_files(current_app, &delta_zip, &stage_app)
                        .and_then(|_| {
                            progress(UpdateEvent::Progress { stage: "校验应用签名".to_string(), pct: 88 });
                            delta::verify_codesign(&stage_app)
                        });

                    match apply_res {
                        Ok(()) => {
                            progress(UpdateEvent::Progress { stage: "原子换入新包".to_string(), pct: 95 });
                            match install_staged_into_target(current_app, &stage_app, &plan.target_version, true) {
                                Ok(()) => {
                                    cleanup_all();
                                    return Ok(DoneInfo {
                                        to_version: plan.target_version.clone(),
                                        used_full: false,
                                        bytes_downloaded: delta_bytes,
                                        app_path: current_app.to_path_buf(),
                                    });
                                }
                                Err(e) => {
                                    reject_reason = Some(e);
                                }
                            }
                        }
                        Err(e) => reject_reason = Some(e),
                    }
                    let _ = fs::remove_dir_all(&stage_app);
                }

                progress(UpdateEvent::Notice {
                    text: format!("增量未通过（{}），自动改用完整包", reject_reason.unwrap_or_default()),
                });
            }
        }
    }

    // 回退：官方完整包
    progress(UpdateEvent::Progress { stage: "下载完整包".to_string(), pct: 2 });
    let full_zip = work.join("full.zip");
    let full_bytes = updater_net::download_file(
        &plan.full.url,
        &full_zip,
        plan.full.sha256.as_deref(),
        plan.full.size.max(64 * 1024 * 1024).saturating_mul(3),
        |done, total| {
            let denom = if total > 0 { total } else { plan.full.size.max(1) };
            let pct = ((done as f64 / denom as f64) * 80.0).min(80.0) as u32;
            progress(UpdateEvent::Progress { stage: "下载完整包".to_string(), pct });
        },
    )?;
    // 全量 sha256 为可选（无 manifest 时为空），若提供已由 download_file 校验；空时补一次可读性检查
    if full_bytes == 0 {
        cleanup_all();
        return Err("下载的完整包大小为 0".to_string());
    }

    let unzip_dir = stage_parent.join("unzipped");
    fs::create_dir_all(&unzip_dir).map_err(|e| format!("创建解压目录失败：{e}"))?;
    progress(UpdateEvent::Progress { stage: "解压并核验完整包".to_string(), pct: 84 });
    let ditto_out = Command::new("ditto")
        .arg("-x")
        .arg("-k")
        .arg(&full_zip)
        .arg(&unzip_dir)
        .output()
        .map_err(|e| format!("调用 ditto 解压失败：{e}"))?;
    if !ditto_out.status.success() {
        cleanup_all();
        return Err(format!("完整包解压失败：{}", String::from_utf8_lossy(&ditto_out.stderr).trim()));
    }

    let candidate_raw = match find_extracted_app(&unzip_dir) {
        Ok(p) => p,
        Err(e) => {
            cleanup_all();
            return Err(e);
        }
    };
    // 将候选 App 移到 stage_parent 下与目标同目录的文件层级，保证 fs::rename 同文件系统原子
    let staged_target = stage_parent.join("full_candidate.app");
    if candidate_raw != staged_target {
        fs::rename(&candidate_raw, &staged_target).or_else(|_| {
            fs_extra_copy(&candidate_raw, &staged_target)
        }).map_err(|e| {
            cleanup_all();
            format!("准备暂存 App 失败：{e}")
        })?;
    }

    progress(UpdateEvent::Progress { stage: "原子换入完整包".to_string(), pct: 94 });
    if let Err(e) = install_staged_into_target(current_app, &staged_target, &plan.target_version, true) {
        cleanup_all();
        return Err(format!("全量换入失败（原 App 已保留）：{e}"));
    }

    cleanup_all();
    Ok(DoneInfo {
        to_version: plan.target_version.clone(),
        used_full: true,
        bytes_downloaded: delta_bytes + full_bytes,
        app_path: current_app.to_path_buf(),
    })
}

fn fs_extra_copy(src: &Path, dst: &Path) -> Result<(), std::io::Error> {
    fs::create_dir_all(dst)?;
    for e in fs::read_dir(src)? {
        let e = e?;
        let to = dst.join(e.file_name());
        if e.file_type()?.is_dir() {
            fs_extra_copy(&e.path(), &to)?;
        } else {
            fs::copy(e.path(), &to)?;
            fs::set_permissions(&to, e.metadata()?.permissions())?;
        }
    }
    Ok(())
}

struct WorkerState {
    cached: Option<(GithubRelease, Option<UpdateManifest>, ResolvedPlan)>,
    last_include_preview: bool,
}

pub struct UpdateHandle {
    pub cmd_tx: Sender<UpdateCommand>,
    pub event_rx: Receiver<UpdateEvent>,
}

pub fn spawn_update_worker(data_dir: PathBuf) -> UpdateHandle {
    let (cmd_tx, cmd_rx) = mpsc::channel::<UpdateCommand>();
    let (ev_tx, event_rx) = mpsc::channel::<UpdateEvent>();
    std::thread::Builder::new()
        .name("fxr-update-worker".into())
        .spawn(move || {
            let mut state = WorkerState { cached: None, last_include_preview: false };
            while let Ok(cmd) = cmd_rx.recv() {
                match cmd {
                    UpdateCommand::Check { silent, include_preview } => {
                        state.last_include_preview = include_preview;
                        let _ = ev_tx.send(UpdateEvent::Checking { silent });
                        match fetch_and_plan(&mut state, include_preview) {
                            Ok(None) => {
                                let _ = ev_tx.send(UpdateEvent::UpToDate { version: runtime_current_version(), silent });
                            }
                            Ok(Some((plan, summary, bytes, is_delta))) => {
                                let _ = ev_tx.send(UpdateEvent::Available {
                                    version: plan.target_version,
                                    summary,
                                    bytes,
                                    is_delta,
                                });
                            }
                            Err(e) => {
                                if !silent {
                                    let _ = ev_tx.send(UpdateEvent::Failed { message: e, silent: false });
                                }
                            }
                        }
                    }
                    UpdateCommand::StartUpgrade => {
                        let resolved = match state.cached.clone() {
                            Some((_rel, _m, plan)) => Ok(plan),
                            None => {
                                let inc = state.last_include_preview;
                                fetch_and_plan(&mut state, inc).and_then(|opt| match opt {
                                    Some((plan, _, _, _)) => Ok(plan),
                                    None => Err("当前已是最新版本".to_string()),
                                })
                            }
                        };
                        let Ok(plan) = resolved else {
                            let _ = ev_tx.send(UpdateEvent::Failed { message: resolved.unwrap_err(), silent: false });
                            continue;
                        };
                        let Some(target_app) = current_app_bundle_path() else {
                            let _ = ev_tx.send(UpdateEvent::Failed { message: "未找到当前 App 路径".to_string(), silent: false });
                            continue;
                        };
                        let ev_tx_p = ev_tx.clone();
                        let res = run_upgrade_pipeline(&target_app, &plan, &data_dir, false, &mut |ev| {
                            let _ = ev_tx_p.send(ev);
                        });
                        match res {
                            Ok(info) => {
                                let _ = ev_tx.send(UpdateEvent::ReadyRestart {
                                    version: info.to_version,
                                    app_path: info.app_path,
                                    used_full: info.used_full,
                                    bytes_downloaded: info.bytes_downloaded,
                                });
                            }
                            Err(e) => {
                                let _ = ev_tx.send(UpdateEvent::Failed { message: e, silent: false });
                            }
                        }
                    }
                }
            }
        })
        .expect("spawn update worker");

    UpdateHandle { cmd_tx, event_rx }
}

fn fetch_and_plan(state: &mut WorkerState, include_preview: bool) -> Result<Option<(ResolvedPlan, String, u64, bool)>, String> {
    let rel = updater_net::fetch_release_for_channel(include_preview)?;
    let manifest = updater_net::fetch_update_manifest(&rel);
    let cur = runtime_current_version();
    if !version_is_newer(&cur, &rel.version) {
        state.cached = None;
        return Ok(None);
    }
    let plan = plan_upgrade(&cur, &rel, manifest.as_ref())?;
    let (summary, bytes, is_delta) = plan_detail_label(&plan);
    state.cached = Some((rel, manifest, plan.clone()));
    Ok(Some((plan, summary, bytes, is_delta)))
}

/// 保存进度、启动换入后的新二进制并退出当前实例（供 UI「重启并升级」调用）
pub fn spawn_new_binary_after_exit(app_path: &Path) {
    let bin = app_path.join("Contents/MacOS/fxrbook");
    let _ = Command::new("/bin/sh")
        .arg("-c")
        .arg("sleep 0.5; exec \"$1\"")
        .arg("fxr-restart")
        .arg(&bin)
        .spawn();
}


#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateUiKind {
    Hidden,
    Checking,
    Available,
    Running,
    ReadyRestart,
    Failed,
}

#[derive(Debug, Clone)]
pub struct UpdateUiState {
    pub kind: UpdateUiKind,
    pub target_version: String,
    pub summary: String,
    pub status_text: String,
    pub pct: u32,
    pub app_path: Option<PathBuf>,
}

impl Default for UpdateUiState {
    fn default() -> Self {
        Self {
            kind: UpdateUiKind::Hidden,
            target_version: String::new(),
            summary: String::new(),
            status_text: String::new(),
            pct: 0,
            app_path: None,
        }
    }
}

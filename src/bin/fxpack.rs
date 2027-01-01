//! fxpack：阅伴增量补丁打包与应用 CLI（供 Scripts/release.sh、消融实验和端到端验证调用同一套生产代码）

use std::path::PathBuf;
use std::process::exit;

fn arg_after(args: &[String], flag: &str) -> Option<String> {
    args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).cloned()
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let cmd = args.get(1).map(String::as_str).unwrap_or("");
    match cmd {
        "version" => {
            let app = PathBuf::from(arg_after(&args, "--app").unwrap_or_default());
            match fxrbook::delta::app_version(&app) {
                Ok(v) => println!("{v}"),
                Err(e) => {
                    eprintln!("{e}");
                    exit(2);
                }
            }
        }
        "make-delta" => {
            let old_app = PathBuf::from(arg_after(&args, "--old").unwrap_or_default());
            let new_app = PathBuf::from(arg_after(&args, "--new").unwrap_or_default());
            let out = PathBuf::from(arg_after(&args, "--out").unwrap_or_default());
            match fxrbook::delta::build_delta(&old_app, &new_app, &out) {
                Ok(r) => println!(
                    "DELTA_OK from={} to={} files={} unchanged={} patched={} full={} bytes={}",
                    r.from_version, r.to_version, r.files_total, r.unchanged_count, r.patch_count, r.full_count, r.delta_zip_bytes
                ),
                Err(e) => {
                    eprintln!("DELTA_FAIL {e}");
                    exit(2);
                }
            }
        }
        "apply-delta" => {
            let old_app = PathBuf::from(arg_after(&args, "--old").unwrap_or_default());
            let delta = PathBuf::from(arg_after(&args, "--delta").unwrap_or_default());
            let out = PathBuf::from(arg_after(&args, "--out").unwrap_or_default());
            let check_sig = args.iter().any(|a| a == "--check-codesign");
            match fxrbook::delta::apply_delta_files(&old_app, &delta, &out) {
                Ok(v) => {
                    if check_sig {
                        if let Err(e) = fxrbook::delta::verify_codesign(&out) {
                            let _ = std::fs::remove_dir_all(&out);
                            eprintln!("APPLY_DELTA_FAIL {e}");
                            exit(3);
                        }
                    }
                    println!("APPLY_DELTA_OK version={v}");
                }
                Err(e) => {
                    eprintln!("APPLY_DELTA_FAIL {e}");
                    exit(2);
                }
            }
        }
        "ablation" => {
            let out = arg_after(&args, "--out");
            let v = fxrbook::updater_ablation::run_ablation();
            let txt = serde_json::to_string_pretty(&v).unwrap();
            if let Some(p) = out {
                let _ = std::fs::write(p, &txt);
            }
            println!("{txt}");
        }
        "e2e-upgrade" => {
            let app = PathBuf::from(arg_after(&args, "--app").unwrap_or_default());
            let data_dir = PathBuf::from(arg_after(&args, "--data-dir").unwrap_or_else(|| "/tmp/fxr_e2e_upd_data".to_string()));
            let inject = args.iter().any(|a| a == "--inject-bad-delta");
            let cur = fxrbook::delta::app_version(&app).unwrap_or_else(|e| { eprintln!("{e}"); exit(2) });
            let include_preview = args.iter().any(|a| a == "--include-preview");
            let rel = match fxrbook::updater_net::fetch_release_for_channel(include_preview) {
                Ok(r) => r,
                Err(e) => { eprintln!("fetch release failed: {e}"); exit(3); }
            };
            let manifest = fxrbook::updater_net::fetch_update_manifest(&rel);
            let plan = match fxrbook::updater::plan_upgrade(&cur, &rel, manifest.as_ref()) {
                Ok(p) => p,
                Err(e) => { eprintln!("plan failed: {e}"); exit(3); }
            };
            println!("E2E_PLAN from={} to={} has_delta={} delta_size={} full_size={}", cur, plan.target_version, plan.delta.is_some(), plan.delta.as_ref().map(|d| d.size).unwrap_or(0), plan.full.size);
            let res = fxrbook::updater::run_upgrade_pipeline(&app, &plan, &data_dir, inject, &mut |ev| {
                println!("E2E_EVENT {:?}", ev);
            });
            match res {
                Ok(info) => {
                    let v = fxrbook::delta::app_version(&info.app_path).unwrap_or_default();
                    let sig = fxrbook::delta::verify_codesign(&info.app_path);
                    println!("E2E_DONE used_full={} bytes={} version={} codesign_ok={}", info.used_full, info.bytes_downloaded, v, sig.is_ok());
                    if !sig.is_ok() || v != plan.target_version {
                        eprintln!("E2E_VERIFY_FAIL sig={:?}", sig);
                        exit(4);
                    }
                }
                Err(e) => {
                    eprintln!("E2E_UPGRADE_FAIL {e}");
                    exit(5);
                }
            }
        }
        _ => {
            eprintln!("usage: fxpack version|make-delta|apply-delta|ablation|e2e-upgrade ...");
            exit(64);
        }
    }
}

//! 线上 Release 清单真实拉取与增量/全量计划选择核验

use fxrbook::updater::plan_upgrade;
use fxrbook::updater_net::{fetch_latest_release, fetch_update_manifest};

fn main() {
    let rel = fetch_latest_release().expect("fetch latest GitHub release");
    let manifest = fetch_update_manifest(&rel).expect("fetch update-manifest.json");
    println!("LIVE_RELEASE tag={} assets={} deltas={}", rel.tag_name, rel.assets.len(), manifest.deltas.len());

    let p10 = plan_upgrade("0.1.0", &rel, Some(&manifest)).expect("plan 0.1.0");
    let p11 = plan_upgrade("0.1.1", &rel, Some(&manifest)).expect("plan 0.1.1");
    let p09 = plan_upgrade("0.0.9", &rel, Some(&manifest)).expect("plan 0.0.9 cross-version");

    let d10 = p10.delta.as_ref().expect("0.1.0 must have delta");
    let d11 = p11.delta.as_ref().expect("0.1.1 must have delta");
    assert_eq!(d10.from, "0.1.0");
    assert_eq!(d11.from, "0.1.1");
    assert!(p09.delta.is_none(), "0.0.9 跨版本不应抓到非自身基线的增量，必须直接全量");
    println!("LIVE_PLAN_010 delta_asset={} size={}", d10.asset_name, d10.size);
    println!("LIVE_PLAN_011 delta_asset={} size={}", d11.asset_name, d11.size);
    println!("LIVE_PLAN_009_CROSS_VERSION direct_full={} full_asset={}", p09.full.direct_reason.is_some(), p09.full.asset_name);
    println!("LIVE_PLAN_MATRIX_OK");
}

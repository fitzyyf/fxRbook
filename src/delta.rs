//! 纯 Rust App Bundle 增量补丁（delta）打包与应用：
//! - 未变文件零载荷（仅记 SHA-256 与权限），新增文件全量入包，变化文件用锚点匹配生成 Copy/Literal 指令流并 Deflate 压缩；
//! - 应用时逐文件严格核对 size 与 SHA-256，全部一致后产物与目标包逐字节等价；
//! - 所有输出只写入全新的暂存目录，原始 App 在磁盘上只读不动，失败可由调用方安全回退全量 zip。

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize};
use zip::write::SimpleFileOptions;

const PATCH_MAGIC: &[u8; 4] = b"FXD1";
const ANCHOR_STEP: usize = 64;
const SCAN_STEP: usize = 4;
const MIN_MATCH: usize = 48;
const MAX_CANDIDATES: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileKind {
    Unchanged,
    Full,
    Patch,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeltaFileEntry {
    pub path: String,
    pub size: u64,
    pub sha256: String,
    pub mode: u32,
    pub kind: FileKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeltaManifest {
    pub format: u32,
    pub from_version: String,
    pub to_version: String,
    pub files: Vec<DeltaFileEntry>,
}

#[derive(Debug, Clone)]
pub struct DeltaBuildReport {
    pub from_version: String,
    pub to_version: String,
    pub files_total: usize,
    pub unchanged_count: usize,
    pub patch_count: usize,
    pub full_count: usize,
    pub delta_zip_bytes: u64,
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let d = digest(&SHA256, bytes);
    let mut s = String::with_capacity(64);
    for b in d.as_ref() {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

pub fn sha256_file(path: &Path) -> Result<String, String> {
    let mut f = File::open(path).map_err(|e| format!("打开文件失败 {}：{e}", path.display()))?;
    let mut h = ring::digest::Context::new(&SHA256);
    let mut buf = [0u8; 65536];
    loop {
        let n = f.read(&mut buf).map_err(|e| format!("读取文件失败：{e}"))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    let out = h.finish();
    let mut s = String::with_capacity(64);
    for b in out.as_ref() {
        s.push_str(&format!("{b:02x}"));
    }
    Ok(s)
}

pub fn app_version(app: &Path) -> Result<String, String> {
    let plist = app.join("Contents/Info.plist");
    let out = Command::new("plutil")
        .args(["-extract", "CFBundleShortVersionString", "raw", "-o", "-"])
        .arg(&plist)
        .output()
        .map_err(|e| format!("调用 plutil 失败：{e}"))?;
    if !out.status.success() {
        return Err(format!("读取 Info.plist 版本失败：{}", String::from_utf8_lossy(&out.stderr)));
    }
    let v = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if v.is_empty() {
        Err("Info.plist 缺少 CFBundleShortVersionString".to_string())
    } else {
        Ok(v)
    }
}

pub fn verify_codesign(app: &Path) -> Result<(), String> {
    let out = Command::new("codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(app)
        .output()
        .map_err(|e| format!("调用 codesign 失败：{e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("代码签名校验失败：{}", String::from_utf8_lossy(&out.stderr).trim()))
    }
}

#[cfg(unix)]
fn file_mode(path: &Path) -> u32 {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(path).map(|m| m.mode() & 0o777).unwrap_or(0o644)
}

#[cfg(not(unix))]
fn file_mode(_path: &Path) -> u32 {
    0o644
}

fn set_mode(path: &Path, mode: u32) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).map_err(|e| format!("设置权限失败：{e}"))?;
    }
    let _ = mode;
    Ok(())
}

fn copy_preserve(src: &Path, dst: &Path, mode: u32) -> Result<(), String> {
    if let Some(p) = dst.parent() {
        fs::create_dir_all(p).map_err(|e| format!("创建目录失败：{e}"))?;
    }
    fs::copy(src, dst).map_err(|e| format!("复制文件失败 {}：{e}", src.display()))?;
    set_mode(dst, mode)
}

fn list_rel_files(root: &Path) -> Result<Vec<String>, String> {
    fn walk(base: &Path, cur: &Path, out: &mut Vec<String>) -> Result<(), String> {
        let mut entries: Vec<_> = fs::read_dir(cur)
            .map_err(|e| format!("读取目录失败 {}：{e}", cur.display()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let ft = e.file_type().map_err(|e| e.to_string())?;
            let p = e.path();
            if ft.is_dir() {
                walk(base, &p, out)?;
            } else if ft.is_file() {
                let rel = p.strip_prefix(base).map_err(|e| e.to_string())?.to_string_lossy().replace('\\', "/");
                out.push(rel);
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(root, root, &mut out)?;
    out.sort();
    Ok(out)
}

#[inline]
fn hash16(slice: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in &slice[..16] {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

enum Op {
    Copy(u64, u64),
    Literal(Vec<u8>),
}

fn emit_copy(ops: &mut Vec<Op>, off: u64, len: u64) {
    if let Some(Op::Copy(prev_off, prev_len)) = ops.last_mut() {
        if *prev_off + *prev_len == off {
            *prev_len += len;
            return;
        }
    }
    ops.push(Op::Copy(off, len));
}

fn emit_literal(ops: &mut Vec<Op>, data: &[u8]) {
    if data.is_empty() {
        return;
    }
    if let Some(Op::Literal(buf)) = ops.last_mut() {
        buf.extend_from_slice(data);
    } else {
        ops.push(Op::Literal(data.to_vec()));
    }
}

pub fn compute_patch(old: &[u8], new: &[u8]) -> Vec<u8> {
    let mut ops: Vec<Op> = Vec::new();
    if old.len() >= 16 && new.len() >= 16 {
        let mut table: HashMap<u64, Vec<usize>> = HashMap::new();
        let mut idx = 0usize;
        while idx + 16 <= old.len() {
            table.entry(hash16(&old[idx..])).or_default().push(idx);
            // 控制候选数量：同哈希只保留前 MAX_CANDIDATES 个位置
            if let Some(v) = table.get_mut(&hash16(&old[idx..])) {
                if v.len() > MAX_CANDIDATES {
                    v.truncate(MAX_CANDIDATES);
                }
            }
            idx += ANCHOR_STEP;
        }

        let mut lit_start = 0usize;
        let mut pos = 0usize;
        while pos + 16 <= new.len() {
            let key = hash16(&new[pos..pos + 16]);
            let mut best: Option<(usize, usize, usize)> = None; // (back, old_off, forward_len)
            if let Some(cands) = table.get(&key) {
                for &cand in cands {
                    if cand >= old.len() {
                        continue;
                    }
                    let mut fwd = 0usize;
                    let max_fwd = new.len() - pos;
                    let max_old_fwd = old.len() - cand;
                    let lim = max_fwd.min(max_old_fwd);
                    while fwd < lim && new[pos + fwd] == old[cand + fwd] {
                        fwd += 1;
                    }
                    if fwd < MIN_MATCH / 2 {
                        continue;
                    }
                    // 向前匹配不足阈值时尝试向前回溯吸收前面跳过的几字节
                    let mut back = 0usize;
                    let max_back = pos - lit_start;
                    while back < max_back && cand >= back + 1 {
                        let nb = pos - back - 1;
                        let ob = cand - back - 1;
                        if new[nb] == old[ob] {
                            back += 1;
                        } else {
                            break;
                        }
                    }
                    let total_score = fwd + back;
                    if total_score >= MIN_MATCH && best.map(|(bb, _, ff)| bb + ff < total_score).unwrap_or(true) {
                        best = Some((back, cand - back, fwd + back));
                    }
                }
            }

            if let Some((back, old_off, mlen)) = best {
                emit_literal(&mut ops, &new[lit_start..pos - back]);
                emit_copy(&mut ops, old_off as u64, mlen as u64);
                pos += (mlen - back).max(1);
                lit_start = pos;
            } else {
                pos += SCAN_STEP;
            }
        }
        emit_literal(&mut ops, &new[lit_start..]);
    } else {
        emit_literal(&mut ops, new);
    }

    let mut out = Vec::with_capacity(64 + new.len() / 2);
    out.extend_from_slice(PATCH_MAGIC);
    for op in ops {
        match op {
            Op::Copy(off, len) => {
                out.push(1u8);
                out.extend_from_slice(&off.to_le_bytes());
                out.extend_from_slice(&len.to_le_bytes());
            }
            Op::Literal(buf) => {
                out.push(2u8);
                out.extend_from_slice(&(buf.len() as u32).to_le_bytes());
                out.extend_from_slice(&buf);
            }
        }
    }
    out
}

pub fn apply_patch(old: &[u8], patch: &[u8], expected_size: u64) -> Result<Vec<u8>, String> {
    if patch.len() < 4 || &patch[..4] != PATCH_MAGIC {
        return Err("补丁头格式错误".to_string());
    }
    let mut p = 4usize;
    let mut out = Vec::with_capacity((expected_size.min(64 * 1024 * 1024)) as usize);
    while p < patch.len() {
        let tag = patch[p];
        p += 1;
        match tag {
            1 => {
                if p + 16 > patch.len() {
                    return Err("Copy 指令截断".to_string());
                }
                let off = u64::from_le_bytes(patch[p..p + 8].try_into().unwrap());
                let len = u64::from_le_bytes(patch[p + 8..p + 16].try_into().unwrap());
                p += 16;
                let end = off.checked_add(len).ok_or_else(|| "Copy 偏移溢出".to_string())?;
                if end > old.len() as u64 {
                    return Err("Copy 引用超出原文件范围".to_string());
                }
                out.extend_from_slice(&old[off as usize..end as usize]);
            }
            2 => {
                if p + 4 > patch.len() {
                    return Err("Literal 长度截断".to_string());
                }
                let len = u32::from_le_bytes(patch[p..p + 4].try_into().unwrap()) as usize;
                p += 4;
                if p + len > patch.len() {
                    return Err("Literal 数据截断".to_string());
                }
                out.extend_from_slice(&patch[p..p + len]);
                p += len;
            }
            _ => return Err(format!("未知补丁指令 tag={tag}")),
        }
        if out.len() as u64 > expected_size {
            return Err("补丁输出超出预期文件大小".to_string());
        }
    }
    if out.len() as u64 != expected_size {
        return Err(format!("补丁输出大小 {} != 预期 {expected_size}", out.len()));
    }
    Ok(out)
}

pub fn build_delta(old_app: &Path, new_app: &Path, out_zip: &Path) -> Result<DeltaBuildReport, String> {
    let from_version = app_version(old_app)?;
    let to_version = app_version(new_app)?;
    let old_files = list_rel_files(old_app)?;
    let new_files = list_rel_files(new_app)?;

    let mut entries: Vec<DeltaFileEntry> = Vec::new();
    let mut payloads: Vec<(String, Vec<u8>)> = Vec::new();

    for rel in &new_files {
        let npath = new_app.join(rel);
        let data = fs::read(&npath).map_err(|e| format!("读取新文件 {rel} 失败：{e}"))?;
        let hash = sha256_hex(&data);
        let mode = file_mode(&npath);
        let size = data.len() as u64;
        if old_files.contains(rel) {
            let opath = old_app.join(rel);
            let old_data = fs::read(&opath).map_err(|e| format!("读取旧文件 {rel} 失败：{e}"))?;
            if sha256_hex(&old_data) == hash {
                entries.push(DeltaFileEntry { path: rel.clone(), size, sha256: hash, mode, kind: FileKind::Unchanged });
                continue;
            }
            let patch = compute_patch(&old_data, &data);
            // 对高度重排的随机文件，压缩后补丁可能比全量还大：取更小者
            let idx = entries.len();
            let p_name = format!("patches/{idx}.bin");
            let f_name = format!("files/{idx}.bin");
            let raw_full_len = data.len();
            if patch.len() >= raw_full_len / 2 && data.len() < 262_144 {
                entries.push(DeltaFileEntry { path: rel.clone(), size, sha256: hash, mode, kind: FileKind::Full });
                payloads.push((f_name, data));
            } else {
                entries.push(DeltaFileEntry { path: rel.clone(), size, sha256: hash, mode, kind: FileKind::Patch });
                payloads.push((p_name, patch));
            }
        } else {
            let idx = entries.len();
            entries.push(DeltaFileEntry { path: rel.clone(), size, sha256: hash, mode, kind: FileKind::Full });
            payloads.push((format!("files/{idx}.bin"), data));
        }
    }

    let manifest = DeltaManifest { format: 1, from_version: from_version.clone(), to_version: to_version.clone(), files: entries };
    if let Some(parent) = out_zip.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建输出目录失败：{e}"))?;
    }
    let file = File::create(out_zip).map_err(|e| format!("创建 delta 文件失败：{e}"))?;
    let mut zw = zip::ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);

    let ms = serde_json::to_vec(&manifest).map_err(|e| e.to_string())?;
    zw.start_file("manifest.json", opts).map_err(|e| e.to_string())?;
    zw.write_all(&ms).map_err(|e| e.to_string())?;
    for (name, data) in &payloads {
        zw.start_file(name, opts).map_err(|e| e.to_string())?;
        zw.write_all(data).map_err(|e| e.to_string())?;
    }
    let mut w = zw.finish().map_err(|e| e.to_string())?;
    w.flush().ok();
    let zip_bytes = fs::metadata(out_zip).map(|m| m.len()).unwrap_or(0);

    let unchanged_count = manifest.files.iter().filter(|e| e.kind == FileKind::Unchanged).count();
    let patch_count = manifest.files.iter().filter(|e| e.kind == FileKind::Patch).count();
    let full_count = manifest.files.iter().filter(|e| e.kind == FileKind::Full).count();

    Ok(DeltaBuildReport {
        from_version,
        to_version,
        files_total: manifest.files.len(),
        unchanged_count,
        patch_count,
        full_count,
        delta_zip_bytes: zip_bytes,
    })
}

pub fn read_delta_manifest(delta_zip: &Path) -> Result<DeltaManifest, String> {
    let f = File::open(delta_zip).map_err(|e| format!("打开 delta 包失败：{e}"))?;
    let mut archive = zip::ZipArchive::new(f).map_err(|e| format!("delta zip 格式损坏：{e}"))?;
    let mut entry = archive.by_name("manifest.json").map_err(|e| format!("缺少 delta manifest：{e}"))?;
    let mut s = String::new();
    entry.read_to_string(&mut s).map_err(|e| format!("读取 manifest 失败：{e}"))?;
    serde_json::from_str(&s).map_err(|e| format!("解析 delta manifest 失败：{e}"))
}

/// 只写入全新的暂存目录，任何哈希失败都会清理半成品目录并返回错误。
pub fn apply_delta_files(old_app: &Path, delta_zip: &Path, staging_out: &Path) -> Result<String, String> {
    let manifest = read_delta_manifest(delta_zip)?;
    if manifest.format != 1 {
        return Err("不支持的 delta 格式版本".to_string());
    }
    let old_ver = app_version(old_app)?;
    if old_ver != manifest.from_version {
        return Err(format!("增量基线不匹配：当前为 {old_ver}，补丁要求 {}", manifest.from_version));
    }
    if staging_out.exists() {
        fs::remove_dir_all(staging_out).map_err(|e| format!("清理暂存目录失败：{e}"))?;
    }
    fs::create_dir_all(staging_out).map_err(|e| format!("创建暂存目录失败：{e}"))?;

    let run = || -> Result<(), String> {
        let f = File::open(delta_zip).map_err(|e| format!("打开 delta 包失败：{e}"))?;
        let mut archive = zip::ZipArchive::new(f).map_err(|e| format!("打开 delta zip 失败：{e}"))?;
        for (idx, ent) in manifest.files.iter().enumerate() {
            if ent.path.contains("..") || ent.path.starts_with('/') {
                return Err(format!("非法文件路径：{}", ent.path));
            }
            let dst = staging_out.join(&ent.path);
            match ent.kind {
                FileKind::Unchanged => {
                    let src = old_app.join(&ent.path);
                    copy_preserve(&src, &dst, ent.mode)?;
                }
                FileKind::Full => {
                    let name = format!("files/{idx}.bin");
                    let mut e = archive.by_name(&name).map_err(|e| format!("缺少 {name}：{e}"))?;
                    let mut buf = Vec::with_capacity(ent.size as usize);
                    e.read_to_end(&mut buf).map_err(|e| format!("读取 {name} 失败：{e}"))?;
                    if let Some(p) = dst.parent() {
                        fs::create_dir_all(p).map_err(|e| format!("创建目录失败：{e}"))?;
                    }
                    fs::write(&dst, &buf).map_err(|e| format!("写入 {rel} 失败：{e}", rel = ent.path))?;
                    set_mode(&dst, ent.mode)?;
                }
                FileKind::Patch => {
                    let name = format!("patches/{idx}.bin");
                    let mut e = archive.by_name(&name).map_err(|e| format!("缺少 {name}：{e}"))?;
                    let mut pbuf = Vec::new();
                    e.read_to_end(&mut pbuf).map_err(|e| format!("读取 {name} 失败：{e}"))?;
                    let old_data = fs::read(old_app.join(&ent.path)).map_err(|e| format!("读取旧文件失败：{e}"))?;
                    let out = apply_patch(&old_data, &pbuf, ent.size)?;
                    if let Some(p) = dst.parent() {
                        fs::create_dir_all(p).map_err(|e| format!("创建目录失败：{e}"))?;
                    }
                    fs::write(&dst, &out).map_err(|e| format!("写入文件失败：{e}"))?;
                    set_mode(&dst, ent.mode)?;
                }
            }
            if let Some(p) = dst.parent() {
                let _ = p;
            }
            let dst_path: PathBuf = dst;
            let got_hash = sha256_file(&dst_path)?;
            if got_hash != ent.sha256 {
                return Err(format!("文件 {} 重构后 SHA-256 不匹配（增量内容损坏）", ent.path));
            }
        }
        Ok(())
    };

    match run() {
        Ok(()) => {
            let v = app_version(staging_out)?;
            if v != manifest.to_version {
                let _ = fs::remove_dir_all(staging_out);
                return Err(format!("暂存包版本 {v} 与目标 {} 不一致", manifest.to_version));
            }
            Ok(v)
        }
        Err(e) => {
            let _ = fs::remove_dir_all(staging_out);
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("fxr_delta_{tag}_{}", std::process::id() + SystemTime::now().duration_since(UNIX_EPOCH).unwrap().subsec_nanos()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn write_mini_app(dir: &Path, ver: &str, main_body: &[u8]) {
        fs::create_dir_all(dir.join("Contents/MacOS")).unwrap();
        fs::create_dir_all(dir.join("Contents/Resources")).unwrap();
        fs::write(
            dir.join("Contents/Info.plist"),
            format!("<?xml version=\"1.0\"?><plist version=\"1.0\"><dict><key>CFBundleShortVersionString</key><string>{ver}</string></dict></plist>"),
        )
        .unwrap();
        fs::write(dir.join("Contents/MacOS/fxrbook"), main_body).unwrap();
        fs::write(dir.join("Contents/Resources/icon.icns"), vec![7u8; 4096]).unwrap();
        set_mode(&dir.join("Contents/MacOS/fxrbook"), 0o755).unwrap();
    }

    #[test]
    fn patch_roundtrip_exact_on_shifted_and_inserted_data() {
        let mut old = Vec::new();
        for i in 0..200_000u32 {
            old.push(((i.wrapping_mul(2654435761) >> 13) & 0xFF) as u8);
        }
        let mut new = Vec::new();
        new.extend_from_slice(&old[..50_000]);
        new.extend_from_slice(b"INSERTED NEW SECTION WITH SPECIAL STRINGS \x00\x01\x02");
        new.extend_from_slice(&old[50_000..120_000]);
        // 局部小改动
        new.extend_from_slice(&old[120_000..150_000].iter().map(|b| b.wrapping_add(1)).collect::<Vec<_>>());
        new.extend_from_slice(&old[150_000..]);

        let p = compute_patch(&old, &new);
        assert!(p.len() < new.len() / 2, "相似内容补丁应远小于原文：{} vs {}", p.len(), new.len());
        let out = apply_patch(&old, &p, new.len() as u64).unwrap();
        assert_eq!(out, new);
    }

    #[test]
    fn bundle_delta_unchanged_skips_payload_and_tamper_rejected() {
        let root = temp_dir("bundle");
        let old_app = root.join("old.app");
        let new_app = root.join("new.app");
        let bin_old = vec![42u8; 300_000];
        let mut bin_new = bin_old.clone();
        for i in 1000..1100 {
            bin_new[i] = 99;
        }
        bin_new.extend_from_slice(b"tail appended");
        write_mini_app(&old_app, "1.0.0", &bin_old);
        write_mini_app(&new_app, "1.1.0", &bin_new);
        // 加一个全新资源文件
        fs::write(new_app.join("Contents/Resources/new.txt"), b"new resource").unwrap();

        let zpath = root.join("delta.zip");
        let rep = build_delta(&old_app, &new_app, &zpath).unwrap();
        assert_eq!(rep.unchanged_count, 1, "只有 icon.icns 未变化应为零载荷复制");
        assert!(rep.patch_count >= 1);

        let out_app = root.join("out.app");
        let to_v = apply_delta_files(&old_app, &zpath, &out_app).unwrap();
        assert_eq!(to_v, "1.1.0");
        assert_eq!(fs::read(out_app.join("Contents/MacOS/fxrbook")).unwrap(), bin_new);
        assert_eq!(fs::read(out_app.join("Contents/Resources/new.txt")).unwrap(), b"new resource");

        // 篡改补丁流一个字节（解压后校验失败）或损坏 zip 都应拒绝且不污染原包
        let mut zbytes = fs::read(&zpath).unwrap();
        let zlen = zbytes.len();
        for b in &mut zbytes[(zlen / 2)..(zlen / 2 + 10)] {
            *b ^= 0xFF;
        }
        let bad_zip = root.join("bad.zip");
        fs::write(&bad_zip, zbytes).unwrap();
        let bad_out = root.join("bad_out.app");
        assert!(apply_delta_files(&old_app, &bad_zip, &bad_out).is_err(), "损坏的 delta 必须被拒绝");
        assert!(!bad_out.exists(), "失败后半成品暂存目录必须清理");
        assert_eq!(fs::read(old_app.join("Contents/MacOS/fxrbook")).unwrap(), bin_old, "原 App 不能受影响");

        let _ = fs::remove_dir_all(&root);
    }
}

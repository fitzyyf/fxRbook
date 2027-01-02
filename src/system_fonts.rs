//! macOS 已安装系统字体家族枚举（CoreText 稳定 C ABI）与字体筛选纯函数。

use std::sync::OnceLock;

#[cfg(target_os = "macos")]
pub(crate) mod cf_ffi {
    use std::ffi::{c_char, c_void, CStr, CString};

    pub const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        pub fn CFStringCreateWithCString(alloc: *const c_void, cstr: *const c_char, encoding: u32) -> *const c_void;
        pub fn CFStringGetCString(s: *const c_void, buf: *mut c_char, max: isize, encoding: u32) -> bool;
        pub fn CFArrayGetCount(arr: *const c_void) -> isize;
        pub fn CFArrayGetValueAtIndex(arr: *const c_void, idx: isize) -> *const c_void;
        pub fn CFRelease(cf: *const c_void);
    }

    #[link(name = "CoreText", kind = "framework")]
    unsafe extern "C" {
        pub fn CTFontManagerCopyAvailableFontFamilyNames() -> *const c_void;
        pub fn CTFontCreateWithName(name: *const c_void, size: f64, matrix: *const c_void) -> *const c_void;
        pub fn CTFontCopyPostScriptName(font: *const c_void) -> *const c_void;
    }

    pub fn cfstr_from_str(s: &str) -> Option<*const c_void> {
        let cs = CString::new(s).ok()?;
        unsafe {
            let p = CFStringCreateWithCString(std::ptr::null(), cs.as_ptr(), K_CF_STRING_ENCODING_UTF8);
            if p.is_null() { None } else { Some(p) }
        }
    }

    pub fn cfstr_to_string(p: *const c_void) -> Option<String> {
        if p.is_null() {
            return None;
        }
        unsafe {
            let mut buf = [0 as c_char; 512];
            if CFStringGetCString(p, buf.as_mut_ptr(), buf.len() as isize, K_CF_STRING_ENCODING_UTF8) {
                CStr::from_ptr(buf.as_ptr()).to_str().ok().map(|s| s.to_string())
            } else {
                None
            }
        }
    }
}

/// 返回系统已安装的可见字体家族名（过滤 `.` 开头系统内部保留字体，排序去重，进程内缓存一次）。
pub fn available_font_families() -> Vec<String> {
    static CACHE: OnceLock<Vec<String>> = OnceLock::new();
    CACHE.get_or_init(|| enumerate_system_font_families()).clone()
}

#[cfg(target_os = "macos")]
fn enumerate_system_font_families() -> Vec<String> {
    let mut out = Vec::new();
    unsafe {
        use cf_ffi::*;
        let arr = CTFontManagerCopyAvailableFontFamilyNames();
        if !arr.is_null() {
            let n = CFArrayGetCount(arr);
            for i in 0..n {
                let s_ptr = CFArrayGetValueAtIndex(arr, i);
                if let Some(s) = cfstr_to_string(s_ptr) {
                    let s = s.trim().to_string();
                    if is_valid_font_family_name(&s) && !s.starts_with('.') {
                        out.push(s);
                    }
                }
            }
            CFRelease(arr);
        }
    }
    out.sort();
    out.dedup();
    if out.is_empty() {
        out = fallback_families();
    }
    out
}

#[cfg(not(target_os = "macos"))]
fn enumerate_system_font_families() -> Vec<String> {
    fallback_families()
}

fn fallback_families() -> Vec<String> {
    ["Songti SC", "Kaiti SC", "Yuanti SC", "PingFang SC", "Georgia", "Times New Roman"]
        .iter()
        .map(|s| s.to_string())
        .collect()
}

/// 合法字体家族名校验（中英文/空格/连字符允许；拒绝空串、控制字符与超长串）。
pub fn is_valid_font_family_name(s: &str) -> bool {
    let t = s.trim();
    !t.is_empty() && t.chars().count() <= 100 && !t.chars().any(|c| c.is_control())
}

/// 解析出用于 CoreText 精确测量字宽的 PostScript 字体名（优先真实 PostScript 名，避免多字重家族取错）。
pub fn coretext_measure_name_for_family(family_name: &str) -> String {
    let t = family_name.trim();
    if t.is_empty() {
        return "PingFangSC-Regular".to_string();
    }
    #[cfg(target_os = "macos")]
    unsafe {
        use cf_ffi::*;
        if let Some(name_ref) = cfstr_from_str(t) {
            let font = CTFontCreateWithName(name_ref, 14.0, std::ptr::null());
            CFRelease(name_ref);
            if !font.is_null() {
                let ps = CTFontCopyPostScriptName(font);
                CFRelease(font);
                if !ps.is_null() {
                    let s = cfstr_to_string(ps);
                    CFRelease(ps);
                    if let Some(s) = s {
                        if !s.trim().is_empty() {
                            return s;
                        }
                    }
                }
            }
        }
    }
    t.to_string()
}

fn search_aliases_for_family(family: &str) -> String {
    let f = family.to_lowercase();
    let mut extra = String::new();
    for (kw, tag) in [
        ("song", "宋 书宋 宋体"),
        ("ming", "明 明体"),
        ("kai", "楷 楷体"),
        ("hei", "黑 黑体"),
        ("pingfang", "苹方 黑 黑体"),
        ("yuan", "圆 圆体"),
        ("sans", "黑 无衬线"),
        ("serif", "宋 衬线"),
        ("mono", "等宽"),
        ("wenkai", "文楷 楷"),
    ] {
        if f.contains(kw) {
            extra.push_str(tag);
            extra.push(' ');
        }
    }
    extra
}

/// 纯筛选函数：关键字不区分大小写匹配（含常见中文别名），前缀匹配排最前。
pub fn filter_font_families(all: &[String], query: &str) -> Vec<String> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return all.to_vec();
    }
    let mut scored: Vec<(u8, String)> = Vec::new();
    for f in all {
        let fl = f.to_lowercase();
        let alias = search_aliases_for_family(f).to_lowercase();
        if fl.starts_with(&q) {
            scored.push((0, f.clone()));
        } else if fl.contains(&q) {
            scored.push((1, f.clone()));
        } else if alias.contains(&q) {
            scored.push((2, f.clone()));
        }
    }
    scored.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, s)| s).collect()
}

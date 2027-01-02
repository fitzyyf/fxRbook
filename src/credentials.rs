//! 本机敏感凭据独立存储：API Key 等绝不写入 settings.json（避免随 iCloud 同步上云），
//! 固定保存在本地 data_dir/credentials.json 且权限 0600（不进任何云目录，不随诊断导出）。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct LocalCredentials {
    #[serde(default)]
    pub translate_api_key: String,
}

fn cred_path(data_dir: &Path) -> PathBuf {
    data_dir.join("credentials.json")
}

pub fn load_api_key(data_dir: &Path) -> String {
    let p = cred_path(data_dir);
    std::fs::read_to_string(&p)
        .ok()
        .and_then(|s| serde_json::from_str::<LocalCredentials>(&s).ok())
        .map(|c| c.translate_api_key)
        .unwrap_or_default()
}

/// 写入本地凭据（0600）；传空字符串时若已有凭据文件则清空该字段（保留原子写）。
pub fn save_api_key(data_dir: &Path, key: &str) -> Result<(), String> {
    std::fs::create_dir_all(data_dir).map_err(|e| format!("创建凭据目录失败：{e}"))?;
    let p = cred_path(data_dir);
    let body = serde_json::to_vec_pretty(&LocalCredentials { translate_api_key: key.to_string() })
        .map_err(|e| format!("序列化凭据失败：{e}"))?;
    let tmp = data_dir.join(format!(".credentials.json.tmp.{}", std::process::id()));
    std::fs::write(&tmp, &body).map_err(|e| format!("写凭据临时文件失败：{e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, &p).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("替换凭据文件失败：{e}")
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_key_persisted_local_only_with_0600_mode() {
        let d = std::env::temp_dir().join(format!("fxr_cred_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();

        assert_eq!(load_api_key(&d), "");
        save_api_key(&d, "sk-local-secret-key").unwrap();
        assert_eq!(load_api_key(&d), "sk-local-secret-key");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(cred_path(&d)).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "凭据文件权限必须 0600");
        }
        let raw = std::fs::read_to_string(cred_path(&d)).unwrap();
        assert!(raw.contains("sk-local-secret-key"));

        let _ = std::fs::remove_dir_all(&d);
    }
}

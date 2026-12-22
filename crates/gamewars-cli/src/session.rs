use gamewars_core::auth::DEFAULT_GAMEWARS_ORIGIN;
use serde::{Deserialize, Serialize};
use std::env;
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliSessionRecord {
    pub api_origin: String,
    pub issuer: String,
    pub client_id: String,
    pub principal: String,
    pub access_token: String,
}

pub fn session_file_path() -> PathBuf {
    if let Ok(custom) = env::var("GAMEWARS_CLI_SESSION_PATH") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    dirs::data_local_dir()
        .unwrap_or_else(env::temp_dir)
        .join("GameWarsCli")
        .join("session.json")
}

pub fn load_session() -> Option<CliSessionRecord> {
    load_session_at(&session_file_path())
}

pub fn load_session_at(path: &PathBuf) -> Option<CliSessionRecord> {
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

pub fn save_session(record: &CliSessionRecord) -> Result<PathBuf, String> {
    save_session_at(&session_file_path(), record)
}

pub fn save_session_at(path: &PathBuf, record: &CliSessionRecord) -> Result<PathBuf, String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建会话目录失败: {e}"))?;
    }
    let serialized =
        serde_json::to_string_pretty(record).map_err(|e| format!("序列化会话失败: {e}"))?;
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
            .map_err(|e| format!("写入本地会话失败: {e}"))?;
        f.write_all(serialized.as_bytes())
            .map_err(|e| format!("写入本地会话失败: {e}"))?;
    }
    #[cfg(not(unix))]
    {
        fs::write(path, serialized).map_err(|e| format!("写入本地会话失败: {e}"))?;
    }
    Ok(path.clone())
}

pub fn clear_session() -> Result<bool, String> {
    clear_session_at(&session_file_path())
}

pub fn clear_session_at(path: &PathBuf) -> Result<bool, String> {
    if path.exists() {
        fs::remove_file(path).map_err(|e| format!("删除本地会话文件失败: {e}"))?;
        Ok(true)
    } else {
        Ok(false)
    }
}

/// 解析目标 API 网关与访问令牌（优先级：显式参数 > `GAMEWARS_TOKEN` / `GAMEWARS_API_ORIGIN` 环境变量 > 本地 `session.json`）。
pub fn resolve_api_and_token(
    explicit_api: Option<String>,
    explicit_token: Option<String>,
) -> Result<(String, String), String> {
    resolve_with_saved(
        explicit_api,
        explicit_token,
        env::var("GAMEWARS_API_ORIGIN").ok(),
        env::var("GAMEWARS_TOKEN").ok(),
        load_session(),
    )
}

fn resolve_with_saved(
    explicit_api: Option<String>,
    explicit_token: Option<String>,
    env_api: Option<String>,
    env_token: Option<String>,
    saved: Option<CliSessionRecord>,
) -> Result<(String, String), String> {
    let api = explicit_api
        .or(env_api)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| saved.as_ref().map(|s| s.api_origin.clone()))
        .unwrap_or_else(|| DEFAULT_GAMEWARS_ORIGIN.to_string());

    let token = explicit_token
        .or(env_token)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            saved
                .filter(|s| s.api_origin.eq_ignore_ascii_case(&api))
                .map(|s| s.access_token)
        })
        .ok_or_else(|| {
            "未检测到有效登录凭据，请先执行 `gamewars-cli login` 或设置 `GAMEWARS_TOKEN` 环境变量"
                .to_string()
        })?;

    Ok((api, token))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_session_roundtrip_and_origin_scoped_token_resolution() {
        let path = env::temp_dir().join(format!(
            "gamewars-cli-session-test-{}.json",
            std::process::id()
        ));
        let _ = clear_session_at(&path);

        let rec = CliSessionRecord {
            api_origin: "https://gamewars.aiaimimi.com".into(),
            issuer: "https://auth.aiaimimi.com".into(),
            client_id: "client-1".into(),
            principal: "user:creator".into(),
            access_token: "saved-jwt-1".into(),
        };
        save_session_at(&path, &rec).unwrap();
        let loaded = load_session_at(&path).expect("loaded session");
        assert_eq!(loaded.principal, "user:creator");

        // 同域自动命中本地会话令牌
        let (api, tok) = resolve_with_saved(None, None, None, None, Some(loaded.clone())).unwrap();
        assert_eq!(api, "https://gamewars.aiaimimi.com");
        assert_eq!(tok, "saved-jwt-1");

        // 切换至不同 API Origin 时绝不泄露原生产域会话令牌！
        assert!(resolve_with_saved(
            Some("https://other.example.com".into()),
            None,
            None,
            None,
            Some(loaded)
        )
        .is_err());

        assert!(clear_session_at(&path).unwrap());
        assert!(!clear_session_at(&path).unwrap());
    }
}

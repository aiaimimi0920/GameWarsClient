//! NAccount OAuth2 S256 PKCE 强随机挑战（系统 CSPRNG）、单次事务绑定与授权码安全兑换。

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};
use url::Url;

pub const DEFAULT_NACCOUNT_ISSUER: &str = "https://auth.aiaimimi.com";
pub const DEFAULT_GAMEWARS_ORIGIN: &str = "https://gamewars.aiaimimi.com";
pub const DEFAULT_NATIVE_CLIENT_ID: &str =
    "2E8a75FA90E6FDF52A56A62A6899F31e3311252fA57De7c05F861E7802EC2aCB";
pub const DEFAULT_LOOPBACK_REDIRECT_URI: &str = "http://127.0.0.1:43821/oauth/callback";
pub const OAUTH_TRANSACTION_TTL_MS: u64 = 10 * 60 * 1000; // 10 分钟单次有效

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PkceChallenge {
    pub state: String,
    pub code_challenge: String,
    pub authorize_url: String,
    pub redirect_uri: String,
    pub issuer: String,
    pub client_id: String,
}

#[derive(Debug, Clone)]
pub struct PendingOAuthTransaction {
    pub attempt_id: u64,
    pub expected_auth_generation: u64,
    pub expected_api_origin: String,
    pub state: String,
    pub code_verifier: String,
    pub issuer: String,
    pub client_id: String,
    pub redirect_uri: String,
    pub created_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthSession {
    pub principal: String,
    pub access_token: String,
    pub issuer: String,
    pub client_id: String,
    pub generation: u64,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn csprng_hex_nonce(byte_len: usize) -> Result<String, String> {
    let mut buf = vec![0u8; byte_len];
    getrandom::getrandom(&mut buf).map_err(|e| format!("系统 CSPRNG 熵获取失败: {e}"))?;
    Ok(hex::encode(buf))
}

pub fn validate_api_origin(origin: &str) -> Result<String, String> {
    let parsed = Url::parse(origin.trim()).map_err(|e| format!("无效的网关 URL: {e}"))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| "网关 URL 缺少主机名".to_string())?;
    let is_loopback = matches!(host, "127.0.0.1" | "localhost" | "::1" | "[::1]");
    match parsed.scheme() {
        "https" => {}
        "http" if is_loopback => {}
        _ => {
            return Err("非回环生产网关必须使用 HTTPS 传输协议".into());
        }
    }
    if parsed.query().is_some() || parsed.fragment().is_some() || !parsed.username().is_empty() {
        return Err("网关 Origin 不得携带查询串、锚点或内嵌凭据".into());
    }
    let clean = format!(
        "{}://{}{}",
        parsed.scheme(),
        host,
        parsed.port().map(|p| format!(":{p}")).unwrap_or_default()
    );
    Ok(clean)
}

impl PkceChallenge {
    /// 使用操作系统 CSPRNG (`getrandom`) 生成独立的 RFC 7636 32-byte `code_verifier` 与 24-byte `state`。
    /// 注意：向前端/UI 返回的 `PkceChallenge` 不暴露私密 `code_verifier`，仅保留在核心单次事务槽内。
    pub fn start_transaction(
        issuer: &str,
        client_id: &str,
        redirect_uri: &str,
    ) -> Result<(Self, PendingOAuthTransaction), String> {
        if client_id.trim().is_empty() || client_id.len() > 128 {
            return Err("无效的 OAuth client_id".into());
        }
        let parsed_redirect =
            Url::parse(redirect_uri).map_err(|e| format!("无效的 redirect_uri: {e}"))?;
        if parsed_redirect.query().is_some() || parsed_redirect.fragment().is_some() {
            return Err("redirect_uri 不得预置查询串或 fragment".into());
        }
        let clean_issuer = validate_api_origin(issuer)?;

        let mut verifier_bytes = [0u8; 32];
        let mut state_bytes = [0u8; 24];
        getrandom::getrandom(&mut verifier_bytes)
            .map_err(|e| format!("CSPRNG code_verifier 生成失败: {e}"))?;
        getrandom::getrandom(&mut state_bytes)
            .map_err(|e| format!("CSPRNG state 生成失败: {e}"))?;

        let code_verifier = URL_SAFE_NO_PAD.encode(verifier_bytes);
        let challenge_digest = Sha256::digest(code_verifier.as_bytes());
        let code_challenge = URL_SAFE_NO_PAD.encode(challenge_digest);
        let state = URL_SAFE_NO_PAD.encode(state_bytes);

        let mut auth_url = Url::parse(&format!("{clean_issuer}/oauth2/v1/authorize"))
            .map_err(|e| format!("无效的 NAccount authorize URL: {e}"))?;
        auth_url
            .query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", client_id)
            .append_pair("redirect_uri", redirect_uri)
            .append_pair("scope", "openid profile")
            .append_pair("state", &state)
            .append_pair("code_challenge", &code_challenge)
            .append_pair("code_challenge_method", "S256");

        let challenge = Self {
            state: state.clone(),
            code_challenge,
            authorize_url: auth_url.to_string(),
            redirect_uri: redirect_uri.to_string(),
            issuer: clean_issuer.clone(),
            client_id: client_id.to_string(),
        };
        let tx = PendingOAuthTransaction {
            attempt_id: 0,
            expected_auth_generation: 0,
            expected_api_origin: String::new(),
            state,
            code_verifier,
            issuer: clean_issuer,
            client_id: client_id.to_string(),
            redirect_uri: redirect_uri.to_string(),
            created_at_ms: now_ms(),
        };
        Ok((challenge, tx))
    }
}

/// 核验回调 URL 的精确 `scheme/host/path` 与单次 `state`，提取授权码 `code`（拒绝未绑定的裸 `token` 注入）。
pub fn verify_oauth_callback_url(
    callback_url: &str,
    pending: &PendingOAuthTransaction,
) -> Result<String, String> {
    if now_ms().saturating_sub(pending.created_at_ms) > OAUTH_TRANSACTION_TTL_MS {
        return Err("OAUTH_TRANSACTION_EXPIRED".into());
    }
    let cb = Url::parse(callback_url).map_err(|_| "INVALID_OAUTH_CALLBACK_URL".to_string())?;
    let expected =
        Url::parse(&pending.redirect_uri).map_err(|_| "INVALID_EXPECTED_REDIRECT".to_string())?;
    if cb.scheme() != expected.scheme()
        || cb.host_str() != expected.host_str()
        || cb.port() != expected.port()
        || cb.path() != expected.path()
    {
        return Err("OAUTH_REDIRECT_URI_MISMATCH".into());
    }
    if let Some((_, err_code)) = cb.query_pairs().find(|(k, _)| k == "error") {
        return Err(format!("OAUTH_PROVIDER_ERROR:{err_code}"));
    }
    let state = cb
        .query_pairs()
        .find(|(k, _)| k == "state")
        .map(|(_, v)| v.into_owned())
        .ok_or_else(|| "OAUTH_MISSING_STATE".to_string())?;
    if state != pending.state {
        return Err("OAUTH_STATE_MISMATCH".into());
    }
    let code = cb
        .query_pairs()
        .find(|(k, _)| k == "code")
        .map(|(_, v)| v.into_owned())
        .filter(|c| !c.trim().is_empty() && c.len() <= 512)
        .ok_or_else(|| "OAUTH_MISSING_AUTHORIZATION_CODE".to_string())?;
    Ok(code)
}

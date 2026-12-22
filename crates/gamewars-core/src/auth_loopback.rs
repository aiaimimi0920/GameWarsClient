//! RFC 8252 本地回环（`127.0.0.1`）单次 OAuth2 授权回调监听器与安全系统浏览器唤起。

use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, TcpListener};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};
use url::Url;

pub const DEFAULT_LOOPBACK_ADDR: &str = "127.0.0.1:43821";
const MAX_CALLBACK_REQUEST_BYTES: usize = 4096;

pub struct LoopbackOAuthListener {
    listener: TcpListener,
    port: u16,
    redirect_uri: String,
}

impl LoopbackOAuthListener {
    pub fn bind_default() -> Result<Self, String> {
        Self::bind(DEFAULT_LOOPBACK_ADDR)
    }

    pub fn bind(addr: &str) -> Result<Self, String> {
        let listener = TcpListener::bind(addr)
            .map_err(|e| format!("绑定本地 OAuth 回环端口失败 ({addr}): {e}"))?;
        let local = listener
            .local_addr()
            .map_err(|e| format!("读取本地回环地址失败: {e}"))?;
        if local.ip() != IpAddr::V4(Ipv4Addr::LOCALHOST) {
            return Err("OAuth 回环监听器仅允许绑定 127.0.0.1".into());
        }
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("设置回环套接字非阻塞模式失败: {e}"))?;
        let port = local.port();
        Ok(Self {
            listener,
            port,
            redirect_uri: format!("http://127.0.0.1:{port}/oauth/callback"),
        })
    }

    pub fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// 在 `timeout` 内等待浏览器重定向至 `/oauth/callback?...`，忽略浏览器空预连接或 `/favicon.ico` 探测，
    /// 收到首个匹配回调后立即返回完整回调 URL 并释放端口。
    pub fn wait_for_callback(self, timeout: Duration) -> Result<String, String> {
        let deadline = Instant::now() + timeout;
        loop {
            if Instant::now() >= deadline {
                return Err("OAUTH_LOOPBACK_TIMEOUT".into());
            }
            match self.listener.accept() {
                Ok((mut stream, peer)) => {
                    if peer.ip() != IpAddr::V4(Ipv4Addr::LOCALHOST) {
                        continue;
                    }
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));

                    let mut buf = Vec::with_capacity(1024);
                    let mut chunk = [0u8; 512];
                    loop {
                        match stream.read(&mut chunk) {
                            Ok(0) => break,
                            Ok(n) => {
                                buf.extend_from_slice(&chunk[..n]);
                                if buf.windows(4).any(|w| w == b"\r\n\r\n")
                                    || buf.len() >= MAX_CALLBACK_REQUEST_BYTES
                                {
                                    break;
                                }
                            }
                            Err(_) => break,
                        }
                    }
                    if buf.is_empty() {
                        continue;
                    }
                    if buf.len() >= MAX_CALLBACK_REQUEST_BYTES
                        && !buf.windows(4).any(|w| w == b"\r\n\r\n")
                    {
                        write_http_response(
                            &mut stream,
                            "413 Payload Too Large",
                            "Request too large",
                        );
                        continue;
                    }
                    let text = String::from_utf8_lossy(&buf);
                    let first_line = text.lines().next().unwrap_or("");
                    let mut parts = first_line.split_whitespace();
                    let method = parts.next().unwrap_or("");
                    let target = parts.next().unwrap_or("");
                    if method != "GET" {
                        write_http_response(&mut stream, "405 Method Not Allowed", "GET required");
                        continue;
                    }
                    let path_only = target.split('?').next().unwrap_or("");
                    if path_only != "/oauth/callback" {
                        write_http_response(&mut stream, "404 Not Found", "Not Found");
                        continue;
                    }
                    let has_error = target.contains("error=");
                    let html = if has_error {
                        callback_html(
                            "NAccount 授权未完成",
                            "检测到授权取消或错误回执，请关闭此标签页并返回 GameWars 客户端查看详情。",
                        )
                    } else {
                        callback_html(
                            "NAccount 授权已完成",
                            "身份核验正在完成，请直接返回 GameWars 客户端窗口继续体验。",
                        )
                    };
                    write_http_html(&mut stream, "200 OK", &html);
                    return Ok(format!("http://127.0.0.1:{}{target}", self.port));
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(25));
                }
                Err(e) => return Err(format!("OAuth 本地回调监听异常: {e}")),
            }
        }
    }
}

fn callback_html(heading: &str, detail: &str) -> String {
    format!(
        "<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\">\
<title>GameWars · NAccount 登录回执</title>\
<style>body{{margin:0;min-height:100vh;display:grid;place-items:center;background:#0a0b0e;color:#f3f5f8;font-family:system-ui,-apple-system,sans-serif}}\
main{{max-width:440px;padding:28px 32px;border-radius:16px;background:#13161d;border:1px solid #262b38;box-shadow:0 20px 50px rgba(0,0,0,.45)}}\
h1{{margin:0 0 10px;font-size:20px;color:#5eead4}}p{{margin:0;line-height:1.6;color:#9aa3b5;font-size:14px}}</style></head>\
<body><main><h1>{heading}</h1><p>{detail}</p></main></body></html>"
    )
}

fn write_http_html(stream: &mut std::net::TcpStream, status: &str, html: &str) {
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
        html.len()
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();
}

fn write_http_response(stream: &mut std::net::TcpStream, status: &str, text: &str) {
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
        text.len()
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();
}

pub fn validate_browser_authorize_url(authorize_url: &str) -> Result<Url, String> {
    if authorize_url
        .chars()
        .any(|c| c.is_control() || matches!(c, '"' | '\'' | ' '))
    {
        return Err("授权 URL 包含非法控制字符或引号".into());
    }
    let parsed = Url::parse(authorize_url).map_err(|e| format!("无效的授权 URL: {e}"))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| "授权 URL 缺少主机名".to_string())?;
    let is_loopback = matches!(host, "127.0.0.1" | "localhost");
    match parsed.scheme() {
        "https" => Ok(parsed),
        "http" if is_loopback => Ok(parsed),
        _ => Err("仅允许在系统浏览器中打开 HTTPS（或本地回环）授权地址".into()),
    }
}

/// 安全唤起操作系统默认浏览器访问已校验的 OAuth2 `authorize_url`（禁止通过 shell 拼接字符串）。
pub fn open_system_browser(authorize_url: &str) -> Result<(), String> {
    let url = validate_browser_authorize_url(authorize_url)?;
    #[cfg(target_os = "windows")]
    {
        Command::new("rundll32.exe")
            .args(["url.dll,FileProtocolHandler", url.as_str()])
            .spawn()
            .map_err(|e| format!("唤起 Windows 默认浏览器失败: {e}"))?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg(url.as_str())
            .spawn()
            .map_err(|e| format!("唤起 macOS 默认浏览器失败: {e}"))?;
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Command::new("xdg-open")
            .arg(url.as_str())
            .spawn()
            .map_err(|e| format!("唤起 Linux 默认浏览器失败: {e}"))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{validate_browser_authorize_url, LoopbackOAuthListener};
    use crate::auth::{verify_oauth_callback_url, PkceChallenge};
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn loopback_listener_ignores_favicon_and_captures_pkce_callback() {
        let listener = LoopbackOAuthListener::bind("127.0.0.1:0").unwrap();
        let port = listener.port();
        let redirect_uri = listener.redirect_uri().to_string();
        let (pkce, tx) = PkceChallenge::start_transaction(
            "https://auth.aiaimimi.com",
            "gamewars-cli-test",
            &redirect_uri,
        )
        .unwrap();
        let state = pkce.state.clone();

        let client_thread = thread::spawn(move || {
            // 1. 模拟浏览器空预连接与 /favicon.ico 探测
            let _preconnect = TcpStream::connect(("127.0.0.1", port)).unwrap();
            let mut fav = TcpStream::connect(("127.0.0.1", port)).unwrap();
            fav.write_all(b"GET /favicon.ico HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
                .unwrap();
            let mut fav_resp = String::new();
            let _ = fav.read_to_string(&mut fav_resp);
            assert!(fav_resp.starts_with("HTTP/1.1 404"));

            // 2. 发起真实 OAuth2 授权码回调
            let mut cb = TcpStream::connect(("127.0.0.1", port)).unwrap();
            let req = format!(
                "GET /oauth/callback?code=loopback_code_777&state={state} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"
            );
            cb.write_all(req.as_bytes()).unwrap();
            let mut cb_resp = String::new();
            cb.read_to_string(&mut cb_resp).unwrap();
            assert!(cb_resp.starts_with("HTTP/1.1 200 OK"));
            assert!(cb_resp.contains("Cache-Control: no-store"));
        });

        let callback_url = listener
            .wait_for_callback(Duration::from_secs(5))
            .expect("captured callback");
        client_thread.join().unwrap();

        let code = verify_oauth_callback_url(&callback_url, &tx).unwrap();
        assert_eq!(code, "loopback_code_777");
    }

    #[test]
    fn browser_url_validator_rejects_unsafe_schemes_and_quotes() {
        assert!(validate_browser_authorize_url(
            "https://auth.aiaimimi.com/oauth2/v1/authorize?client_id=abc&state=xyz"
        )
        .is_ok());
        assert!(validate_browser_authorize_url("javascript:alert(1)").is_err());
        assert!(validate_browser_authorize_url("file:///C:/Windows/System32/calc.exe").is_err());
        assert!(validate_browser_authorize_url("http://evil.example.com/oauth").is_err());
        assert!(validate_browser_authorize_url("https://auth.aiaimimi.com/\"evil").is_err());
    }
}

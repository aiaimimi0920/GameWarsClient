//! `gamewars-game` 自定义异步流式协议处理器：
//! - 仅放行 `GET` / `HEAD` / `OPTIONS`（其余返回 `405`），且仅授权当前已装载且未撤销的 `publicationId`（其余 `403`）；
//! - `HEAD` 走元数据零载荷路径；越界 Range 精确返回 `416` + `Content-Range: bytes */N`；已下架返回 `410`；
//! - HTML 游戏文档附带专用严格 `Content-Security-Policy`，与主壳 `tauri.localhost` 彻底隔离。

use gamewars_core::engine::{EngineError, GameWarsEngine};
use gamewars_core::manifest::{is_safe_relative_path, is_valid_object_id};
use percent_encoding::percent_decode_str;

const GAME_HTML_CSP: &str = "default-src 'none'; script-src 'self' http://gamewars-game.localhost gamewars-game:; style-src 'self' 'unsafe-inline' http://gamewars-game.localhost gamewars-game:; img-src 'self' data: blob: http://gamewars-game.localhost gamewars-game:; media-src 'self' blob: http://gamewars-game.localhost gamewars-game:; connect-src 'self' http://gamewars-game.localhost gamewars-game:; font-src 'self' data: http://gamewars-game.localhost gamewars-game:; base-uri 'none'; form-action 'none'; frame-ancestors tauri: http://tauri.localhost https://tauri.localhost";

pub fn parse_gamewars_game_uri(uri: &http::Uri) -> Option<(String, String)> {
    let host = uri.host().unwrap_or("");
    let raw_path = percent_decode_str(uri.path()).decode_utf8().ok()?;
    let trimmed = raw_path.trim_start_matches('/');

    let (pub_id, rel_path) =
        if !host.is_empty() && host != "localhost" && host != "gamewars-game.localhost" {
            if trimmed.is_empty() {
                return None;
            }
            (host.to_string(), trimmed.to_string())
        } else {
            let (p, r) = trimmed.split_once('/')?;
            (p.to_string(), r.to_string())
        };

    if !is_valid_object_id(&pub_id) || !is_safe_relative_path(&rel_path) {
        return None;
    }
    Some((pub_id, rel_path))
}

fn json_error_response(
    status: u16,
    code: &str,
    extra_range: Option<String>,
    is_head: bool,
) -> http::Response<Vec<u8>> {
    let body = format!("{{\"error\":\"{code}\"}}").into_bytes();
    let mut builder = http::Response::builder()
        .status(status)
        .header("Content-Type", "application/json; charset=utf-8")
        .header("Content-Length", body.len().to_string())
        .header("X-Content-Type-Options", "nosniff")
        .header("Cache-Control", "no-store")
        .header("Access-Control-Allow-Origin", "*");
    if let Some(cr) = extra_range {
        builder = builder.header("Content-Range", cr);
    }
    builder
        .body(if is_head { Vec::new() } else { body })
        .unwrap()
}

pub fn build_vfs_http_response(
    engine: &GameWarsEngine,
    request: http::Request<Vec<u8>>,
) -> http::Response<Vec<u8>> {
    if request.method() == http::Method::OPTIONS {
        return http::Response::builder()
            .status(204)
            .header("Access-Control-Allow-Origin", "*")
            .header("Access-Control-Allow-Methods", "GET, HEAD, OPTIONS")
            .header("Access-Control-Allow-Headers", "Range, If-None-Match")
            .body(Vec::new())
            .unwrap();
    }

    let is_head = request.method() == http::Method::HEAD;
    if request.method() != http::Method::GET && !is_head {
        return http::Response::builder()
            .status(405)
            .header("Allow", "GET, HEAD, OPTIONS")
            .header("Content-Type", "application/json; charset=utf-8")
            .body(b"{\"error\":\"METHOD_NOT_ALLOWED\"}".to_vec())
            .unwrap();
    }

    let Some((pub_id, rel_path)) = parse_gamewars_game_uri(request.uri()) else {
        return json_error_response(400, "INVALID_GAMEWARS_GAME_URI", None, is_head);
    };

    let range_hdr = request
        .headers()
        .get(http::header::RANGE)
        .and_then(|h| h.to_str().ok());
    let inm_hdr = request
        .headers()
        .get(http::header::IF_NONE_MATCH)
        .and_then(|h| h.to_str().ok())
        .filter(|s| !s.is_empty() && s.len() <= 512);

    // 单次授权 + 条件协商 + 读盘/回源：匹配 ETag 零磁盘读取返回 304，未匹配直接返回内容，消除双重锁与重复 stat。
    match engine.vfs_resolve_authorized(&pub_id, &rel_path, range_hdr, is_head, inm_hdr) {
        Ok(res) if res.status == 304 => http::Response::builder()
            .status(304)
            .header("ETag", &res.etag)
            .header("Accept-Ranges", "bytes")
            .header("Cache-Control", "private, no-cache")
            .header(
                "X-GameWars-Vfs-Cache",
                if res.from_disk_cache {
                    "HIT"
                } else {
                    "MANIFEST"
                },
            )
            .header("Access-Control-Allow-Origin", "*")
            .body(Vec::new())
            .unwrap(),
        Ok(res) => {
            let advertised_len = if is_head {
                if res.status == 206 {
                    res.content_range
                        .as_deref()
                        .and_then(|cr| cr.strip_prefix("bytes "))
                        .and_then(|s| s.split('/').next())
                        .and_then(|span| span.split_once('-'))
                        .and_then(|(a, b)| {
                            let start: u64 = a.parse().ok()?;
                            let end: u64 = b.parse().ok()?;
                            Some(end.saturating_sub(start) + 1)
                        })
                        .unwrap_or(res.total_size)
                } else {
                    res.total_size
                }
            } else {
                res.body.len() as u64
            };

            let mut builder = http::Response::builder()
                .status(res.status)
                .header("Content-Type", &res.content_type)
                .header("Content-Length", advertised_len.to_string())
                .header("Accept-Ranges", "bytes")
                .header("ETag", &res.etag)
                .header(
                    "X-GameWars-Vfs-Cache",
                    if res.from_disk_cache { "HIT" } else { "MISS" },
                )
                .header("X-Content-Type-Options", "nosniff")
                .header("Access-Control-Allow-Origin", "*")
                .header("Cross-Origin-Resource-Policy", "cross-origin");

            if let Some(cr) = res.content_range {
                builder = builder.header("Content-Range", cr);
            }
            if res.content_type.starts_with("text/html") {
                builder = builder
                    .header("Content-Security-Policy", GAME_HTML_CSP)
                    .header("Referrer-Policy", "no-referrer")
                    .header(
                        "Permissions-Policy",
                        "camera=(), microphone=(), geolocation=()",
                    );
            }
            builder
                .body(if is_head { Vec::new() } else { res.body })
                .unwrap()
        }
        Err(EngineError::RangeNotSatisfiable { total_size }) => json_error_response(
            416,
            "RANGE_NOT_SATISFIABLE",
            Some(format!("bytes */{total_size}")),
            is_head,
        ),
        Err(EngineError::UnauthorizedPublication(_)) => {
            json_error_response(403, "UNAUTHORIZED_PUBLICATION", None, is_head)
        }
        Err(EngineError::PublicationRevoked(_)) => {
            json_error_response(410, "PUBLICATION_REVOKED", None, is_head)
        }
        Err(EngineError::InvalidInput(_)) => {
            json_error_response(400, "INVALID_ASSET_PATH", None, is_head)
        }
        Err(EngineError::NotFound(_)) => {
            json_error_response(404, "GAME_ASSET_NOT_FOUND", None, is_head)
        }
        Err(_) => json_error_response(502, "UPSTREAM_FETCH_FAILED", None, is_head),
    }
}

#[cfg(test)]
mod tests {
    use super::{build_vfs_http_response, parse_gamewars_game_uri};
    use gamewars_core::engine::GameWarsEngine;
    use std::path::Path;
    use tempfile::tempdir;

    #[test]
    fn parses_valid_uris_rejects_traversal_and_enforces_405_416_head_and_csp() {
        let win_uri: http::Uri = "http://gamewars-game.localhost/local-sky-blade/slices/boss.json"
            .parse()
            .unwrap();
        assert_eq!(
            parse_gamewars_game_uri(&win_uri),
            Some(("local-sky-blade".into(), "slices/boss.json".into()))
        );
        let bad_uri: http::Uri = "http://gamewars-game.localhost/..%2Fescape/index.html"
            .parse()
            .unwrap();
        assert_eq!(parse_gamewars_game_uri(&bad_uri), None);

        let tmp = tempdir().unwrap();
        let engine = GameWarsEngine::new(tmp.path(), 64 * 1024 * 1024, "pc", None).unwrap();
        let sample = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("samples")
            .join("neon-drift-circuit");
        let item = engine.import_local_sample_dir(&sample).unwrap();

        // POST 必须返回 405
        let post_req = http::Request::builder()
            .method(http::Method::POST)
            .uri(format!(
                "http://gamewars-game.localhost/{}/index.html",
                item.publication_id
            ))
            .body(Vec::new())
            .unwrap();
        assert_eq!(build_vfs_http_response(&engine, post_req).status(), 405);

        // HTML GET 必须携带专用 CSP，HEAD 必须零 body 且保留真实 Content-Length，越界 Range 返回 416
        let get_req = http::Request::builder()
            .method(http::Method::GET)
            .uri(format!(
                "http://gamewars-game.localhost/{}/index.html",
                item.publication_id
            ))
            .body(Vec::new())
            .unwrap();
        let get_res = build_vfs_http_response(&engine, get_req);
        assert_eq!(get_res.status(), 200);
        assert!(get_res.headers().contains_key("content-security-policy"));
        let full_len = get_res.body().len();
        let etag = get_res
            .headers()
            .get("etag")
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();

        // 携带匹配 If-None-Match 时零载荷返回 304 Not Modified；过期 ETag 单次返回完整 200；未知发布返回 403
        let inm_req = http::Request::builder()
            .method(http::Method::GET)
            .uri(format!(
                "http://gamewars-game.localhost/{}/index.html",
                item.publication_id
            ))
            .header("If-None-Match", &etag)
            .body(Vec::new())
            .unwrap();
        let inm_res = build_vfs_http_response(&engine, inm_req);
        assert_eq!(inm_res.status(), 304);
        assert!(inm_res.body().is_empty());

        let stale_inm_req = http::Request::builder()
            .method(http::Method::GET)
            .uri(format!(
                "http://gamewars-game.localhost/{}/index.html",
                item.publication_id
            ))
            .header("If-None-Match", "\"stale-etag\"")
            .body(Vec::new())
            .unwrap();
        let stale_inm_res = build_vfs_http_response(&engine, stale_inm_req);
        assert_eq!(stale_inm_res.status(), 200);
        assert_eq!(stale_inm_res.body().len(), full_len);

        let unauth_req = http::Request::builder()
            .method(http::Method::GET)
            .uri("http://gamewars-game.localhost/unknown-pub-id/index.html")
            .body(Vec::new())
            .unwrap();
        assert_eq!(build_vfs_http_response(&engine, unauth_req).status(), 403);

        let head_req = http::Request::builder()
            .method(http::Method::HEAD)
            .uri(format!(
                "http://gamewars-game.localhost/{}/index.html",
                item.publication_id
            ))
            .body(Vec::new())
            .unwrap();
        let head_res = build_vfs_http_response(&engine, head_req);
        assert_eq!(head_res.status(), 200);
        assert!(head_res.body().is_empty());
        assert_eq!(
            head_res
                .headers()
                .get("content-length")
                .unwrap()
                .to_str()
                .unwrap(),
            full_len.to_string()
        );

        let r416_req = http::Request::builder()
            .method(http::Method::GET)
            .uri(format!(
                "http://gamewars-game.localhost/{}/index.html",
                item.publication_id
            ))
            .header("Range", "bytes=9999999-")
            .body(Vec::new())
            .unwrap();
        let r416_res = build_vfs_http_response(&engine, r416_req);
        assert_eq!(r416_res.status(), 416);
        assert!(r416_res
            .headers()
            .get("content-range")
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("bytes */"));

        // 已下架撤销的版本必须精确返回 410 Gone（区别于未知版本的 403），且错误 HEAD 响应必须无 body
        engine.evict_unlisted_publication(&item.publication_id);
        let revoked_head = http::Request::builder()
            .method(http::Method::HEAD)
            .uri(format!(
                "http://gamewars-game.localhost/{}/index.html",
                item.publication_id
            ))
            .body(Vec::new())
            .unwrap();
        let revoked_res = build_vfs_http_response(&engine, revoked_head);
        assert_eq!(revoked_res.status(), 410);
        assert!(revoked_res.body().is_empty());
        assert_ne!(
            revoked_res
                .headers()
                .get("content-length")
                .unwrap()
                .to_str()
                .unwrap(),
            "0"
        );
    }
}

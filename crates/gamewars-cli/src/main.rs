mod session;

use gamewars_core::auth::{
    verify_oauth_callback_url, PkceChallenge, DEFAULT_GAMEWARS_ORIGIN, DEFAULT_NACCOUNT_ISSUER,
    DEFAULT_NATIVE_CLIENT_ID,
};
use gamewars_core::auth_loopback::{open_system_browser, LoopbackOAuthListener};
use gamewars_core::cloud::GameWarsCloudClient;
use gamewars_core::manifest::pack_game_directory;
use session::{clear_session, resolve_api_and_token, save_session, CliSessionRecord};
use std::env;
use std::path::PathBuf;
use std::process;
use std::time::Duration;

fn arg_val(args: &[String], flag: &str) -> Option<String> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|idx| args.get(idx + 1))
        .cloned()
}

fn print_usage_and_exit() -> ! {
    eprintln!(
        "Usage:
  gamewars-cli verify   --source <game_dir>
  gamewars-cli pack     --source <game_dir> --out <bundle_out_dir>
  gamewars-cli login    [--api <origin>] [--issuer <issuer>] [--client-id <id>]
  gamewars-cli whoami   [--api <origin>]
  gamewars-cli logout
  gamewars-cli games    [--api <origin>]
  gamewars-cli versions --game-id <uuid> [--api <origin>]
  gamewars-cli upload   --source <game_dir> --label <v1.0.0> [--game-id <uuid> --game-rev <n>] [--api <origin>]
  gamewars-cli publish  --version-id <uuid> --rev <n> [--api <origin>]
  gamewars-cli unlist   --publication-id <uuid> --rev <n> [--api <origin>]"
    );
    process::exit(1);
}

fn client_or_exit(api: &str) -> GameWarsCloudClient {
    match GameWarsCloudClient::try_new(api) {
        Ok(c) => c,
        Err(err) => {
            eprintln!("INVALID_API_ORIGIN: {err}");
            process::exit(2);
        }
    }
}

fn fail(code: &str, err: impl std::fmt::Display) -> ! {
    eprintln!("{code}: {err}");
    process::exit(2);
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let Some(cmd) = args.first().map(|s| s.as_str()) else {
        print_usage_and_exit();
    };

    match cmd {
        "verify" => {
            let Some(src) = arg_val(&args, "--source") else {
                print_usage_and_exit();
            };
            match pack_game_directory(&PathBuf::from(src), None) {
                Ok((bundle, _)) => {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "ok": true,
                            "slug": bundle.manifest.slug,
                            "title": bundle.manifest.title,
                            "totalBytes": bundle.total_bytes,
                            "uniqueBlobCount": bundle.unique_blob_count,
                            "sliceSummaries": bundle.slice_summaries,
                        }))
                        .unwrap()
                    );
                }
                Err(err) => fail("VERIFY_FAILED", err),
            }
        }
        "pack" => {
            let (Some(src), Some(out)) = (arg_val(&args, "--source"), arg_val(&args, "--out"))
            else {
                print_usage_and_exit();
            };
            let out_path = PathBuf::from(&out);
            match pack_game_directory(&PathBuf::from(src), Some(&out_path)) {
                Ok((bundle, _)) => {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "ok": true,
                            "slug": bundle.manifest.slug,
                            "totalBytes": bundle.total_bytes,
                            "uniqueBlobCount": bundle.unique_blob_count,
                            "sliceSummaries": bundle.slice_summaries,
                            "outDir": out_path,
                        }))
                        .unwrap()
                    );
                }
                Err(err) => fail("PACK_FAILED", err),
            }
        }
        "login" => {
            let api = arg_val(&args, "--api").unwrap_or_else(|| DEFAULT_GAMEWARS_ORIGIN.into());
            let issuer =
                arg_val(&args, "--issuer").unwrap_or_else(|| DEFAULT_NACCOUNT_ISSUER.into());
            let client_id =
                arg_val(&args, "--client-id").unwrap_or_else(|| DEFAULT_NATIVE_CLIENT_ID.into());
            let client = client_or_exit(&api);
            let listener = LoopbackOAuthListener::bind_default()
                .unwrap_or_else(|e| fail("LOGIN_BIND_FAILED", e));
            let (pkce, tx) =
                PkceChallenge::start_transaction(&issuer, &client_id, listener.redirect_uri())
                    .unwrap_or_else(|e| fail("LOGIN_PKCE_FAILED", e));
            eprintln!("正在打开系统浏览器完成 NAccount 登录授权（127.0.0.1:43821）…");
            if let Err(err) = open_system_browser(&pkce.authorize_url) {
                eprintln!(
                    "无法自动打开浏览器 ({err})，请手动在浏览器访问：\n{}",
                    pkce.authorize_url
                );
            }
            let cb_url = listener
                .wait_for_callback(Duration::from_secs(180))
                .unwrap_or_else(|e| fail("LOGIN_CALLBACK_FAILED", e));
            let code = verify_oauth_callback_url(&cb_url, &tx)
                .unwrap_or_else(|e| fail("LOGIN_VERIFY_FAILED", e));
            let access_token = client
                .exchange_oauth_code(&tx, &code)
                .unwrap_or_else(|e| fail("LOGIN_EXCHANGE_FAILED", e));
            let principal = client
                .verify_identity(&access_token)
                .unwrap_or_else(|e| fail("LOGIN_IDENTITY_FAILED", e));
            let path = save_session(&CliSessionRecord {
                api_origin: client.origin().to_string(),
                issuer: tx.issuer,
                client_id: tx.client_id,
                principal: principal.clone(),
                access_token,
            })
            .unwrap_or_else(|e| fail("LOGIN_SAVE_FAILED", e));
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "ok": true,
                    "apiOrigin": client.origin(),
                    "principal": principal,
                    "sessionSaved": path,
                }))
                .unwrap()
            );
        }
        "whoami" => {
            let (api, token) =
                resolve_api_and_token(arg_val(&args, "--api"), arg_val(&args, "--token"))
                    .unwrap_or_else(|e| fail("AUTH_REQUIRED", e));
            let client = client_or_exit(&api);
            let principal = client
                .verify_identity(&token)
                .unwrap_or_else(|e| fail("WHOAMI_FAILED", e));
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "ok": true,
                    "apiOrigin": client.origin(),
                    "principal": principal,
                }))
                .unwrap()
            );
        }
        "logout" => {
            let removed = clear_session().unwrap_or_else(|e| fail("LOGOUT_FAILED", e));
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "ok": true,
                    "sessionCleared": removed,
                }))
                .unwrap()
            );
        }
        "games" => {
            let (api, token) =
                resolve_api_and_token(arg_val(&args, "--api"), arg_val(&args, "--token"))
                    .unwrap_or_else(|e| fail("AUTH_REQUIRED", e));
            let client = client_or_exit(&api);
            let items = client
                .list_my_games(&token)
                .unwrap_or_else(|e| fail("LIST_GAMES_FAILED", e));
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({ "items": items })).unwrap()
            );
        }
        "versions" => {
            let Some(game_id) = arg_val(&args, "--game-id") else {
                print_usage_and_exit();
            };
            let (api, token) =
                resolve_api_and_token(arg_val(&args, "--api"), arg_val(&args, "--token"))
                    .unwrap_or_else(|e| fail("AUTH_REQUIRED", e));
            let client = client_or_exit(&api);
            let items = client
                .list_game_versions(&token, &game_id)
                .unwrap_or_else(|e| fail("LIST_VERSIONS_FAILED", e));
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({ "items": items })).unwrap()
            );
        }
        "upload" => {
            let (Some(label), Some(src)) = (arg_val(&args, "--label"), arg_val(&args, "--source"))
            else {
                print_usage_and_exit();
            };
            let (api, token) =
                resolve_api_and_token(arg_val(&args, "--api"), arg_val(&args, "--token"))
                    .unwrap_or_else(|e| fail("AUTH_REQUIRED", e));
            let client = client_or_exit(&api);
            let src_path = PathBuf::from(src);
            let res = if let Some(game_id) = arg_val(&args, "--game-id") {
                let rev: u64 = arg_val(&args, "--game-rev")
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(1);
                client.upload_and_submit_version(&token, &game_id, rev, &label, &src_path)
            } else {
                client.auto_upload_and_submit_dir(&token, &label, &src_path)
            };
            match res {
                Ok(receipt) => println!("{}", serde_json::to_string_pretty(&receipt).unwrap()),
                Err(err) => fail("UPLOAD_FAILED", err),
            }
        }
        "publish" => {
            let (Some(ver_id), Some(rev)) = (
                arg_val(&args, "--version-id"),
                arg_val(&args, "--rev").and_then(|s| s.parse::<u64>().ok()),
            ) else {
                print_usage_and_exit();
            };
            let (api, token) =
                resolve_api_and_token(arg_val(&args, "--api"), arg_val(&args, "--token"))
                    .unwrap_or_else(|e| fail("AUTH_REQUIRED", e));
            let client = client_or_exit(&api);
            let out = client
                .publish_version(&token, &ver_id, rev)
                .unwrap_or_else(|e| fail("PUBLISH_FAILED", e));
            println!("{}", serde_json::to_string_pretty(&out).unwrap());
        }
        "unlist" => {
            let (Some(pub_id), Some(rev)) = (
                arg_val(&args, "--publication-id"),
                arg_val(&args, "--rev").and_then(|s| s.parse::<u64>().ok()),
            ) else {
                print_usage_and_exit();
            };
            let (api, token) =
                resolve_api_and_token(arg_val(&args, "--api"), arg_val(&args, "--token"))
                    .unwrap_or_else(|e| fail("AUTH_REQUIRED", e));
            let client = client_or_exit(&api);
            let out = client
                .unlist_publication(&token, &pub_id, rev)
                .unwrap_or_else(|e| fail("UNLIST_FAILED", e));
            println!("{}", serde_json::to_string_pretty(&out).unwrap());
        }
        _ => print_usage_and_exit(),
    }
}

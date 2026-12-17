use std::env;
use std::path::PathBuf;
use std::process;
use gamewars_core::cloud::GameWarsCloudClient;
use gamewars_core::manifest::pack_game_directory;

fn arg_val(args: &[String], flag: &str) -> Option<String> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|idx| args.get(idx + 1))
        .cloned()
}

fn print_usage_and_exit() -> ! {
    eprintln!(
        "Usage:
  gamewars-cli verify --source <game_dir>
  gamewars-cli pack   --source <game_dir> --out <bundle_out_dir>
  gamewars-cli upload --api <origin> --token <bearer_jwt> --game-id <uuid> --game-rev <n> --label <v1.0.0> --source <game_dir>"
    );
    process::exit(1);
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
                Err(err) => {
                    eprintln!("VERIFY_FAILED: {err}");
                    process::exit(2);
                }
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
                Err(err) => {
                    eprintln!("PACK_FAILED: {err}");
                    process::exit(2);
                }
            }
        }
        "upload" => {
            let (Some(api), Some(token), Some(game_id), Some(label), Some(src)) = (
                arg_val(&args, "--api"),
                arg_val(&args, "--token"),
                arg_val(&args, "--game-id"),
                arg_val(&args, "--label"),
                arg_val(&args, "--source"),
            ) else {
                print_usage_and_exit();
            };
            let rev: u64 = arg_val(&args, "--game-rev")
                .and_then(|s| s.parse().ok())
                .unwrap_or(1);
            let client = match GameWarsCloudClient::try_new(&api) {
                Ok(c) => c,
                Err(err) => {
                    eprintln!("INVALID_API_ORIGIN: {err}");
                    process::exit(2);
                }
            };
            match client.upload_and_submit_version(&token, &game_id, rev, &label, &PathBuf::from(src)) {
                Ok(receipt) => {
                    println!("{}", serde_json::to_string_pretty(&receipt).unwrap());
                }
                Err(err) => {
                    eprintln!("UPLOAD_FAILED: {err}");
                    process::exit(2);
                }
            }
        }
        _ => print_usage_and_exit(),
    }
}

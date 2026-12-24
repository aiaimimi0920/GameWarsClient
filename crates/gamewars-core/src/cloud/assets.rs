use super::{CloudError, GameWarsCloudClient};
use crate::manifest::{is_safe_relative_path, is_valid_object_id, MAX_SINGLE_FILE_BYTES};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};

const READ_BUFFER_BYTES: usize = 64 * 1024;
const CHECK_INTERVAL: u64 = 16 * 1024;

impl GameWarsCloudClient {
    /// 64 KiB 固定栈缓冲流式下载并单遍计算 SHA-256 直写目标流：峰值堆内存 O(1)，避免在移动端为 32 MiB 分块分配巨型堆缓冲。
    pub fn fetch_published_file_to_writer<W: Write>(
        &self,
        publication_id: &str,
        rel_path: &str,
        writer: &mut W,
    ) -> Result<(String, u64, Option<String>), CloudError> {
        self.fetch_asset_checked(publication_id, rel_path, writer, || Ok(()))
    }

    fn open_asset(
        &self,
        publication_id: &str,
        rel_path: &str,
    ) -> Result<ureq::Response, CloudError> {
        if !is_valid_object_id(publication_id) || !is_safe_relative_path(rel_path) {
            return Err(CloudError::InvalidEndpoint(format!(
                "{publication_id}/{rel_path}"
            )));
        }
        let mut segs = vec!["v1", "games", "play", publication_id];
        for part in rel_path.split('/') {
            segs.push(part);
        }
        let url = self.build_url(segs)?;

        match self.agent.get(url.as_str()).call() {
            Ok(r) => Ok(r),
            Err(ureq::Error::Status(status, r)) => {
                let body = r.into_string().unwrap_or_default();
                let parsed = Self::parse_api_error(status, &body);
                if status == 404 && !matches!(parsed, CloudError::PublicationRevoked(_)) {
                    return Err(CloudError::AssetNotFound(format!(
                        "{publication_id}/{rel_path}"
                    )));
                }
                Err(parsed)
            }
            Err(ureq::Error::Transport(t)) => Err(CloudError::Transport(t.to_string())),
        }
    }

    pub(crate) fn fetch_asset_checked<W: Write, E: From<CloudError>>(
        &self,
        publication_id: &str,
        rel_path: &str,
        writer: &mut W,
        mut check: impl FnMut() -> Result<(), E>,
    ) -> Result<(String, u64, Option<String>), E> {
        let resp = self.open_asset(publication_id, rel_path)?;
        let content_length = resp
            .header("Content-Length")
            .and_then(|v| v.parse::<u64>().ok());
        if let Some(cl) = content_length {
            if cl == 0 || cl > MAX_SINGLE_FILE_BYTES {
                return Err(CloudError::AssetSizeOutOfBounds { size: cl }.into());
            }
        }
        let upstream_sha = resp
            .header("X-GameWars-Content-Sha256")
            .map(|s| s.trim().to_ascii_lowercase());

        let mut reader = resp.into_reader().take(MAX_SINGLE_FILE_BYTES + 1);
        let mut buf = [0u8; READ_BUFFER_BYTES];
        let mut digest = Sha256::new();
        let mut total = 0u64;
        // 弱网小包累计 16 KiB 即复核；不切碎快链路的 64 KiB 读取。只剩短尾时正常校验收尾。
        let mut next_check = if content_length.is_some() {
            0
        } else {
            CHECK_INTERVAL
        };
        loop {
            if total >= next_check {
                if content_length.is_some_and(|len| len.saturating_sub(total) <= CHECK_INTERVAL) {
                    next_check = u64::MAX;
                } else {
                    check()?;
                    next_check = total + CHECK_INTERVAL;
                }
            }
            let n = reader
                .read(&mut buf)
                .map_err(|e| CloudError::Transport(e.to_string()))?;
            if n == 0 {
                break;
            }
            total = total.saturating_add(n as u64);
            if total > MAX_SINGLE_FILE_BYTES {
                return Err(CloudError::AssetSizeOutOfBounds { size: total }.into());
            }
            digest.update(&buf[..n]);
            writer
                .write_all(&buf[..n])
                .map_err(|e| CloudError::Transport(e.to_string()))?;
        }
        if total == 0 {
            return Err(CloudError::AssetSizeOutOfBounds { size: 0 }.into());
        }
        if let Some(cl) = content_length {
            if total != cl {
                return Err(CloudError::Transport(format!(
                    "truncated_body: expected {cl}, got {total}"
                ))
                .into());
            }
        }
        Ok((hex::encode(digest.finalize()), total, upstream_sha))
    }

    /// 按段构建安全回源地址，读取前核验 `Content-Length` 且流式读取设 `32 MiB + 1` 硬上限，越界立即拒绝而非截断。
    pub fn fetch_published_file(
        &self,
        publication_id: &str,
        rel_path: &str,
    ) -> Result<(Vec<u8>, Option<String>), CloudError> {
        let mut bytes = Vec::new();
        let (_, _, upstream_sha) =
            self.fetch_published_file_to_writer(publication_id, rel_path, &mut bytes)?;
        Ok((bytes, upstream_sha))
    }
}

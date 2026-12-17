use super::{GameWarsCloudClient, CloudError};
use crate::manifest::{is_safe_relative_path, is_valid_object_id, MAX_SINGLE_FILE_BYTES};
use std::io::Read;

impl GameWarsCloudClient {
    /// 按段构建安全回源地址，读取前核验 `Content-Length` 且流式读取设 `32 MiB + 1` 硬上限，越界立即拒绝而非截断。
    pub fn fetch_published_file(
        &self,
        publication_id: &str,
        rel_path: &str,
    ) -> Result<(Vec<u8>, Option<String>), CloudError> {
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

        let resp = match self.agent.get(url.as_str()).call() {
            Ok(r) => r,
            Err(ureq::Error::Status(status, r)) => {
                let body = r.into_string().unwrap_or_default();
                let parsed = Self::parse_api_error(status, &body);
                if status == 404 && !matches!(parsed, CloudError::PublicationRevoked(_)) {
                    return Err(CloudError::AssetNotFound(format!(
                        "{publication_id}/{rel_path}"
                    )));
                }
                return Err(parsed);
            }
            Err(ureq::Error::Transport(t)) => return Err(CloudError::Transport(t.to_string())),
        };

        let content_length = resp
            .header("Content-Length")
            .and_then(|v| v.parse::<u64>().ok());
        if let Some(cl) = content_length {
            if cl == 0 || cl > MAX_SINGLE_FILE_BYTES {
                return Err(CloudError::AssetSizeOutOfBounds { size: cl });
            }
        }
        let upstream_sha = resp
            .header("X-GameWars-Content-Sha256")
            .map(|s| s.trim().to_ascii_lowercase());

        let mut bytes = Vec::with_capacity(content_length.unwrap_or(0) as usize);
        resp.into_reader()
            .take(MAX_SINGLE_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| CloudError::Transport(e.to_string()))?;
        if bytes.is_empty() || (bytes.len() as u64) > MAX_SINGLE_FILE_BYTES {
            return Err(CloudError::AssetSizeOutOfBounds {
                size: bytes.len() as u64,
            });
        }
        Ok((bytes, upstream_sha))
    }
}

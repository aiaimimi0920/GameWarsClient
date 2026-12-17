//! GameWars 社交命令只访问 GameWarsServer 的固定路由，账号令牌不离开引擎。

use crate::{cloud::CloudError, engine::GameWarsEngine};
use serde::Deserialize;
use serde_json::{json, Value};
use std::io::Read;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SocialKind {
    Like,
    Bookmark,
    Follow,
}

impl SocialKind {
    fn path(self) -> &'static str {
        match self {
            Self::Like => "like",
            Self::Bookmark => "bookmark",
            Self::Follow => "follow",
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
pub enum SocialRequest {
    Status {
        publication: String,
    },
    Set {
        publication: String,
        kind: SocialKind,
        enabled: bool,
    },
    Creator {
        id: String,
        after: Option<String>,
    },
    Library {
        kind: SocialKind,
        after: Option<String>,
    },
    OwnCreator,
    UpdateCreator {
        #[serde(rename = "displayName")]
        display_name: String,
        bio: String,
    },
}

fn invalid_id() -> CloudError {
    CloudError::InvalidEndpoint("invalid_social_identifier".into())
}

fn publication_id(id: &str) -> Result<&str, CloudError> {
    if id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
    {
        Ok(id)
    } else {
        Err(invalid_id())
    }
}

impl GameWarsEngine {
    pub fn request_social(
        &self,
        expected_generation: u64,
        command: SocialRequest,
    ) -> Result<Value, CloudError> {
        let (client, generation, bearer) = {
            let ctrl = self.control.lock();
            if ctrl.auth_generation != expected_generation {
                return Err(CloudError::IdentityRequired);
            }
            (
                ctrl.api_client.clone(),
                ctrl.auth_generation,
                ctrl.session.as_ref().map(|s| s.access_token.clone()),
            )
        };
        let mut after = None;
        let mut kind_query = None;
        let mut payload = None;
        let (path, private) = match &command {
            SocialRequest::Status { publication } => {
                let id = publication_id(publication)?;
                if bearer.is_some() {
                    (vec!["v1", "me", "games", id, "social"], true)
                } else {
                    (vec!["v1", "games", "feed", id, "social"], false)
                }
            }
            SocialRequest::Set {
                publication,
                kind,
                enabled,
            } => {
                payload = Some(json!({ "enabled": enabled }));
                (
                    vec![
                        "v1",
                        "me",
                        "games",
                        publication_id(publication)?,
                        "social",
                        kind.path(),
                    ],
                    true,
                )
            }
            SocialRequest::Creator { id, after: cursor } => {
                if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(invalid_id());
                }
                after = cursor.as_deref();
                (vec!["v1", "games", "creators", id.as_str()], false)
            }
            SocialRequest::Library {
                kind,
                after: cursor,
            } => {
                after = cursor.as_deref();
                kind_query = Some(kind.path());
                (vec!["v1", "me", "game-social"], true)
            }
            SocialRequest::OwnCreator => (vec!["v1", "me", "game-creator"], true),
            SocialRequest::UpdateCreator { display_name, bio } => {
                if display_name.encode_utf16().count() > 48 || bio.encode_utf16().count() > 200 {
                    return Err(CloudError::InvalidJson("INVALID_CREATOR_PROFILE".into()));
                }
                payload = Some(json!({ "displayName": display_name, "bio": bio }));
                (vec!["v1", "me", "game-creator"], true)
            }
        };
        let mut url = client.build_url(path)?;
        if let Some(cursor) = after {
            url.query_pairs_mut()
                .append_pair("after", publication_id(cursor)?);
        }
        if let Some(kind) = kind_query {
            url.query_pairs_mut().append_pair("kind", kind);
        }
        let mut request = if payload.is_some() {
            client.agent.put(url.as_str())
        } else {
            client.agent.get(url.as_str())
        };
        if private {
            let token = bearer.as_deref().ok_or(CloudError::IdentityRequired)?;
            request = request.set("Authorization", &format!("Bearer {token}"));
        }
        let response = match payload {
            Some(body) => request
                .set("Content-Type", "application/json")
                .send_string(&body.to_string()),
            None => request.call(),
        };
        if self.control.lock().auth_generation != generation {
            return Err(CloudError::IdentityRequired);
        }
        let (status, response) = match response {
            Ok(response) => (response.status(), response),
            Err(ureq::Error::Status(status, response)) => (status, response),
            Err(ureq::Error::Transport(error)) => {
                return Err(CloudError::Transport(error.to_string()))
            }
        };
        const MAX_RESPONSE: u64 = 256 * 1024;
        let mut body = String::new();
        response
            .into_reader()
            .take(MAX_RESPONSE + 1)
            .read_to_string(&mut body)
            .map_err(|e| CloudError::Transport(e.to_string()))?;
        if self.control.lock().auth_generation != generation {
            return Err(CloudError::IdentityRequired);
        }
        if body.len() as u64 > MAX_RESPONSE {
            return Err(CloudError::InvalidJson("social_response_too_large".into()));
        }
        if !(200..300).contains(&status) {
            return Err(crate::cloud::GameWarsCloudClient::parse_api_error(
                status, &body,
            ));
        }
        serde_json::from_str(&body).map_err(|e| CloudError::InvalidJson(e.to_string()))
    }
}

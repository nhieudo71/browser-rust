use serde::Deserialize;
use serde_json::json;
use url::Url;

use crate::SyncError;

const DEFAULT_API_BASE: &str = "https://www.googleapis.com";
const MULTIPART_BOUNDARY: &str = "browserrust_drive_sync_boundary_9f4e2a1c";

/// Client for Google Drive `appDataFolder` encrypted sync blobs.
#[derive(Debug, Clone)]
pub struct DriveSyncClient {
    client: reqwest::Client,
    api_base_url: String,
}

impl Default for DriveSyncClient {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Deserialize)]
struct DriveFileListResponse {
    #[serde(default)]
    files: Vec<DriveFileEntry>,
}

#[derive(Debug, Deserialize)]
struct DriveFileEntry {
    id: String,
    #[serde(rename = "modifiedTime", default)]
    #[allow(dead_code)]
    modified_time: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DriveFileIdResponse {
    id: String,
}

impl DriveSyncClient {
    pub fn new() -> Self {
        Self {
            client: reqwest::Client::new(),
            api_base_url: DEFAULT_API_BASE.to_string(),
        }
    }

    pub fn with_client(client: reqwest::Client) -> Self {
        Self {
            client,
            api_base_url: DEFAULT_API_BASE.to_string(),
        }
    }

    /// Override API base URL (useful for local mock servers in tests).
    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.api_base_url = base_url.into().trim_end_matches('/').to_string();
        self
    }

    /// Locate a sync file by exact `filename` inside the hidden `appDataFolder` space.
    pub async fn find_sync_file(
        &self,
        access_token: &str,
        filename: &str,
    ) -> Result<Option<String>, SyncError> {
        let escaped = filename.replace('\\', "\\\\").replace('\'', "\\'");
        let query = format!("name='{escaped}' and trashed=false");

        let mut url = Url::parse(&format!("{}/drive/v3/files", self.api_base_url))?;
        url.query_pairs_mut()
            .append_pair("spaces", "appDataFolder")
            .append_pair("q", &query)
            .append_pair("fields", "files(id,modifiedTime)");

        let resp = self
            .client
            .get(url)
            .bearer_auth(access_token)
            .send()
            .await?;

        let status = resp.status();
        if !status.is_success() {
            let message = resp.text().await.unwrap_or_default();
            return Err(SyncError::Api {
                status: status.as_u16(),
                message,
            });
        }

        let list = resp.json::<DriveFileListResponse>().await?;
        Ok(list.files.into_iter().next().map(|f| f.id))
    }

    /// Download raw bytes of a file in Google Drive by `file_id`.
    pub async fn download_file(
        &self,
        access_token: &str,
        file_id: &str,
    ) -> Result<Vec<u8>, SyncError> {
        validate_file_id(file_id)?;

        let mut url = Url::parse(&format!("{}/drive/v3/files/{file_id}", self.api_base_url))?;
        url.query_pairs_mut().append_pair("alt", "media");

        let resp = self
            .client
            .get(url)
            .bearer_auth(access_token)
            .send()
            .await?;

        let status = resp.status();
        if !status.is_success() {
            let message = resp.text().await.unwrap_or_default();
            return Err(SyncError::Api {
                status: status.as_u16(),
                message,
            });
        }

        Ok(resp.bytes().await?.to_vec())
    }

    /// Create a new file in `appDataFolder` (when `file_id` is `None`) using multipart/related
    /// upload, or update an existing file in place (when `file_id` is `Some(id)`) using media
    /// upload (`PATCH /upload/drive/v3/files/{id}?uploadType=media`).
    pub async fn upload_or_update_file(
        &self,
        access_token: &str,
        file_id: Option<&str>,
        filename: &str,
        bytes: &[u8],
    ) -> Result<String, SyncError> {
        match file_id {
            Some(id) => {
                validate_file_id(id)?;
                let mut url = Url::parse(&format!(
                    "{}/upload/drive/v3/files/{id}",
                    self.api_base_url
                ))?;
                url.query_pairs_mut().append_pair("uploadType", "media");

                let resp = self
                    .client
                    .patch(url)
                    .bearer_auth(access_token)
                    .header("Content-Type", "application/octet-stream")
                    .body(bytes.to_vec())
                    .send()
                    .await?;

                let status = resp.status();
                if !status.is_success() {
                    let message = resp.text().await.unwrap_or_default();
                    return Err(SyncError::Api {
                        status: status.as_u16(),
                        message,
                    });
                }

                let parsed = resp.json::<DriveFileIdResponse>().await?;
                Ok(parsed.id)
            }
            None => {
                let mut url = Url::parse(&format!("{}/upload/drive/v3/files", self.api_base_url))?;
                url.query_pairs_mut().append_pair("uploadType", "multipart");

                let metadata = json!({
                    "name": filename,
                    "parents": ["appDataFolder"],
                })
                .to_string();

                let body = build_multipart_related_body(MULTIPART_BOUNDARY, &metadata, bytes);

                let resp = self
                    .client
                    .post(url)
                    .bearer_auth(access_token)
                    .header(
                        "Content-Type",
                        format!("multipart/related; boundary={MULTIPART_BOUNDARY}"),
                    )
                    .body(body)
                    .send()
                    .await?;

                let status = resp.status();
                if !status.is_success() {
                    let message = resp.text().await.unwrap_or_default();
                    return Err(SyncError::Api {
                        status: status.as_u16(),
                        message,
                    });
                }

                let parsed = resp.json::<DriveFileIdResponse>().await?;
                Ok(parsed.id)
            }
        }
    }
}

fn validate_file_id(file_id: &str) -> Result<(), SyncError> {
    if file_id.is_empty()
        || file_id.contains('/')
        || file_id.contains('\\')
        || file_id.contains("..")
        || file_id.contains('?')
        || file_id.contains('#')
    {
        return Err(SyncError::InvalidUrl(format!(
            "invalid Google Drive file_id: {file_id}"
        )));
    }
    Ok(())
}

fn build_multipart_related_body(boundary: &str, metadata_json: &str, content: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(metadata_json.len() + content.len() + 256);
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(b"Content-Type: application/json; charset=UTF-8\r\n\r\n");
    body.extend_from_slice(metadata_json.as_bytes());
    body.extend_from_slice(format!("\r\n--{boundary}\r\n").as_bytes());
    body.extend_from_slice(b"Content-Type: application/octet-stream\r\n\r\n");
    body.extend_from_slice(content);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multipart_body_contains_metadata_and_payload() {
        let metadata = r#"{"name":"sync.bin","parents":["appDataFolder"]}"#;
        let payload = b"\x01\x02\x03encrypted";
        let body = build_multipart_related_body("b123", metadata, payload);
        let as_str = String::from_utf8_lossy(&body);
        assert!(as_str.contains("--b123\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n"));
        assert!(as_str.contains(metadata));
        assert!(as_str.contains("--b123\r\nContent-Type: application/octet-stream\r\n\r\n"));
        assert!(as_str.ends_with("--b123--\r\n"));
    }

    #[test]
    fn validate_file_id_rejects_traversal() {
        assert!(validate_file_id("abc123_DEF-456").is_ok());
        assert!(validate_file_id("").is_err());
        assert!(validate_file_id("../secret").is_err());
        assert!(validate_file_id("foo/bar").is_err());
    }
}

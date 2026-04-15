use anyhow::{anyhow, Context, Result};
use bytes::Bytes;
use serde::Deserialize;
use tracing::info;

/// Microsoft Graph API OneDrive Business client.
///
/// Authentication uses the OAuth2 client-credentials flow (app-only), which
/// is the right choice for an unattended bot running in a container.
///
/// Required env vars:
///   AZURE_TENANT_ID     – your Azure AD tenant ID
///   AZURE_CLIENT_ID     – app registration client ID
///   AZURE_CLIENT_SECRET – app registration client secret
///   ONEDRIVE_DRIVE_ID   – the drive ID of the target OneDrive Business drive
///                         Find it via Graph Explorer:
///                         GET /users/{user}/drive  → copy the "id" field
///   ONEDRIVE_ROOT_PATH  – root folder inside the drive where files land
///                         (e.g. /Expenses  — leading slash required)
pub struct OneDriveClient {
    http: reqwest::Client,
    tenant_id: String,
    client_id: String,
    client_secret: String,
    drive_id: String,
    root_path: String,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
}

#[derive(Deserialize)]
struct UploadResponse {
    #[serde(rename = "webUrl")]
    web_url: Option<String>,
}

impl OneDriveClient {
    /// Build a client from environment variables.
    pub fn from_env() -> Result<Self> {
        let tenant_id = std::env::var("AZURE_TENANT_ID")
            .context("AZURE_TENANT_ID not set")?;
        let client_id = std::env::var("AZURE_CLIENT_ID")
            .context("AZURE_CLIENT_ID not set")?;
        let client_secret = std::env::var("AZURE_CLIENT_SECRET")
            .context("AZURE_CLIENT_SECRET not set")?;
        let drive_id = std::env::var("ONEDRIVE_DRIVE_ID")
            .context("ONEDRIVE_DRIVE_ID not set")?;
        let root_path = std::env::var("ONEDRIVE_ROOT_PATH")
            .unwrap_or_else(|_| "/Expenses".to_string());

        Ok(Self {
            http: reqwest::Client::new(),
            tenant_id,
            client_id,
            client_secret,
            drive_id,
            root_path,
        })
    }

    /// Fetch a short-lived OAuth2 access token via client credentials.
    async fn access_token(&self) -> Result<String> {
        let url = format!(
            "https://login.microsoftonline.com/{}/oauth2/v2.0/token",
            self.tenant_id
        );

        let resp: TokenResponse = self
            .http
            .post(&url)
            .form(&[
                ("grant_type", "client_credentials"),
                ("client_id", &self.client_id),
                ("client_secret", &self.client_secret),
                ("scope", "https://graph.microsoft.com/.default"),
            ])
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;

        Ok(resp.access_token)
    }

    /// Upload `data` to `<root_path>/<folder_path>/<file_name>` on OneDrive.
    ///
    /// Returns the `webUrl` of the uploaded item.
    pub async fn upload(
        &self,
        data: Bytes,
        folder_path: &str, // e.g. "2026/04"
        file_name: &str,   // e.g. "receipt.pdf"
    ) -> Result<String> {
        let token = self.access_token().await?;

        // Microsoft Graph: PUT to upload small files (≤4 MB) in one request.
        // For larger files use a resumable upload session.
        if data.len() <= 4 * 1024 * 1024 {
            self.upload_simple(&token, data, folder_path, file_name).await
        } else {
            self.upload_session(&token, data, folder_path, file_name).await
        }
    }

    /// Simple single-request upload (files up to 4 MB).
    async fn upload_simple(
        &self,
        token: &str,
        data: Bytes,
        folder_path: &str,
        file_name: &str,
    ) -> Result<String> {
        // Graph path: /drives/{driveId}/root:{remote_path}:/content
        let remote_path = self.remote_path(folder_path, file_name);
        let url = format!(
            "https://graph.microsoft.com/v1.0/drives/{}/root:{}:/content",
            self.drive_id, remote_path
        );

        info!(
            drive_id = %self.drive_id,
            remote_path = %remote_path,
            "Uploading file to OneDrive (simple)"
        );

        let resp: UploadResponse = self
            .http
            .put(&url)
            .bearer_auth(token)
            .header("Content-Type", "application/octet-stream")
            .body(data)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;

        resp.web_url
            .ok_or_else(|| anyhow!("OneDrive did not return a webUrl"))
    }

    /// Resumable upload session for files larger than 4 MB.
    async fn upload_session(
        &self,
        token: &str,
        data: Bytes,
        folder_path: &str,
        file_name: &str,
    ) -> Result<String> {
        #[derive(Deserialize)]
        struct SessionResponse {
            #[serde(rename = "uploadUrl")]
            upload_url: String,
        }

        let remote_path = self.remote_path(folder_path, file_name);
        let session_url = format!(
            "https://graph.microsoft.com/v1.0/drives/{}/root:{}:/createUploadSession",
            self.drive_id, remote_path
        );

        info!(
            drive_id = %self.drive_id,
            remote_path = %remote_path,
            size_bytes = data.len(),
            "Creating upload session for large file"
        );

        let session: SessionResponse = self
            .http
            .post(&session_url)
            .bearer_auth(token)
            .json(&serde_json::json!({
                "item": {
                    "@microsoft.graph.conflictBehavior": "replace"
                }
            }))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;

        let total = data.len();
        let resp: UploadResponse = self
            .http
            .put(&session.upload_url)
            .header("Content-Length", total.to_string())
            .header("Content-Range", format!("bytes 0-{}/{}", total - 1, total))
            .body(data)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;

        resp.web_url
            .ok_or_else(|| anyhow!("OneDrive did not return a webUrl after session upload"))
    }

    /// Build the remote path: `/Expenses/2026/04/receipt.pdf`
    fn remote_path(&self, folder_path: &str, file_name: &str) -> String {
        format!(
            "{}/{}/{}",
            self.root_path.trim_end_matches('/'),
            folder_path.trim_matches('/'),
            file_name
        )
    }
}

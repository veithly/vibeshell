use serde::{Deserialize, Serialize};

/// Response for file content read
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SftpFileContent {
    /// File content (plain text or base64 encoded for binary)
    pub content: String,
    /// Whether the content is base64 encoded
    pub is_binary: bool,
    /// File size in bytes
    pub size: u64,
    /// Whether the content was truncated due to size limit
    pub truncated: bool,
    /// MIME type hint based on extension
    pub mime_type: String,
}

/// SFTP entry returned to the frontend
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SftpEntry {
    pub name: String,
    pub path: String,
    pub is_directory: bool,
    pub size: u64,
    pub modified_at: i64,
    pub permissions: String,
}

pub mod pdf;
pub mod queue;
pub mod wia;

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ScannerError {
    #[error("No scanner detected on this Windows PC.")]
    NoScannerFound,
    #[error("Scanner error: {0}")]
    Device(String),
    #[error("Invalid image data: {0}")]
    InvalidImage(String),
    #[error("PDF build error: {0}")]
    Pdf(String),
    #[error("Queue storage error: {0}")]
    Queue(String),
    #[error("Direct scanning is only supported on Windows.")]
    UnsupportedPlatform,
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Serialization error: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScannerInfo {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub manufacturer: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanOptions {
    pub device_id: Option<String>,
    #[serde(default = "default_dpi")]
    pub dpi: u32,
    /// One of: "color", "gray", "bw"
    #[serde(default = "default_color_mode")]
    pub color_mode: String,
    #[serde(default)]
    pub feeder: bool,
    #[serde(default = "default_max_pages")]
    pub max_pages: u32,
}

fn default_dpi() -> u32 {
    200
}

fn default_color_mode() -> String {
    "color".to_string()
}

fn default_max_pages() -> u32 {
    50
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            device_id: None,
            dpi: default_dpi(),
            color_mode: default_color_mode(),
            feeder: false,
            max_pages: default_max_pages(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScannedPage {
    pub mime_type: String,
    pub base64: String,
    pub width: u32,
    pub height: u32,
}

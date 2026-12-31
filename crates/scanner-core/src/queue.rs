use std::fs;
use std::path::{Path, PathBuf};

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::ScannerError;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OfflineQueueItem {
    pub id: String,
    pub title: String,
    pub filename: String,
    pub page_count: u32,
    pub size_bytes: usize,
    pub created_at: DateTime<Utc>,
}

pub struct OfflineQueue {
    dir: PathBuf,
}

impl OfflineQueue {
    pub fn new(dir: impl Into<PathBuf>) -> Result<Self, ScannerError> {
        let dir = dir.into();
        fs::create_dir_all(&dir)?;
        Ok(Self { dir })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn index_path(&self) -> PathBuf {
        self.dir.join("queue.json")
    }

    fn load_index(&self) -> Result<Vec<OfflineQueueItem>, ScannerError> {
        let p = self.index_path();
        if !p.exists() {
            return Ok(Vec::new());
        }
        let raw = fs::read_to_string(&p)?;
        let items: Vec<OfflineQueueItem> = serde_json::from_str(&raw)?;
        Ok(items)
    }

    fn save_index(&self, items: &[OfflineQueueItem]) -> Result<(), ScannerError> {
        let tmp = self.dir.join("queue.json.tmp");
        let json = serde_json::to_string_pretty(items)?;
        fs::write(&tmp, json)?;
        fs::rename(&tmp, self.index_path())?;
        Ok(())
    }

    pub fn list(&self) -> Result<Vec<OfflineQueueItem>, ScannerError> {
        let mut items = self.load_index()?;
        // Prune orphaned entries whose PDF file was removed externally
        items.retain(|it| self.dir.join(&it.filename).exists());
        Ok(items)
    }

    pub fn enqueue_pdf(
        &self,
        title: &str,
        page_count: u32,
        pdf_bytes: &[u8],
    ) -> Result<OfflineQueueItem, ScannerError> {
        if pdf_bytes.is_empty() {
            return Err(ScannerError::Queue("Cannot queue an empty PDF".to_string()));
        }
        let id = Uuid::new_v4().to_string();
        let filename = format!("scan-{id}.pdf");
        let file_path = self.dir.join(&filename);
        let tmp_path = self.dir.join(format!("{filename}.tmp"));
        fs::write(&tmp_path, pdf_bytes)?;
        fs::rename(&tmp_path, &file_path)?;

        let clean_title = if title.trim().is_empty() {
            format!("Scan {}", Utc::now().format("%Y-%m-%d %H:%M"))
        } else {
            title.trim().chars().take(120).collect()
        };

        let item = OfflineQueueItem {
            id,
            title: clean_title,
            filename,
            page_count,
            size_bytes: pdf_bytes.len(),
            created_at: Utc::now(),
        };

        let mut items = self.load_index()?;
        items.insert(0, item.clone());
        self.save_index(&items)?;
        Ok(item)
    }

    pub fn read_pdf_base64(&self, id: &str) -> Result<(OfflineQueueItem, String), ScannerError> {
        let items = self.load_index()?;
        let item = items
            .into_iter()
            .find(|it| it.id == id)
            .ok_or_else(|| ScannerError::Queue(format!("Queued scan '{id}' not found")))?;
        let bytes = fs::read(self.dir.join(&item.filename))?;
        Ok((item, BASE64.encode(bytes)))
    }

    pub fn remove(&self, id: &str) -> Result<(), ScannerError> {
        let mut items = self.load_index()?;
        if let Some(pos) = items.iter().position(|it| it.id == id) {
            let item = items.remove(pos);
            let file_path = self.dir.join(&item.filename);
            if file_path.exists() {
                let _ = fs::remove_file(file_path);
            }
            self.save_index(&items)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enqueue_list_read_remove_cycle() {
        let dir = std::env::temp_dir().join(format!("hlc-queue-test-{}", Uuid::new_v4()));
        let q = OfflineQueue::new(&dir).unwrap();
        assert!(q.list().unwrap().is_empty());

        let item = q.enqueue_pdf("Test Scan", 2, b"%PDF-1.4 dummy").unwrap();
        let listed = q.list().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, item.id);
        assert_eq!(listed[0].page_count, 2);

        let (found, b64) = q.read_pdf_base64(&item.id).unwrap();
        assert_eq!(found.title, "Test Scan");
        assert_eq!(BASE64.decode(b64).unwrap(), b"%PDF-1.4 dummy");

        q.remove(&item.id).unwrap();
        assert!(q.list().unwrap().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }
}

use serde::Deserialize;
use serde_json::json;

use crate::session::Session;

const PAGE_SIZE: usize = 8;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    entries: Vec<Entry>,
    leaf_id: Option<String>,
    next_before_seq: Option<u64>,
}

#[derive(Deserialize)]
struct Entry {
    id: String,
    seq: u64,
    kind: String,
    preview: Option<String>,
}

pub(crate) struct Tree {
    page: Page,
    cursors: Vec<Option<u64>>,
}

impl Tree {
    pub async fn open(session: &Session) -> Result<Self, String> {
        let page = Self::load(session, None).await?;
        if page.entries.is_empty() {
            return Err("The session tree has no entries".into());
        }
        Ok(Self {
            page,
            cursors: vec![None],
        })
    }

    async fn load(session: &Session, cursor: Option<u64>) -> Result<Page, String> {
        let value = session
            .command(json!({"type":"get_session_tree","limit":PAGE_SIZE,"beforeSeq":cursor}))
            .await?;
        let page: Page = serde_json::from_value(value).map_err(|error| error.to_string())?;
        if page.entries.len() > PAGE_SIZE
            || page.next_before_seq.is_some_and(|next| {
                page.entries.last().is_none_or(|entry| entry.seq != next)
                    || cursor.is_some_and(|before| next >= before)
            })
        {
            return Err("Invalid session tree page or cursor".into());
        }
        Ok(page)
    }

    pub async fn older(&mut self, session: &Session) -> Result<(), String> {
        if let Some(cursor) = self.page.next_before_seq {
            self.page = Self::load(session, Some(cursor)).await?;
            self.cursors.push(Some(cursor));
        }
        Ok(())
    }

    pub async fn newer(&mut self, session: &Session) -> Result<(), String> {
        if self.cursors.len() > 1 {
            let cursor = self.cursors[self.cursors.len() - 2];
            self.page = Self::load(session, cursor).await?;
            self.cursors.pop();
        }
        Ok(())
    }

    pub fn entry(&self, index: usize) -> Option<&str> {
        self.page.entries.get(index).map(|entry| entry.id.as_str())
    }

    pub fn text(&self) -> String {
        let mut lines = vec![format!("Session tree · page {}", self.cursors.len())];
        for (index, entry) in self.page.entries.iter().enumerate() {
            let current = if self.page.leaf_id.as_ref() == Some(&entry.id) {
                " (current)"
            } else {
                ""
            };
            let preview = entry.preview.as_deref().unwrap_or_default();
            let id: String = entry.id.chars().take(12).collect();
            lines.push(format!(
                "{}. {} #{} {id}{current} {preview}",
                index + 1,
                entry.kind,
                entry.seq
            ));
        }
        lines.push("Enter a row number · n older · p newer · Esc closes".into());
        lines.join("\n")
    }
}

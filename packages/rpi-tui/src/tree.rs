use serde::Deserialize;
use serde_json::json;

use crate::options_picker::{self, clean, PickerView};
use crate::session::Session;
use rpi_tui::SelectItem;
use std::sync::Arc;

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
    pub view: Arc<PickerView>,
    query: String,
    page: Page,
    cursors: Vec<Option<u64>>,
}

impl Tree {
    pub async fn open(session: &Session) -> Result<Self, String> {
        let page = Self::load(session, None, "").await?;
        if page.entries.is_empty() {
            return Err("The current session has no entries to navigate.".into());
        }
        Ok(Self {
            view: selector(&page, ""),
            query: String::new(),
            page,
            cursors: vec![None],
        })
    }

    pub async fn filter(&mut self, session: &Session, query: &str) -> Result<(), String> {
        let query = query.trim().to_lowercase();
        self.page = Self::load(session, None, &query).await?;
        self.view = selector(&self.page, &query);
        self.query = query;
        self.cursors = vec![None];
        Ok(())
    }

    async fn load(session: &Session, mut cursor: Option<u64>, query: &str) -> Result<Page, String> {
        // Scan in bounded batches. The continuation also works when none of
        // the inspected rows matched this filter.
        let query = query.to_lowercase();
        let query = query.as_str();
        let mut rows = Vec::new();
        for batch in 1..=8 {
            let mut page = Self::read_page(session, cursor).await?;
            let next = page.next_before_seq;
            for (index, entry) in page.entries.drain(..).enumerate() {
                let matches = query.is_empty()
                    || entry.kind.to_lowercase().contains(query)
                    || entry.id.to_lowercase().contains(query)
                    || entry.seq.to_string().contains(query)
                    || entry
                        .preview
                        .as_deref()
                        .unwrap_or_default()
                        .to_lowercase()
                        .contains(query);
                if matches {
                    let seq = entry.seq;
                    rows.push(entry);
                    if rows.len() == PAGE_SIZE {
                        return Ok(Page {
                            entries: rows,
                            leaf_id: page.leaf_id,
                            next_before_seq: (index + 1 < PAGE_SIZE || next.is_some())
                                .then_some(seq),
                        });
                    }
                }
            }
            if next.is_none() || batch == 8 {
                return Ok(Page {
                    entries: rows,
                    leaf_id: page.leaf_id,
                    next_before_seq: next,
                });
            }
            cursor = next;
        }
        unreachable!("last batch returns its continuation")
    }

    async fn read_page(session: &Session, cursor: Option<u64>) -> Result<Page, String> {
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
            self.page = Self::load(session, Some(cursor), &self.query).await?;
            self.view = selector(&self.page, &self.query);
            self.cursors.push(Some(cursor));
        }
        Ok(())
    }

    pub async fn newer(&mut self, session: &Session) -> Result<(), String> {
        if self.cursors.len() > 1 {
            let cursor = self.cursors[self.cursors.len() - 2];
            self.page = Self::load(session, cursor, &self.query).await?;
            self.view = selector(&self.page, &self.query);
            self.cursors.pop();
        }
        Ok(())
    }

    pub fn selected(&self) -> Option<&str> {
        Some(&self.page.entries.get(self.view.index()?)?.id)
    }

    pub async fn turn(&mut self, session: &Session, older: bool) -> Result<(), String> {
        let query = self.view.query();
        if query != self.query {
            return self.filter(session, &query).await;
        }
        if older {
            self.older(session).await
        } else {
            self.newer(session).await
        }
    }
}

fn selector(page: &Page, query: &str) -> Arc<PickerView> {
    let current = page
        .entries
        .iter()
        .position(|e| Some(&e.id) == page.leaf_id.as_ref());
    let items = page
        .entries
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let id = e.id.chars().take(12).collect::<String>();
            let preview = e.preview.as_deref().unwrap_or_default();
            let label = format!(
                "{} #{}{}",
                e.kind,
                e.seq,
                if Some(i) == current { " (current)" } else { "" }
            );
            let description = if preview.is_empty() {
                id
            } else {
                format!("{id} — {preview}")
            };
            SelectItem::new(&i.to_string(), &clean(&label))
                .with_description(&clean(&description))
                .with_search_text(&clean(&format!("{} {} {} {preview}", e.kind, e.seq, e.id)))
        })
        .collect();
    options_picker::page(
        "Session tree",
        "Type to filter by entry type, sequence, or id",
        items,
        query,
        current.unwrap_or_default(),
    )
}

use serde::Deserialize;
use serde_json::json;

use crate::options_picker::{self, clean, PickerView};
use crate::session::Session;
use rpi_tui::SelectItem;
use std::sync::Arc;

const PAGE_SIZE: usize = 8;

#[derive(Clone, Copy)]
pub(crate) enum Group {
    Files,
    Skills,
    Templates,
}

impl Group {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "files" => Some(Self::Files),
            "skills" => Some(Self::Skills),
            "templates" => Some(Self::Templates),
            _ => None,
        }
    }

    fn wire(self) -> &'static str {
        match self {
            Self::Files => "files",
            Self::Skills => "skills",
            Self::Templates => "templates",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Files => "Context files",
            Self::Skills => "Loaded skills",
            Self::Templates => "Prompt templates",
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    items: Vec<Item>,
    total: usize,
    revision: String,
    next_offset: Option<usize>,
}

#[derive(Deserialize)]
struct Item {
    name: String,
    description: Option<String>,
}

pub(crate) struct ResourceBrowser {
    pub view: Arc<PickerView>,
    browse: Option<Browse>,
}

struct Browse {
    group: Group,
    query: String,
    cursors: Vec<usize>,
    page: Page,
}

impl ResourceBrowser {
    pub async fn open(session: &Session, group: Group) -> Result<Self, String> {
        let page = Self::read(session, group, "", 0, None).await?;
        Ok(Self {
            view: selector(group, &page, ""),
            browse: Some(Browse {
                group,
                query: String::new(),
                cursors: vec![0],
                page,
            }),
        })
    }

    async fn read(
        session: &Session,
        group: Group,
        query: &str,
        offset: usize,
        revision: Option<&str>,
    ) -> Result<Page, String> {
        let reply = session
            .command(json!({"type":"get_context_inventory","group":group.wire(),
            "query":query,"offset":offset,"revision":revision,"limit":PAGE_SIZE}))
            .await?;
        let page: Page = serde_json::from_value(reply).map_err(|error| error.to_string())?;
        if page.items.len() > PAGE_SIZE
            || page.revision.is_empty()
            || page
                .next_offset
                .is_some_and(|next| next <= offset || next > page.total)
        {
            return Err("Invalid native resource page".into());
        }
        Ok(page)
    }

    // Use the same loaded registry to validate an explicit command before
    // sending it as a prompt. Never guess an arbitrary filesystem path.
    pub async fn contains(session: &Session, group: Group, name: &str) -> Result<bool, String> {
        let reply = session
            .command(json!({"type":"get_context_inventory","group":group.wire(),
            "name":name,"limit":1}))
            .await?;
        if reply["promptSyntax"] != "resource-v1" {
            return Err("This RPC host cannot invoke loaded resources".into());
        }
        Ok(reply["items"][0]["name"].as_str() == Some(name))
    }

    pub async fn skills(session: &Session) -> Result<Vec<String>, String> {
        let mut lines = vec!["🧩 Skills available in this session:".to_owned()];
        let mut page = Self::read(session, Group::Skills, "", 0, None).await?;
        if page.total == 0 {
            lines.push("  (none discovered — create .rpi/skills/ or ~/.rpi/agent/skills/)".into());
            return Ok(lines);
        }
        for batch in 0..5 {
            for item in &page.items {
                let description: String = item
                    .description
                    .as_deref()
                    .unwrap_or_default()
                    .chars()
                    .take(72)
                    .collect();
                lines.push(format!("  • {} — {description}", item.name));
            }
            let Some(next) = page.next_offset else { break };
            if batch == 4 {
                lines.push("  … /context skills".into());
                break;
            }
            page = Self::read(session, Group::Skills, "", next, Some(&page.revision)).await?;
        }
        lines.push("  Invoke with: /skill:<name> [instructions]".into());
        lines.push("  Compatibility: /skills <name> [instructions]".into());
        Ok(lines)
    }

    pub async fn overview(session: &Session) -> Result<Self, String> {
        let mut lines = vec!["📂 Discovered resources for this session:".to_owned()];
        for (group, label, empty) in [
            (Group::Files, "Context", "(no context files loaded)"),
            (
                Group::Skills,
                "Skills",
                "(none discovered — create .rpi/skills/ or ~/.rpi/agent/skills/)",
            ),
            (
                Group::Templates,
                "Prompt templates",
                "(none — create .rpi/prompts/ or ~/.rpi/agent/prompts/)",
            ),
        ] {
            let mut page = Self::read(session, group, "", 0, None).await?;
            if page.total == 0 {
                lines.push(format!("  {label}: {empty}"));
                continue;
            }
            lines.push(format!("  {label} ({}):", page.total));
            for batch in 0..5 {
                for item in &page.items {
                    let desc = item
                        .description
                        .as_deref()
                        .unwrap_or("(no description)")
                        .chars()
                        .take(72)
                        .collect::<String>();
                    lines.push(match group {
                        Group::Files => format!("    • {}", item.name),
                        Group::Skills => format!("    • {} — {desc}", item.name),
                        Group::Templates => format!("    • /{} — {desc}", item.name),
                    })
                }
                let Some(next) = page.next_offset else { break };
                if batch == 4 {
                    lines.push(format!("    … /context {}", group.wire()));
                    break;
                }
                page = Self::read(session, group, "", next, Some(&page.revision)).await?;
            }
        }
        lines.push(
            "  Use --no-skills/-ns, --no-prompt-templates/-np, --no-context-files/-nc to suppress."
                .into(),
        );
        let items = lines
            .into_iter()
            .enumerate()
            .map(|(i, line)| {
                let line = clean(&line);
                SelectItem::new(&i.to_string(), &line).with_search_text(&line)
            })
            .collect();
        let list = Arc::new(rpi_tui::SelectList::new(items, 10));
        let view = Arc::new(PickerView::Search(Arc::new(
            rpi_tui::SearchableSelectList::new(
                Some("Context — loaded resources"),
                Some("Esc/Enter close · Type to filter · ↑/↓ browse · /usage for token totals"),
                list,
            ),
        )));
        Ok(Self { view, browse: None })
    }

    pub async fn turn(&mut self, session: &Session, older: bool) -> Result<(), String> {
        let Some(browse) = &mut self.browse else {
            return Ok(());
        };
        let query = self.view.query();
        if browse.query != query {
            browse.page = Self::read(session, browse.group, &query, 0, None).await?;
            browse.query = query;
            browse.cursors.truncate(1);
        } else if older {
            let Some(next) = browse.page.next_offset else {
                return Ok(());
            };
            browse.page = Self::read(
                session,
                browse.group,
                &query,
                next,
                Some(&browse.page.revision),
            )
            .await?;
            browse.cursors.push(next);
        } else if browse.cursors.len() > 1 {
            let offset = browse.cursors[browse.cursors.len() - 2];
            browse.page = Self::read(
                session,
                browse.group,
                &query,
                offset,
                Some(&browse.page.revision),
            )
            .await?;
            browse.cursors.pop();
        }
        self.view = selector(browse.group, &browse.page, &browse.query);
        Ok(())
    }

    pub fn selected(&self) -> Option<Option<String>> {
        let Some(browse) = &self.browse else {
            return Some(None);
        };
        let item = browse.page.items.get(self.view.index()?)?;
        Some(match browse.group {
            Group::Files => None,
            Group::Skills => Some(format!("/skills {} ", item.name)),
            Group::Templates => Some(format!("/template:{} ", item.name)),
        })
    }
}

fn selector(group: Group, page: &Page, query: &str) -> Arc<PickerView> {
    let items = page
        .items
        .iter()
        .enumerate()
        .map(|(i, item)| {
            let name = clean(&item.name);
            let description = clean(item.description.as_deref().unwrap_or_default());
            SelectItem::new(&i.to_string(), &name)
                .with_description(&description)
                .with_search_text(&format!("{name} {description}"))
        })
        .collect();
    options_picker::page(
        group.title(),
        "Type to filter · PgUp/PgDn browse pages · Esc closes",
        items,
        query,
        0,
    )
}

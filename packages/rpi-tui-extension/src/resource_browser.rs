use serde::Deserialize;
use serde_json::json;

use crate::session::Session;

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
    group: Group,
    query: String,
    cursors: Vec<usize>,
    page: Page,
}

impl ResourceBrowser {
    pub async fn open(session: &Session, group: Group) -> Result<Self, String> {
        let page = Self::read(session, group, "", 0, None).await?;
        Ok(Self {
            group,
            query: String::new(),
            cursors: vec![0],
            page,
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

    pub async fn select(
        &mut self,
        session: &Session,
        input: &str,
    ) -> Result<Option<String>, String> {
        let input = input.trim();
        match input {
            "n" => {
                if let Some(next) = self.page.next_offset {
                    self.page = Self::read(
                        session,
                        self.group,
                        &self.query,
                        next,
                        Some(&self.page.revision),
                    )
                    .await?;
                    self.cursors.push(next);
                }
            }
            "p" => {
                if self.cursors.len() > 1 {
                    let offset = self.cursors[self.cursors.len() - 2];
                    self.page = Self::read(
                        session,
                        self.group,
                        &self.query,
                        offset,
                        Some(&self.page.revision),
                    )
                    .await?;
                    self.cursors.pop();
                }
            }
            text => {
                if let Ok(index) = text.parse::<usize>() {
                    let item = index
                        .checked_sub(1)
                        .and_then(|index| self.page.items.get(index))
                        .ok_or("Choose a visible resource number")?;
                    return match self.group {
                        Group::Files => Ok(None),
                        Group::Skills => Ok(Some(format!("/skills {} ", item.name))),
                        Group::Templates => Ok(Some(format!("/template:{} ", item.name))),
                    };
                }
                let (group, query) =
                    Group::parse(text).map_or((self.group, text), |group| (group, ""));
                self.page = Self::read(session, group, query, 0, None).await?;
                self.group = group;
                self.query = query.to_owned();
                self.cursors.truncate(1);
            }
        }
        Ok(None)
    }

    pub fn text(&self) -> String {
        let mut lines = vec![format!(
            "{} · {} loaded",
            self.group.title(),
            self.page.total
        )];
        for (index, item) in self.page.items.iter().enumerate() {
            let description = item.description.as_deref().filter(|text| !text.is_empty());
            let label = if let Some(description) = description {
                format!("{} · {description}", item.name)
            } else {
                item.name.clone()
            };
            lines.push(if matches!(self.group, Group::Files) {
                label
            } else {
                format!("{}. {label}", index + 1)
            });
        }
        if self.page.items.is_empty() {
            lines.push("No matching resources".into());
        }
        lines.push("Files / skills / templates · n next · p previous · Esc closes".into());
        if !matches!(self.group, Group::Files) {
            lines.push("Enter a row number or filter text".into());
        }
        lines.join("\n")
    }
}

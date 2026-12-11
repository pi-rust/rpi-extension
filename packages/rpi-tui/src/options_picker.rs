use serde_json::Value;

const PAGE_SIZE: usize = 8;

#[derive(Clone, Copy)]
pub(crate) enum SettingsPage {
    Model,
    Thinking,
    DefaultModel,
    DefaultThinking,
    Scope,
    Theme,
    Images,
    ThinkingVisibility,
    CopySelection,
    EditorPadding,
    DoubleEscape,
    TerminalProgress,
    QuietStartup,
    CollapseChangelog,
    CacheMissNotices,
    HttpIdleTimeout,
    AutocompleteItems,
}

#[derive(Clone)]
pub(crate) enum Pick {
    Set(Value),
    Provider(String),
    AddProvider,
    ToggleTool(String),
    Theme(crate::appearance::ThemeChoice),
    InlineImages(bool),
    HideThinking(bool),
    CopyOnSelect(bool),
    EditorPadding(usize),
    DoubleEscape(crate::appearance::DoubleEscape),
    TerminalProgress(bool),
    QuietStartup(bool),
    CollapseChangelog(bool),
    CacheMissNotices(bool),
    AutocompleteItems(usize),
    Complete(String),
    ToggleScopedModel(String),
    Settings(SettingsPage),
    Login { provider: String, oauth: bool },
    Logout(String),
}

pub(crate) struct OptionRow {
    pub label: String,
    pub pick: Pick,
}

pub(crate) struct OptionsPicker {
    title: &'static str,
    rows: Vec<OptionRow>,
    filter: String,
    offset: usize,
    page_size: usize,
}

impl OptionsPicker {
    pub fn new(title: &'static str, rows: Vec<OptionRow>) -> Result<Self, String> {
        if rows.is_empty() {
            return Err(format!("{title} are unavailable for this session"));
        }
        Ok(Self {
            title,
            rows,
            filter: String::new(),
            offset: 0,
            page_size: PAGE_SIZE,
        })
    }

    pub fn with_page_size(mut self, size: usize) -> Self {
        self.page_size = size.clamp(3, 20);
        self
    }

    pub fn with_filter(mut self, filter: &str) -> Self {
        self.filter = filter.to_lowercase();
        self
    }

    fn filtered(&self) -> impl Iterator<Item = &OptionRow> {
        self.rows
            .iter()
            .filter(|row| row.label.to_lowercase().contains(&self.filter))
    }

    fn page(&self) -> impl Iterator<Item = &OptionRow> {
        self.filtered().skip(self.offset).take(self.page_size)
    }

    pub fn select(&mut self, input: &str) -> Result<Option<Pick>, String> {
        match input.trim() {
            "n" => {
                if self.filtered().count() > self.offset + self.page_size {
                    self.offset += self.page_size;
                }
            }
            "p" => self.offset = self.offset.saturating_sub(self.page_size),
            text => {
                if let Ok(row) = text.parse::<usize>() {
                    let row = row
                        .checked_sub(1)
                        .and_then(|index| self.page().nth(index))
                        .ok_or("Choose a visible row number")?;
                    return Ok(Some(row.pick.clone()));
                }
                self.filter = text.to_lowercase();
                self.offset = 0;
            }
        }
        Ok(None)
    }

    pub fn text(&self) -> String {
        let mut lines = vec![format!(
            "{} · page {}",
            self.title,
            self.offset / self.page_size + 1
        )];
        for (index, row) in self.page().enumerate() {
            lines.push(format!("{}. {}", index + 1, row.label));
        }
        if lines.len() == 1 {
            lines.push("No matches".into());
        }
        lines.push("Enter a row number or filter text · n next · p previous · Esc closes".into());
        lines.join("\n")
    }
}

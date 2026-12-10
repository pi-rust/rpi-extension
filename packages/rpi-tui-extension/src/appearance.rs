use std::{
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
};

use rpi_extcore::registry::RegistryOwner;
use rpi_tui::theme::ThemePreset;
use serde::{Deserialize, Serialize};

const MAX_PREFERENCES_BYTES: u64 = 64 * 1024;
const PRESETS: [(&str, ThemePreset); 3] = [
    ("dark", ThemePreset::Dark),
    ("light", ThemePreset::Light),
    ("monochrome", ThemePreset::Monochrome),
];

#[derive(Clone)]
pub(crate) enum ThemeChoice {
    Preset(&'static str, ThemePreset),
    File(String, PathBuf),
}

impl ThemeChoice {
    pub(crate) fn label(&self) -> &str {
        match self {
            Self::Preset(label, _) => label,
            Self::File(label, _) => label,
        }
    }

    pub(crate) fn setting(&self) -> String {
        match self {
            Self::Preset(label, _) => (*label).to_owned(),
            Self::File(_, path) => path.to_string_lossy().into_owned(),
        }
    }
}

pub(crate) fn agent_dir() -> Option<PathBuf> {
    std::env::var_os("RPI_CODING_AGENT_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .or_else(|| std::env::var_os("HOME"))
                .map(|home| PathBuf::from(home).join(".rpi/agent"))
        })
}

pub(crate) fn themes() -> Vec<ThemeChoice> {
    let mut choices: Vec<_> = PRESETS
        .into_iter()
        .map(|(name, preset)| ThemeChoice::Preset(name, preset))
        .collect();
    let Some(dir) = agent_dir() else {
        return choices;
    };
    let Ok(entries) = fs::read_dir(dir.join("themes")) else {
        return choices;
    };
    let mut files = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let name = path.file_stem()?.to_str()?.to_owned();
            (path.extension().is_some_and(|ext| ext == "json") && path.is_file())
                .then_some((name, path))
        })
        .collect::<Vec<_>>();
    files.sort_unstable_by(|left, right| left.0.cmp(&right.0));
    choices.extend(
        files
            .into_iter()
            .map(|(name, path)| ThemeChoice::File(name, path)),
    );
    choices
}

pub(crate) fn resolve_theme(name: &str) -> Result<ThemeChoice, String> {
    if let Some(choice) = themes().into_iter().find(|choice| match choice {
        ThemeChoice::Preset(label, _) => label.eq_ignore_ascii_case(name),
        ThemeChoice::File(label, _) => label == name,
    }) {
        return Ok(choice);
    }
    let path = Path::new(name);
    if path.extension().is_some_and(|ext| ext == "json") && path.is_file() {
        let path = path.canonicalize().map_err(|error| error.to_string())?;
        let label = path
            .file_stem()
            .and_then(|name| name.to_str())
            .unwrap_or("custom")
            .to_owned();
        return Ok(ThemeChoice::File(label, path));
    }
    Err("Unknown theme. Use /theme to list presets and installed themes".into())
}

#[derive(Clone, Copy, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum DoubleEscape {
    #[default]
    Tree,
    Fork,
    None,
}

#[derive(Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Preferences {
    pub theme: String,
    pub show_images: bool,
    pub hide_thinking: bool,
    pub copy_on_select: bool,
    pub terminal_progress: bool,
    pub quiet_startup: bool,
    pub collapse_changelog: bool,
    pub cache_miss_notices: bool,
    pub last_host_version: Option<String>,
    pub double_escape: DoubleEscape,
    pub editor_padding: usize,
    pub autocomplete_items: usize,
    pub scoped_models: Vec<String>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            theme: "dark".into(),
            show_images: true,
            hide_thinking: false,
            copy_on_select: true,
            terminal_progress: true,
            quiet_startup: true,
            collapse_changelog: false,
            cache_miss_notices: false,
            last_host_version: None,
            double_escape: DoubleEscape::Tree,
            editor_padding: 0,
            autocomplete_items: 5,
            scoped_models: Vec::new(),
        }
    }
}

impl Preferences {
    pub(crate) fn load() -> Result<Self, String> {
        match Self::path() {
            Some(path) => Self::read(&path),
            None => Ok(Self::default()),
        }
    }

    fn path() -> Option<PathBuf> {
        agent_dir().map(|dir| dir.join("tui-settings.json"))
    }

    fn read(path: &Path) -> Result<Self, String> {
        let file = match File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default())
            }
            Err(error) => return Err(error.to_string()),
        };
        let mut bytes = Vec::new();
        file.take(MAX_PREFERENCES_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| error.to_string())?;
        if bytes.len() as u64 > MAX_PREFERENCES_BYTES {
            return Err("Terminal appearance file exceeds 64 KiB".into());
        }
        serde_json::from_slice(&bytes).map_err(|error| error.to_string())
    }

    pub(crate) fn update(update: impl FnOnce(&mut Self)) -> Result<(), String> {
        let path = Self::path().ok_or("Cannot locate the local agent settings directory")?;
        let parent = path.parent().ok_or("Invalid terminal appearance path")?;
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        let owner = RegistryOwner::acquire(&path)?;
        let mut preferences = Self::read(owner.path())?;
        update(&mut preferences);
        let file = tempfile::NamedTempFile::new_in(owner.path().parent().unwrap())
            .map_err(|error| error.to_string())?;
        serde_json::to_writer_pretty(file.as_file(), &preferences)
            .map_err(|error| error.to_string())?;
        file.persist(owner.path())
            .map_err(|error| error.error.to_string())?;
        Ok(())
    }
}

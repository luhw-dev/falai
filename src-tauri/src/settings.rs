use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::hotkey::Trigger;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub model: String,
    /// Locale ("pt-BR", "en-US"...) ou `None` para detectar sozinho. No Nemotron, a detecção
    /// automática é a que mantém pontuação em português.
    pub language: Option<String>,
    pub trigger: Trigger,
    pub sounds: bool,
    pub preview: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            model: "nemotron-3.5-streaming".into(),
            language: None,
            trigger: Trigger::RightOption,
            sounds: true,
            preview: true,
        }
    }
}

impl Settings {
    pub fn path(config_dir: &Path) -> PathBuf {
        config_dir.join("settings.json")
    }

    pub fn load(config_dir: &Path) -> Self {
        fs::read(Self::path(config_dir))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, config_dir: &Path) -> anyhow::Result<()> {
        fs::create_dir_all(config_dir)?;
        fs::write(Self::path(config_dir), serde_json::to_vec_pretty(self)?)?;
        Ok(())
    }

    /// Whisper usa só o código da língua ("pt"), sem a região.
    pub fn whisper_language(&self) -> Option<&str> {
        self.language.as_deref().and_then(|l| l.split('-').next())
    }
}

#[derive(Serialize)]
pub struct LanguageOption {
    pub code: Option<&'static str>,
    pub name: &'static str,
}

pub const LANGUAGES: &[LanguageOption] = &[
    LanguageOption { code: None, name: "Detectar automaticamente" },
    LanguageOption { code: Some("pt-BR"), name: "Português (Brasil)" },
    LanguageOption { code: Some("pt-PT"), name: "Português (Portugal)" },
    LanguageOption { code: Some("en-US"), name: "Inglês" },
    LanguageOption { code: Some("es-ES"), name: "Espanhol" },
    LanguageOption { code: Some("fr-FR"), name: "Francês" },
    LanguageOption { code: Some("de-DE"), name: "Alemão" },
    LanguageOption { code: Some("it-IT"), name: "Italiano" },
];

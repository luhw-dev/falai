use std::fs;
use std::path::{Path, PathBuf};

use falai_core::postprocess::Mode;
use serde::{Deserialize, Serialize};

use crate::hotkey::{Bindings, Trigger};
use crate::platform::FrontApp;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// Modelo que transcreve enquanto a pessoa fala (e mostra a prévia).
    pub model: String,
    /// Modelo que refaz a transcrição inteira no fim; `None` usa o resultado do `model`.
    /// O Whisper Turbo na GPU erra bem menos em português que o Parakeet e usa o
    /// vocabulário; sem ele baixado, vale o texto ao vivo.
    pub final_model: Option<String>,
    /// Código da língua ("pt", "en"...) ou `None` para detectar sozinho.
    ///
    /// No Nemotron, "pt" seleciona o prompt de português que pontua; "pt-BR" tira toda a
    /// pontuação, e a detecção automática às vezes confunde sotaque brasileiro com francês.
    /// Por isso o padrão é "pt" e o seletor não oferece locales.
    pub language: Option<String>,
    pub trigger: Trigger,
    /// Tecla da edição por voz; exige um modelo de IA.
    pub edit_trigger: Option<Trigger>,
    pub microphone: Option<String>,
    pub sounds: bool,
    pub preview: bool,
    /// No modo mãos livres, encerra sozinho depois deste silêncio (segundos).
    pub auto_stop_seconds: Option<u32>,
    /// Uma entrada por linha: "termo" ou "errado => certo".
    pub vocabulary: String,
    /// Aprende termos e trocas com as correções que a pessoa faz no texto colado.
    pub learn: bool,
    pub voice_commands: bool,
    pub app_rules: Vec<AppRule>,
    pub history: bool,
    /// Revisa o texto final com o modelo de IA.
    pub revise: bool,
    pub llm_model: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppRule {
    /// Trecho do nome ou do bundle id do app ("Slack", "com.apple.Terminal").
    pub app: String,
    pub mode: Mode,
}

impl AppRule {
    fn new(app: &str, mode: Mode) -> Self {
        Self { app: app.into(), mode }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            model: "nemotron-3.5-streaming".into(),
            final_model: Some("whisper-turbo-gpu".into()),
            language: Some("pt".into()),
            trigger: Trigger::RightOption,
            edit_trigger: None,
            microphone: None,
            sounds: true,
            preview: true,
            auto_stop_seconds: None,
            vocabulary: String::new(),
            learn: true,
            voice_commands: true,
            app_rules: vec![
                AppRule::new("Terminal", Mode::Code),
                AppRule::new("iTerm", Mode::Code),
                AppRule::new("Warp", Mode::Code),
                AppRule::new("Ghostty", Mode::Code),
                AppRule::new("Visual Studio Code", Mode::Code),
                AppRule::new("Cursor", Mode::Code),
                AppRule::new("Zed", Mode::Code),
                AppRule::new("Slack", Mode::Chat),
                AppRule::new("WhatsApp", Mode::Chat),
                AppRule::new("Discord", Mode::Chat),
                AppRule::new("Telegram", Mode::Chat),
                AppRule::new("Mensagens", Mode::Chat),
                AppRule::new("Messages", Mode::Chat),
                AppRule::new("Mail", Mode::Formal),
                AppRule::new("Outlook", Mode::Formal),
                AppRule::new("Spark", Mode::Formal),
            ],
            history: true,
            revise: false,
            llm_model: "qwen3.5-4b".into(),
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

    /// Whisper só lê a língua ao carregar o modelo; os outros motores recebem por sessão.
    pub fn whisper_language(&self) -> Option<&str> {
        self.language.as_deref()
    }

    pub fn bindings(&self) -> Bindings {
        Bindings { dictate: self.trigger, edit: self.edit_trigger.filter(|t| *t != self.trigger) }
    }

    pub fn mode_for(&self, app: &FrontApp) -> Mode {
        let matches = |rule: &&AppRule| {
            let needle = rule.app.to_lowercase();
            !needle.is_empty()
                && (app.name.to_lowercase().contains(&needle) || app.bundle_id.to_lowercase().contains(&needle))
        };
        self.app_rules.iter().find(matches).map_or(Mode::Default, |rule| rule.mode)
    }
}

#[derive(Serialize)]
pub struct LanguageOption {
    pub code: Option<&'static str>,
    pub name: &'static str,
}

pub const LANGUAGES: &[LanguageOption] = &[
    LanguageOption { code: Some("pt"), name: "Português" },
    LanguageOption { code: Some("en"), name: "Inglês" },
    LanguageOption { code: Some("es"), name: "Espanhol" },
    LanguageOption { code: Some("fr"), name: "Francês" },
    LanguageOption { code: Some("de"), name: "Alemão" },
    LanguageOption { code: Some("it"), name: "Italiano" },
    LanguageOption { code: None, name: "Detectar automaticamente" },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_mode_by_app_name_or_bundle() {
        let settings = Settings::default();
        let app = |name: &str, bundle_id: &str| FrontApp { name: name.into(), bundle_id: bundle_id.into() };
        assert_eq!(settings.mode_for(&app("Slack", "com.tinyspeck.slackmacgap")), Mode::Chat);
        assert_eq!(settings.mode_for(&app("Terminal", "com.apple.Terminal")), Mode::Code);
        assert_eq!(settings.mode_for(&app("Notas", "com.apple.Notes")), Mode::Default);
    }

    #[test]
    fn old_settings_files_still_load() {
        let old = r#"{"model":"nemotron-3.5-streaming","language":"pt","trigger":"function","sounds":true,"preview":true}"#;
        let settings: Settings = serde_json::from_str(old).unwrap();
        assert_eq!(settings.trigger, Trigger::Function);
        assert_eq!(settings.final_model.as_deref(), Some("whisper-turbo-gpu"));
        assert!(settings.learn);
        assert!(settings.voice_commands);
    }
}

//! Thread do ditado: dona do motor carregado, do microfone e da sessão em andamento.
//!
//! Tudo que mexe com áudio e inferência roda aqui, fora da thread da interface. A
//! interface manda [`Command`]s e recebe o estado por eventos.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use falai_core::audio::Recorder;
use falai_core::engine::Engine;
use falai_core::models;
use serde::Serialize;
use tauri::{AppHandle, Emitter};

use crate::hotkey::Hotkey;
use crate::platform::{self, Sound};
use crate::settings::Settings;
use crate::windows;

/// Menos que isso é quase sempre toque acidental.
const MIN_RECORDING: Duration = Duration::from_millis(400);
const LEVEL_INTERVAL: Duration = Duration::from_millis(33);

#[derive(Debug)]
pub enum Command {
    Begin,
    End,
    Cancel,
    /// Começa ou termina, vindo do menu.
    Toggle,
    /// Recarrega o modelo das configurações (troca de modelo, língua, download novo).
    Reload,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "phase", content = "message", rename_all = "camelCase")]
pub enum Phase {
    Idle,
    Loading,
    Recording,
    Transcribing,
    Error(String),
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    #[serde(flatten)]
    pub phase: Phase,
    pub loaded_model: Option<String>,
    pub last_transcript: Option<String>,
}

#[derive(Clone)]
pub struct Shared {
    pub app: AppHandle,
    pub settings: Arc<RwLock<Settings>>,
    pub status: Arc<Mutex<Status>>,
    pub models_dir: PathBuf,
    pub hotkey: Arc<Mutex<Option<Hotkey>>>,
}

impl Shared {
    fn set_phase(&self, phase: Phase) {
        let status = {
            let mut status = self.status.lock().unwrap();
            status.phase = phase;
            status.clone()
        };
        let _ = self.app.emit("status", &status);
        windows::sync_overlay(&self.app, &status.phase);
    }

    fn update(&self, change: impl FnOnce(&mut Status)) {
        let status = {
            let mut status = self.status.lock().unwrap();
            change(&mut status);
            status.clone()
        };
        let _ = self.app.emit("status", &status);
    }

    fn reset_hotkey(&self) {
        if let Some(hotkey) = &*self.hotkey.lock().unwrap() {
            hotkey.reset();
        }
    }

    fn show_error(&self, message: impl Into<String>) {
        let message = message.into();
        log::warn!("{message}");
        self.reset_hotkey();
        self.set_phase(Phase::Error(message.clone()));
        let shared = self.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_secs(3));
            if shared.status.lock().unwrap().phase == Phase::Error(message) {
                shared.set_phase(Phase::Idle);
            }
        });
    }
}

pub fn spawn(shared: Shared) -> Sender<Command> {
    let (sender, receiver) = channel();
    thread::Builder::new()
        .name("falai-dictation".into())
        .spawn(move || Worker { shared, engine: None }.run(receiver))
        .expect("não consegui criar a thread do ditado");
    sender
}

struct Worker {
    shared: Shared,
    engine: Option<(String, Engine)>,
}

impl Worker {
    fn run(mut self, commands: Receiver<Command>) {
        self.reload();
        while let Ok(command) = commands.recv() {
            match command {
                Command::Reload => self.reload(),
                Command::Begin | Command::Toggle => {
                    let from_menu = matches!(command, Command::Toggle);
                    if self.record(&commands, from_menu) {
                        self.reload();
                    }
                }
                Command::End | Command::Cancel => {}
            }
        }
    }

    fn reload(&mut self) {
        let settings = self.shared.settings.read().unwrap().clone();
        self.engine = None;
        self.shared.update(|s| s.loaded_model = None);

        let Some(model) = models::find(&settings.model) else { return };
        if !models::is_downloaded(&self.shared.models_dir, model) {
            self.shared.set_phase(Phase::Idle);
            return;
        }

        self.shared.set_phase(Phase::Loading);
        let started = Instant::now();
        let dir = models::model_dir(&self.shared.models_dir, model);
        match Engine::load(model, &dir, settings.whisper_language()) {
            Ok(engine) => {
                log::info!("{} carregado em {:.2?}", model.name, started.elapsed());
                self.engine = Some((model.id.to_string(), engine));
                self.shared.update(|s| s.loaded_model = Some(model.id.to_string()));
                self.shared.set_phase(Phase::Idle);
            }
            Err(error) => self.shared.show_error(format!("{error:#}")),
        }
    }

    /// Grava até `End`/`Cancel`. Devolve `true` se chegou um `Reload` no meio, para
    /// aplicar depois.
    fn record(&self, commands: &Receiver<Command>, from_menu: bool) -> bool {
        let shared = &self.shared;
        let settings = shared.settings.read().unwrap().clone();

        let Some((_, engine)) = &self.engine else {
            if self.shared.status.lock().unwrap().phase == Phase::Loading {
                shared.show_error("O modelo ainda está carregando…");
            } else {
                shared.show_error("Baixe e escolha um modelo nos Ajustes.");
                windows::show_settings(&shared.app);
            }
            return false;
        };

        let (recorder, audio) = match Recorder::start() {
            Ok(started) => started,
            Err(error) => {
                shared.show_error(format!("{error:#}"));
                return false;
            }
        };
        if from_menu {
            if let Some(hotkey) = &*shared.hotkey.lock().unwrap() {
                hotkey.enter_hands_free();
            }
        }

        let rate = recorder.sample_rate;
        let mut session = engine.session(settings.language.as_deref(), rate);
        let mut recorded = 0usize;
        let mut last_level = Instant::now();
        let mut pending_reload = false;
        let _ = shared.app.emit_to("overlay", "preview", "");
        shared.set_phase(Phase::Recording);
        if settings.sounds {
            platform::play(Sound::Start);
        }

        let finish = loop {
            match audio.recv_timeout(Duration::from_millis(30)) {
                Ok(chunk) => {
                    recorded += chunk.samples.len();
                    if last_level.elapsed() >= LEVEL_INTERVAL {
                        let _ = shared.app.emit_to("overlay", "level", chunk.level);
                        last_level = Instant::now();
                    }
                    if let Some(preview) = session.push(&chunk.samples, settings.preview) {
                        let _ = shared.app.emit_to("overlay", "preview", preview);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    shared.show_error("O microfone parou de responder.");
                    return pending_reload;
                }
            }
            match commands.try_recv() {
                Ok(Command::End | Command::Toggle) => break true,
                Ok(Command::Cancel) => break false,
                Ok(Command::Reload) => pending_reload = true,
                Ok(Command::Begin) | Err(_) => {}
            }
        };

        drop(recorder);
        shared.reset_hotkey();
        let _ = shared.app.emit_to("overlay", "level", 0.0);

        if !finish || recorded < (rate as f32 * MIN_RECORDING.as_secs_f32()) as usize {
            shared.set_phase(Phase::Idle);
            return pending_reload;
        }

        // O que ainda estava no canal quando a tecla foi solta.
        for chunk in audio.try_iter() {
            session.push(&chunk.samples, false);
        }
        shared.set_phase(Phase::Transcribing);
        if settings.sounds {
            platform::play(Sound::Stop);
        }

        let started = Instant::now();
        let text = session.finish();
        log::info!("transcrito em {:.2?}", started.elapsed());
        shared.set_phase(Phase::Idle);

        if !text.is_empty() {
            shared.update(|s| s.last_transcript = Some(text.clone()));
            if let Err(error) = platform::insert_text(&text) {
                shared.show_error(format!("{error:#}"));
            } else if !platform::has_accessibility() {
                shared.show_error("Sem permissão de Acessibilidade: o texto foi copiado.");
            }
        }
        pending_reload
    }
}

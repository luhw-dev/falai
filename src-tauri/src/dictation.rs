//! Thread do ditado: dona dos modelos carregados, do microfone e da sessão em andamento.
//!
//! Tudo que mexe com áudio e inferência roda aqui, fora da thread da interface. A
//! interface manda [`Command`]s e recebe o estado por eventos.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use falai_core::audio::{Recorder, To16k};
use falai_core::engine::{Engine, SAMPLE_RATE};
use falai_core::llm::Llm;
use falai_core::models::{self, LLM_FILE};
use falai_core::postprocess;
use falai_core::vad::Vad;
use serde::Serialize;
use tauri::{AppHandle, Emitter};

use crate::history::{History, NewEntry};
use crate::hotkey::{Action, Hotkey};
use crate::learning;
use crate::platform::{self, Sound};
use crate::settings::Settings;
use crate::windows;

/// Menos que isso é quase sempre toque acidental.
const MIN_RECORDING: Duration = Duration::from_millis(400);
const LEVEL_INTERVAL: Duration = Duration::from_millis(33);
/// Parado por esse tempo, o app solta os modelos da memória e recarrega no próximo uso.
const IDLE_UNLOAD: Duration = Duration::from_secs(10 * 60);

#[derive(Debug)]
pub enum Command {
    Begin(Action),
    End(Action),
    Cancel,
    /// Começa ou termina um ditado, vindo do menu.
    Toggle,
    /// Recarrega os modelos das configurações (troca de modelo, língua, download novo).
    Reload,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "phase", content = "message", rename_all = "camelCase")]
pub enum Phase {
    Idle,
    Loading,
    Recording,
    Transcribing,
    Revising,
    Error(String),
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    #[serde(flatten)]
    pub phase: Phase,
    pub loaded_model: Option<String>,
    /// Modelos soltos da memória por inatividade; voltam no próximo ditado.
    pub standby: bool,
    pub last_transcript: Option<String>,
}

#[derive(Clone)]
pub struct Shared {
    pub app: AppHandle,
    pub settings: Arc<RwLock<Settings>>,
    pub status: Arc<Mutex<Status>>,
    pub models_dir: PathBuf,
    pub vad_model: PathBuf,
    pub hotkey: Arc<Mutex<Option<Hotkey>>>,
    pub history: Arc<Option<History>>,
    /// Onde as configurações são salvas (o aprendizado grava o vocabulário).
    pub config_dir: PathBuf,
    /// Número do ditado atual; muda a cada ditado e encerra a observação do anterior.
    pub learn_generation: Arc<AtomicU64>,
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

    fn with_hotkey(&self, f: impl FnOnce(&Hotkey)) {
        if let Some(hotkey) = &*self.hotkey.lock().unwrap() {
            f(hotkey);
        }
    }

    fn show_error(&self, message: impl Into<String>) {
        let message = message.into();
        log::warn!("{message}");
        self.with_hotkey(Hotkey::reset);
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
        .spawn(move || Worker { shared, live: None, final_engine: None, llm: None }.run(receiver))
        .expect("não consegui criar a thread do ditado");
    sender
}

struct Loaded<T> {
    id: String,
    value: T,
}

struct Worker {
    shared: Shared,
    live: Option<Loaded<Engine>>,
    final_engine: Option<Loaded<Engine>>,
    llm: Option<Loaded<Llm>>,
}

/// Como a gravação terminou.
enum Outcome {
    Finish,
    Cancel,
}

impl Worker {
    fn run(mut self, commands: Receiver<Command>) {
        self.reload();
        loop {
            match commands.recv_timeout(IDLE_UNLOAD) {
                Ok(Command::Reload) => self.reload(),
                Ok(Command::Begin(action)) => self.dictate(&commands, action, false),
                Ok(Command::Toggle) => self.dictate(&commands, Action::Dictate, true),
                Ok(Command::End(_) | Command::Cancel) => {}
                Err(RecvTimeoutError::Timeout) => self.unload(),
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
    }

    fn settings(&self) -> Settings {
        self.shared.settings.read().unwrap().clone()
    }

    fn unload(&mut self) {
        if self.live.is_none() && self.llm.is_none() {
            return;
        }
        log::info!("liberando modelos da memória por inatividade");
        self.live = None;
        self.final_engine = None;
        self.llm = None;
        self.shared.update(|s| s.standby = true);
    }

    /// Solta tudo e carrega de novo conforme as configurações atuais.
    fn reload(&mut self) {
        self.live = None;
        self.final_engine = None;
        self.llm = None;
        self.shared.update(|s| {
            s.loaded_model = None;
            s.standby = false;
        });
        let settings = self.settings();
        let ready = models::find(&settings.model).is_some_and(|m| models::is_downloaded(&self.shared.models_dir, m));
        if !ready {
            self.shared.set_phase(Phase::Idle);
            return;
        }
        self.shared.set_phase(Phase::Loading);
        match self.ensure_loaded(&settings, settings.revise) {
            Ok(()) => self.shared.set_phase(Phase::Idle),
            Err(error) => self.shared.show_error(format!("{error:#}")),
        }
    }

    /// Carrega o que faltar: motor ao vivo, motor final (se baixado) e, se `with_llm`, a IA.
    fn ensure_loaded(&mut self, settings: &Settings, with_llm: bool) -> Result<()> {
        let dir = &self.shared.models_dir;
        let language = settings.whisper_language();

        if self.live.as_ref().is_none_or(|l| l.id != settings.model) {
            let model = models::find(&settings.model).context("modelo desconhecido")?;
            if !models::is_downloaded(dir, model) {
                bail!("Baixe e escolha um modelo nos Ajustes.");
            }
            let started = Instant::now();
            let engine = Engine::load(model, &models::model_dir(dir, model), language)?;
            log::info!("{} carregado em {:.2?}", model.name, started.elapsed());
            self.live = Some(Loaded { id: model.id.into(), value: engine });
            self.shared.update(|s| {
                s.loaded_model = Some(model.id.into());
                s.standby = false;
            });
        }

        // O motor final é opcional: sem download, o texto ao vivo vale como final.
        let wanted_final = settings
            .final_model
            .as_deref()
            .filter(|id| *id != settings.model)
            .and_then(models::find)
            .filter(|m| m.is_speech() && models::is_downloaded(dir, m));
        match wanted_final {
            None => self.final_engine = None,
            Some(model) if self.final_engine.as_ref().is_none_or(|f| f.id != model.id) => {
                let started = Instant::now();
                let engine = Engine::load(model, &models::model_dir(dir, model), language)?;
                log::info!("{} (texto final) carregado em {:.2?}", model.name, started.elapsed());
                self.final_engine = Some(Loaded { id: model.id.into(), value: engine });
            }
            Some(_) => {}
        }

        if with_llm && self.llm.as_ref().is_none_or(|l| l.id != settings.llm_model) {
            let model = models::find(&settings.llm_model).context("modelo de IA desconhecido")?;
            if !models::is_downloaded(dir, model) {
                bail!("Baixe o modelo de IA nos Ajustes.");
            }
            let started = Instant::now();
            let llm = Llm::load(&models::model_dir(dir, model).join(LLM_FILE))?;
            log::info!("{} carregado em {:.2?}", model.name, started.elapsed());
            self.llm = Some(Loaded { id: model.id.into(), value: llm });
        }
        Ok(())
    }

    fn dictate(&mut self, commands: &Receiver<Command>, action: Action, from_menu: bool) {
        let pending_reload = match self.record_and_insert(commands, action, from_menu) {
            Ok(pending_reload) => pending_reload,
            Err(error) => {
                self.shared.show_error(format!("{error:#}"));
                false
            }
        };
        self.shared.with_hotkey(Hotkey::reset);
        if pending_reload {
            self.reload();
        }
    }

    /// Devolve `true` se chegou um `Reload` durante a gravação, para aplicar depois.
    fn record_and_insert(&mut self, commands: &Receiver<Command>, action: Action, from_menu: bool) -> Result<bool> {
        let shared = self.shared.clone();
        let settings = self.settings();
        let front = platform::front_app();
        let mode = settings.mode_for(&front);
        let needs_llm = action == Action::Edit || settings.revise;
        let generation = shared.learn_generation.fetch_add(1, Ordering::Relaxed) + 1;
        let vocabulary = postprocess::parse_vocabulary(&settings.vocabulary);
        let prompt = postprocess::whisper_prompt(&vocabulary);

        // A seleção é lida antes de gravar, enquanto o foco ainda está onde a pessoa estava.
        let selected = (action == Action::Edit).then(platform::selected_text).flatten();

        let (recorder, audio_in) = Recorder::start(settings.microphone.as_deref())?;
        if from_menu {
            shared.with_hotkey(|h| h.enter_hands_free(action));
        }
        let _ = shared.app.emit_to("overlay", "preview", "");
        shared.set_phase(Phase::Recording);
        if settings.sounds {
            platform::play(Sound::Start);
        }

        // Depois de inatividade os modelos podem estar soltos; o áudio espera no canal.
        self.ensure_loaded(&settings, needs_llm)?;
        let live = &self.live.as_ref().context("modelo não carregado")?.value;

        let to16k = To16k::new(recorder.sample_rate);
        let mut vad = Vad::new(&shared.vad_model)?;
        let mut session = live.session(settings.language.as_deref(), &prompt);
        let mut audio: Vec<f32> = Vec::new();
        let mut last_level = Instant::now();
        let mut pending_reload = false;
        let auto_stop = settings.auto_stop_seconds.map(|s| Duration::from_secs(s.into()));

        let outcome = loop {
            match audio_in.recv_timeout(Duration::from_millis(30)) {
                Ok(chunk) => {
                    if last_level.elapsed() >= LEVEL_INTERVAL {
                        let _ = shared.app.emit_to("overlay", "level", chunk.level);
                        last_level = Instant::now();
                    }
                    let samples = to16k.convert(&chunk.samples);
                    vad.push(&samples);
                    audio.extend_from_slice(&samples);
                    if let Some(mut preview) = session.push(&samples, settings.preview) {
                        // A prévia recebe os mesmos ajustes determinísticos do texto final.
                        if settings.voice_commands {
                            preview = postprocess::apply_voice_commands(&preview);
                        }
                        preview = postprocess::apply_vocabulary(&preview, &vocabulary);
                        let _ = shared.app.emit_to("overlay", "preview", preview);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => bail!("O microfone parou de responder."),
            }

            let hands_free = shared.hotkey.lock().unwrap().as_ref().is_some_and(Hotkey::is_hands_free);
            if let (Some(limit), true, Some(silence)) = (auto_stop, hands_free, vad.silence()) {
                if silence >= limit {
                    break Outcome::Finish;
                }
            }
            match commands.try_recv() {
                Ok(Command::End(ended)) if ended == action => break Outcome::Finish,
                Ok(Command::Toggle) => break Outcome::Finish,
                Ok(Command::Cancel) => break Outcome::Cancel,
                Ok(Command::Reload) => pending_reload = true,
                Ok(Command::Begin(_) | Command::End(_)) | Err(_) => {}
            }
        };

        drop(recorder);
        // O que ainda estava no canal quando a tecla foi solta.
        for chunk in audio_in.try_iter() {
            let samples = to16k.convert(&chunk.samples);
            vad.push(&samples);
            audio.extend_from_slice(&samples);
            session.push(&samples, false);
        }
        let _ = shared.app.emit_to("overlay", "level", 0.0);

        let too_short = audio.len() < (SAMPLE_RATE as f32 * MIN_RECORDING.as_secs_f32()) as usize;
        let mut speech = vad.finish();
        if let Ok(path) = std::env::var("FALAI_DEBUG_AUDIO") {
            log::info!("VAD: {speech:?} de {} amostras; gravação em {path}", audio.len());
            if let Err(error) = write_wav(&path, &audio) {
                log::warn!("não consegui salvar a gravação de debug: {error:#}");
            }
        }
        if matches!(outcome, Outcome::Cancel) || too_short {
            shared.set_phase(Phase::Idle);
            return Ok(pending_reload);
        }

        shared.set_phase(Phase::Transcribing);
        let started = Instant::now();
        let live_text = session.finish();
        // Fala baixa pode passar despercebida pelo VAD; se o modelo ao vivo entendeu
        // palavras, confiamos nele e transcrevemos a gravação inteira.
        if speech.is_none() && live_text.split_whitespace().count() >= 2 {
            log::info!("VAD não ouviu fala, mas o modelo ao vivo sim; usando a gravação inteira");
            speech = Some((0, audio.len()));
        }
        let Some((start, end)) = speech else {
            log::info!("nenhuma fala detectada; nada a transcrever");
            shared.set_phase(Phase::Idle);
            return Ok(pending_reload);
        };
        if settings.sounds {
            platform::play(Sound::Stop);
        }
        let raw = match &self.final_engine {
            Some(final_engine) => {
                final_engine.value.transcribe(&audio[start..end], settings.language.as_deref(), &prompt)
            }
            None => live_text.clone(),
        };
        log::info!("transcrito em {:.2?}", started.elapsed());

        let text = match action {
            Action::Dictate => {
                let mut text = raw.clone();
                if settings.voice_commands {
                    text = postprocess::apply_voice_commands(&text);
                }
                text = postprocess::apply_vocabulary(&text, &vocabulary);
                if let (true, Some(llm)) = (settings.revise, &self.llm) {
                    shared.set_phase(Phase::Revising);
                    let started = Instant::now();
                    match llm.value.revise(&text, mode, &postprocess::glossary(&vocabulary)) {
                        Ok(revised) => text = postprocess::apply_vocabulary(&revised, &vocabulary),
                        Err(error) => log::warn!("revisão falhou, usando o texto sem revisão: {error:#}"),
                    }
                    log::info!("revisado em {:.2?}", started.elapsed());
                }
                postprocess::apply_mode(&text, mode)
            }
            Action::Edit => {
                let llm = &self.llm.as_ref().context("Baixe o modelo de IA nos Ajustes.")?.value;
                shared.set_phase(Phase::Revising);
                let instruction = postprocess::apply_vocabulary(&raw, &vocabulary);
                llm.edit(&instruction, selected.as_deref())?
            }
        };
        shared.set_phase(Phase::Idle);

        if text.is_empty() {
            return Ok(pending_reload);
        }
        shared.update(|s| s.last_transcript = Some(text.clone()));
        if let (true, Some(history)) = (settings.history, shared.history.as_ref()) {
            let model = self.final_engine.as_ref().map_or(settings.model.as_str(), |f| f.id.as_str());
            let entry = NewEntry {
                text: &text,
                raw: &raw,
                app: &front.name,
                model,
                duration_ms: (audio.len() as u64 * 1000) / SAMPLE_RATE as u64,
            };
            if let Err(error) = history.add(entry) {
                log::warn!("não consegui salvar no histórico: {error:#}");
            }
        }
        platform::insert_text(&text)?;
        if !platform::has_accessibility() {
            shared.show_error("Sem permissão de Acessibilidade: o texto foi copiado.");
        } else if settings.learn && action == Action::Dictate {
            learning::watch(shared.clone(), text, generation);
        }
        if settings.learn && action == Action::Dictate && self.final_engine.is_some() {
            let final_text = postprocess::apply_vocabulary(&raw, &vocabulary);
            learning::learn_from_live(&shared, &live_text, &final_text, &postprocess::glossary(&vocabulary));
        }
        Ok(pending_reload)
    }
}

/// Salva a gravação (16 kHz mono) para investigar problemas de transcrição.
fn write_wav(path: &str, audio: &[f32]) -> Result<()> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: SAMPLE_RATE,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(path, spec)?;
    for sample in audio {
        writer.write_sample((sample.clamp(-1.0, 1.0) * i16::MAX as f32) as i16)?;
    }
    writer.finalize()?;
    Ok(())
}

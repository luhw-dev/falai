//! App Falai: bandeja, tecla global, janelas e comandos da interface. O trabalho pesado
//! (áudio e inferência) fica em `falai-core` e na thread de [`dictation`].

mod dictation;
mod history;
mod hotkey;
mod learning;
mod platform;
mod settings;
mod windows;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, RwLock};
use std::thread;

use falai_core::models::{self, ModelInfo};
use serde::Serialize;
use tauri::image::Image;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, Listener, Manager, RunEvent, State, Wry};

use dictation::{Command, Phase, Shared, Status};
use history::{Entry, History};
use hotkey::{Hotkey, HotkeyEvent};
use settings::{LANGUAGES, LanguageOption, Settings};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};

struct AppState {
    shared: Shared,
    commands: Mutex<Sender<Command>>,
    config_dir: PathBuf,
    /// Downloads em andamento: progresso (0...1) e sinal de cancelamento.
    downloads: Mutex<HashMap<String, (f64, Arc<AtomicBool>)>>,
    download_error: Mutex<Option<String>>,
}

impl AppState {
    fn send(&self, command: Command) {
        let _ = self.commands.lock().unwrap().send(command);
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ModelView {
    #[serde(flatten)]
    info: ModelInfo,
    downloaded: bool,
    progress: Option<f64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StateView {
    settings: Settings,
    status: Status,
    models: Vec<ModelView>,
    languages: &'static [LanguageOption],
    microphones: Vec<String>,
    accessibility: bool,
    autostart: bool,
    download_error: Option<String>,
    platform: &'static str,
}

#[tauri::command]
fn get_state(state: State<'_, AppState>, app: AppHandle) -> StateView {
    let downloads = state.downloads.lock().unwrap();
    StateView {
        settings: state.shared.settings.read().unwrap().clone(),
        status: state.shared.status.lock().unwrap().clone(),
        models: models::CATALOG
            .iter()
            .map(|info| ModelView {
                info: info.clone(),
                downloaded: models::is_downloaded(&state.shared.models_dir, info),
                progress: downloads.get(info.id).map(|(p, _)| *p),
            })
            .collect(),
        languages: LANGUAGES,
        microphones: falai_core::audio::input_devices(),
        accessibility: platform::has_accessibility(),
        autostart: app.autolaunch().is_enabled().unwrap_or(false),
        download_error: state.download_error.lock().unwrap().clone(),
        platform: std::env::consts::OS,
    }
}

#[tauri::command]
fn update_settings(new: Settings, state: State<'_, AppState>, app: AppHandle) -> Result<(), String> {
    apply_settings(&state, &app, new)
}

/// Grava as configurações e aplica o que mudou (tecla, modelos). Usado pelos Ajustes e
/// pelo menu da bandeja.
fn apply_settings(state: &AppState, app: &AppHandle, new: Settings) -> Result<(), String> {
    let old = std::mem::replace(&mut *state.shared.settings.write().unwrap(), new.clone());
    new.save(&state.config_dir).map_err(|e| e.to_string())?;

    if old.bindings() != new.bindings() {
        if let Some(hotkey) = &*state.shared.hotkey.lock().unwrap() {
            hotkey.set_bindings(new.bindings());
        }
    }
    // A língua entra na configuração do Whisper, que só é lida ao carregar.
    let reload = old.model != new.model
        || old.final_model != new.final_model
        || old.whisper_language() != new.whisper_language()
        || old.llm_model != new.llm_model
        || (new.revise && !old.revise);
    if reload {
        state.send(Command::Reload);
    }
    let _ = app.emit("changed", ());
    Ok(())
}

#[tauri::command]
fn download_model(id: String, state: State<'_, AppState>, app: AppHandle) -> Result<(), String> {
    let model = models::find(&id).ok_or("modelo desconhecido")?;
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut downloads = state.downloads.lock().unwrap();
        if downloads.contains_key(model.id) {
            return Ok(());
        }
        downloads.insert(model.id.to_string(), (0.0, cancel.clone()));
    }
    *state.download_error.lock().unwrap() = None;
    let _ = app.emit("changed", ());

    let models_dir = state.shared.models_dir.clone();
    thread::spawn(move || {
        let state = app.state::<AppState>();
        let result = models::download(&models_dir, model, cancel, |fraction| {
            if let Some(entry) = state.downloads.lock().unwrap().get_mut(model.id) {
                entry.0 = fraction;
            }
            let _ = app.emit("changed", ());
        });
        state.downloads.lock().unwrap().remove(model.id);
        match result {
            Ok(()) => {
                if state.shared.settings.read().unwrap().model == model.id {
                    state.send(Command::Reload);
                }
            }
            Err(error) if format!("{error:#}").contains("cancelado") => {}
            Err(error) => {
                *state.download_error.lock().unwrap() = Some(format!("Falha ao baixar {}: {error:#}", model.name));
            }
        }
        let _ = app.emit("changed", ());
    });
    Ok(())
}

#[tauri::command]
fn cancel_download(id: String, state: State<'_, AppState>) {
    if let Some((_, cancel)) = state.downloads.lock().unwrap().get(&id) {
        cancel.store(true, Ordering::Relaxed);
    }
}

#[tauri::command]
fn delete_model(id: String, state: State<'_, AppState>, app: AppHandle) -> Result<(), String> {
    let model = models::find(&id).ok_or("modelo desconhecido")?;
    models::delete(&state.shared.models_dir, model).map_err(|e| format!("{e:#}"))?;
    if state.shared.status.lock().unwrap().loaded_model.as_deref() == Some(model.id) {
        state.send(Command::Reload);
    }
    let _ = app.emit("changed", ());
    Ok(())
}

#[tauri::command]
fn request_accessibility() {
    platform::request_accessibility();
}

#[tauri::command]
fn toggle_dictation(state: State<'_, AppState>) {
    state.send(Command::Toggle);
}

#[tauri::command]
fn set_autostart(enabled: bool, app: AppHandle) -> Result<(), String> {
    let launcher = app.autolaunch();
    let result = if enabled { launcher.enable() } else { launcher.disable() };
    result.map_err(|e| e.to_string())
}

#[tauri::command]
fn history_list(query: String, state: State<'_, AppState>) -> Result<Vec<Entry>, String> {
    match state.shared.history.as_ref() {
        Some(history) => history.list(query.trim(), 200).map_err(|e| e.to_string()),
        None => Ok(Vec::new()),
    }
}

#[tauri::command]
fn history_delete(id: i64, state: State<'_, AppState>) -> Result<(), String> {
    if let Some(history) = state.shared.history.as_ref() {
        history.delete(id).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
fn history_clear(state: State<'_, AppState>) -> Result<(), String> {
    if let Some(history) = state.shared.history.as_ref() {
        history.clear().map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
fn copy_text(text: String) -> Result<(), String> {
    platform::copy_text(&text).map_err(|e| e.to_string())
}

fn status_label(status: &Status) -> String {
    match &status.phase {
        Phase::Recording => "Gravando…".into(),
        Phase::Transcribing => "Transcrevendo…".into(),
        Phase::Revising => "Revisando…".into(),
        Phase::Loading => "Carregando modelos…".into(),
        Phase::Error(message) => message.clone(),
        Phase::Idle if status.loaded_model.is_none() => "Baixe um modelo nos Ajustes".into(),
        Phase::Idle if status.standby => "Em espera (carrega no próximo ditado)".into(),
        Phase::Idle => "Pronto para ditar".into(),
    }
}

/// Primeira linha do texto, curta o bastante para caber no menu.
fn menu_excerpt(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default().trim();
    if line.chars().count() <= 48 {
        return line.to_string();
    }
    format!("{}…", line.chars().take(47).collect::<String>().trim_end())
}

/// As últimas transcrições, para o menu "Copiar recente".
fn recent_texts(state: &AppState) -> Vec<String> {
    let history = state.shared.history.as_ref().as_ref();
    let mut texts: Vec<String> = history.and_then(|h| h.list("", 5).ok()).unwrap_or_default().into_iter().map(|e| e.text).collect();
    // Com o histórico desligado, ao menos a última da sessão.
    if texts.is_empty() {
        texts.extend(state.shared.status.lock().unwrap().last_transcript.clone());
    }
    texts
}

/// O menu da bandeja é refeito a cada mudança de estado: é pequeno, e assim os submenus
/// (recentes, modelos) nunca ficam velhos.
fn tray_menu(app: &AppHandle) -> tauri::Result<Menu<Wry>> {
    let state = app.state::<AppState>();
    let status = state.shared.status.lock().unwrap().clone();
    let settings = state.shared.settings.read().unwrap().clone();
    let recording = status.phase == Phase::Recording;
    let busy = matches!(status.phase, Phase::Transcribing | Phase::Revising | Phase::Loading);

    let recent = Submenu::with_id(app, "recent", "Copiar transcrição recente", true)?;
    let texts = recent_texts(&state);
    if texts.is_empty() {
        recent.append(&MenuItem::with_id(app, "recent-empty", "Nada ditado ainda", false, None::<&str>)?)?;
    }
    for (index, text) in texts.iter().enumerate() {
        recent.append(&MenuItem::with_id(app, format!("recent:{index}"), menu_excerpt(text), true, None::<&str>)?)?;
    }

    let model = Submenu::with_id(app, "model", "Modelo ao vivo", true)?;
    for info in models::CATALOG.iter().filter(|m| m.is_speech() && models::is_downloaded(&state.shared.models_dir, m)) {
        let checked = settings.model == info.id;
        model.append(&CheckMenuItem::with_id(app, format!("model:{}", info.id), info.name, true, checked, None::<&str>)?)?;
    }
    if model.items()?.is_empty() {
        model.append(&MenuItem::with_id(app, "model-empty", "Nenhum modelo baixado", false, None::<&str>)?)?;
    }

    Menu::with_items(
        app,
        &[
            &MenuItem::with_id(app, "status", status_label(&status), false, None::<&str>)?,
            &PredefinedMenuItem::separator(app)?,
            &MenuItem::with_id(app, "toggle", if recording { "Parar ditado" } else { "Começar ditado" }, !busy, None::<&str>)?,
            &recent,
            &model,
            &PredefinedMenuItem::separator(app)?,
            &MenuItem::with_id(app, "settings", "Ajustes…", true, Some("CmdOrCtrl+,"))?,
            &MenuItem::with_id(app, "quit", "Sair do Falai", true, Some("CmdOrCtrl+Q"))?,
        ],
    )
}

/// Menu do app, visível quando os Ajustes estão abertos: dá ⌘Q, ⌘W e copiar/colar.
fn app_menu(app: &AppHandle) -> tauri::Result<Menu<Wry>> {
    let separator = || PredefinedMenuItem::separator(app);
    let falai = Submenu::with_items(
        app,
        "Falai",
        true,
        &[
            &PredefinedMenuItem::about(app, Some("Sobre o Falai"), None)?,
            &separator()?,
            &MenuItem::with_id(app, "settings", "Ajustes…", true, Some("CmdOrCtrl+,"))?,
            &separator()?,
            &PredefinedMenuItem::hide(app, Some("Ocultar o Falai"))?,
            &PredefinedMenuItem::hide_others(app, Some("Ocultar os outros"))?,
            &separator()?,
            &MenuItem::with_id(app, "quit", "Sair do Falai", true, Some("CmdOrCtrl+Q"))?,
        ],
    )?;
    let edit = Submenu::with_items(
        app,
        "Editar",
        true,
        &[
            &PredefinedMenuItem::undo(app, Some("Desfazer"))?,
            &PredefinedMenuItem::redo(app, Some("Refazer"))?,
            &separator()?,
            &PredefinedMenuItem::cut(app, Some("Recortar"))?,
            &PredefinedMenuItem::copy(app, Some("Copiar"))?,
            &PredefinedMenuItem::paste(app, Some("Colar"))?,
            &PredefinedMenuItem::select_all(app, Some("Selecionar tudo"))?,
        ],
    )?;
    let window = Submenu::with_items(
        app,
        "Janela",
        true,
        &[&PredefinedMenuItem::minimize(app, Some("Minimizar"))?, &PredefinedMenuItem::close_window(app, Some("Fechar"))?],
    )?;
    Menu::with_items(app, &[&falai, &edit, &window])
}

fn on_menu(app: &AppHandle, id: &str) {
    let state = app.state::<AppState>();
    match id {
        "toggle" => state.send(Command::Toggle),
        "settings" => windows::show_settings(app),
        "quit" => app.exit(0),
        _ => {
            if let Some(index) = id.strip_prefix("recent:").and_then(|i| i.parse::<usize>().ok()) {
                if let Some(text) = recent_texts(&state).get(index) {
                    let _ = platform::copy_text(text);
                }
            } else if let Some(model) = id.strip_prefix("model:") {
                let mut new = state.shared.settings.read().unwrap().clone();
                new.model = model.to_string();
                if let Err(error) = apply_settings(&state, app, new) {
                    log::warn!("não consegui trocar o modelo: {error}");
                }
            }
        }
    }
}

fn setup_tray(app: &AppHandle) -> tauri::Result<()> {
    let tray = TrayIconBuilder::with_id("main")
        .icon(Image::from_bytes(include_bytes!("../icons/tray.png"))?)
        .icon_as_template(true)
        .tooltip("Falai")
        .menu(&tray_menu(app)?)
        .show_menu_on_left_click(true)
        .build(app)?;

    let refresh = {
        let app = app.clone();
        move |_| match tray_menu(&app) {
            Ok(menu) => {
                let _ = tray.set_menu(Some(menu));
            }
            Err(error) => log::warn!("menu da bandeja: {error}"),
        }
    };
    app.listen("status", refresh.clone());
    app.listen("changed", refresh);
    Ok(())
}

pub fn run() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_autostart::init(MacosLauncher::LaunchAgent, None))
        .invoke_handler(tauri::generate_handler![
            get_state,
            update_settings,
            download_model,
            cancel_download,
            delete_model,
            request_accessibility,
            toggle_dictation,
            set_autostart,
            history_list,
            history_delete,
            history_clear,
            copy_text
        ])
        .setup(|app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);

            let handle = app.handle().clone();
            let config_dir = app.path().app_config_dir()?;
            let data_dir = app.path().app_data_dir()?;
            let models_dir = data_dir.join("models");
            std::fs::create_dir_all(&models_dir)?;
            let vad_model = app.path().resolve("resources/silero_vad.onnx", tauri::path::BaseDirectory::Resource)?;
            let history = History::open(&data_dir.join("history.sqlite3"))
                .inspect_err(|e| log::error!("histórico indisponível: {e:#}"))
                .ok();
            let settings = Settings::load(&config_dir);
            let model_ready = models::find(&settings.model).is_some_and(|m| models::is_downloaded(&models_dir, m));

            let shared = Shared {
                app: handle.clone(),
                settings: Arc::new(RwLock::new(settings.clone())),
                status: Arc::new(Mutex::new(Status {
                    phase: Phase::Idle,
                    loaded_model: None,
                    standby: false,
                    last_transcript: None,
                })),
                models_dir,
                vad_model,
                hotkey: Arc::default(),
                history: Arc::new(history),
                config_dir: config_dir.clone(),
                learn_generation: Arc::default(),
            };

            // A bandeja e as janelas precisam existir antes da thread do ditado emitir estado.
            app.manage(AppState {
                shared: shared.clone(),
                commands: Mutex::new(std::sync::mpsc::channel().0),
                config_dir,
                downloads: Mutex::default(),
                download_error: Mutex::default(),
            });
            windows::create_overlay(&handle)?;
            setup_tray(&handle)?;
            handle.set_menu(app_menu(&handle)?)?;
            handle.on_menu_event(|app, event| on_menu(app, event.id().as_ref()));

            let commands = dictation::spawn(shared.clone());
            *app.state::<AppState>().commands.lock().unwrap() = commands.clone();

            let hotkey_commands = Mutex::new(commands);
            let hotkey = Hotkey::start(settings.bindings(), move |action, event| {
                let command = match event {
                    HotkeyEvent::Begin => Command::Begin(action),
                    HotkeyEvent::End => Command::End(action),
                    HotkeyEvent::Cancel => Command::Cancel,
                };
                let _ = hotkey_commands.lock().unwrap().send(command);
            });
            *shared.hotkey.lock().unwrap() = Some(hotkey);

            if !model_ready || !platform::has_accessibility() {
                windows::show_settings(&handle);
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("erro ao iniciar o Falai");

    app.run(|app, event| match event {
        // Fechar os Ajustes não encerra o app: ele vive na bandeja.
        RunEvent::ExitRequested { code: None, api, .. } => api.prevent_exit(),
        // O whisper.cpp e o llama.cpp trazem cada um sua cópia da ggml; os destrutores
        // estáticos da GPU delas abortam ao sair ("rsets->data count == 0") e o macOS
        // mostra o aviso de crash. Tudo já foi salvo a essa altura, então sai sem eles.
        RunEvent::Exit => {
            unsafe extern "C" {
                fn _exit(code: i32) -> !;
            }
            unsafe { _exit(0) }
        }
        // Abrir o app de novo (Finder, Spotlight) com ele rodando mostra os Ajustes.
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { .. } => windows::show_settings(app),
        _ => {}
    });
}

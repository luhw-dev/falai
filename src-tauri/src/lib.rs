//! App Falai: bandeja, tecla global, janelas e comandos da interface. O trabalho pesado
//! (áudio e inferência) fica em `falai-core` e na thread de [`dictation`].

mod dictation;
mod hotkey;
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
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, Listener, Manager, RunEvent, State};

use dictation::{Command, Phase, Shared, Status};
use hotkey::{Hotkey, HotkeyEvent};
use settings::{LANGUAGES, LanguageOption, Settings};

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
    accessibility: bool,
    download_error: Option<String>,
    platform: &'static str,
}

#[tauri::command]
fn get_state(state: State<'_, AppState>) -> StateView {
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
        accessibility: platform::has_accessibility(),
        download_error: state.download_error.lock().unwrap().clone(),
        platform: std::env::consts::OS,
    }
}

#[tauri::command]
fn update_settings(new: Settings, state: State<'_, AppState>, app: AppHandle) -> Result<(), String> {
    let old = std::mem::replace(&mut *state.shared.settings.write().unwrap(), new.clone());
    new.save(&state.config_dir).map_err(|e| e.to_string())?;

    if old.trigger != new.trigger {
        if let Some(hotkey) = &*state.shared.hotkey.lock().unwrap() {
            hotkey.set_trigger(new.trigger);
        }
    }
    // A língua entra na configuração do Whisper, que só é lida ao carregar.
    if old.model != new.model || old.whisper_language() != new.whisper_language() {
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

fn status_label(status: &Status) -> String {
    match &status.phase {
        Phase::Recording => "Gravando…".into(),
        Phase::Transcribing => "Transcrevendo…".into(),
        Phase::Loading => "Carregando modelo…".into(),
        Phase::Error(message) => message.clone(),
        Phase::Idle => match status.loaded_model.as_deref().and_then(models::find) {
            Some(model) => format!("Pronto · {}", model.name),
            None => "Nenhum modelo pronto".into(),
        },
    }
}

fn setup_tray(app: &AppHandle) -> tauri::Result<()> {
    let status_item = MenuItem::with_id(app, "status", "Iniciando…", false, None::<&str>)?;
    let toggle = MenuItem::with_id(app, "toggle", "Começar ditado", true, None::<&str>)?;
    let copy_last = MenuItem::with_id(app, "copy-last", "Copiar última transcrição", false, None::<&str>)?;
    let settings = MenuItem::with_id(app, "settings", "Ajustes…", true, Some("CmdOrCtrl+,"))?;
    let quit = MenuItem::with_id(app, "quit", "Sair do Falai", true, Some("CmdOrCtrl+Q"))?;
    let menu = Menu::with_items(
        app,
        &[
            &status_item,
            &PredefinedMenuItem::separator(app)?,
            &toggle,
            &copy_last,
            &PredefinedMenuItem::separator(app)?,
            &settings,
            &quit,
        ],
    )?;

    TrayIconBuilder::with_id("main")
        .icon(Image::from_bytes(include_bytes!("../icons/tray.png"))?)
        .icon_as_template(true)
        .tooltip("Falai")
        .menu(&menu)
        .show_menu_on_left_click(true)
        .on_menu_event(|app, event| {
            let state = app.state::<AppState>();
            match event.id().as_ref() {
                "toggle" => state.send(Command::Toggle),
                "copy-last" => {
                    if let Some(text) = state.shared.status.lock().unwrap().last_transcript.clone() {
                        let _ = platform::copy_text(&text);
                    }
                }
                "settings" => windows::show_settings(app),
                "quit" => app.exit(0),
                _ => {}
            }
        })
        .build(app)?;

    // O menu acompanha o estado do ditado.
    let handle = app.clone();
    app.listen("status", move |_| {
        let status = handle.state::<AppState>().shared.status.lock().unwrap().clone();
        let _ = status_item.set_text(status_label(&status));
        let _ = toggle.set_text(if status.phase == Phase::Recording { "Parar ditado" } else { "Começar ditado" });
        let _ = toggle.set_enabled(status.phase != Phase::Transcribing);
        let _ = copy_last.set_enabled(status.last_transcript.is_some());
    });
    Ok(())
}

pub fn run() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let app = tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            get_state,
            update_settings,
            download_model,
            cancel_download,
            delete_model,
            request_accessibility,
            toggle_dictation
        ])
        .setup(|app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);

            let handle = app.handle().clone();
            let config_dir = app.path().app_config_dir()?;
            let models_dir = app.path().app_data_dir()?.join("models");
            std::fs::create_dir_all(&models_dir)?;
            let settings = Settings::load(&config_dir);
            let model_ready = models::find(&settings.model).is_some_and(|m| models::is_downloaded(&models_dir, m));

            let shared = Shared {
                app: handle.clone(),
                settings: Arc::new(RwLock::new(settings.clone())),
                status: Arc::new(Mutex::new(Status { phase: Phase::Idle, loaded_model: None, last_transcript: None })),
                models_dir,
                hotkey: Arc::default(),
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

            let commands = dictation::spawn(shared.clone());
            *app.state::<AppState>().commands.lock().unwrap() = commands.clone();

            let hotkey_commands = Mutex::new(commands);
            let hotkey = Hotkey::start(settings.trigger, move |event| {
                let command = match event {
                    HotkeyEvent::Begin => Command::Begin,
                    HotkeyEvent::End => Command::End,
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

    app.run(|_, event| {
        // Fechar os Ajustes não encerra o app: ele vive na bandeja.
        if let RunEvent::ExitRequested { code: None, api, .. } = event {
            api.prevent_exit();
        }
    });
}

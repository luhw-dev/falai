//! Janelas: o indicador flutuante (sempre criado, aparece só durante o ditado) e os Ajustes.

use tauri::{
    AppHandle, Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
};

use crate::dictation::Phase;

const OVERLAY: &str = "overlay";
const SETTINGS: &str = "settings";
/// Tamanho máximo do cartão de prévia. A janela é transparente e o cartão cresce dentro
/// dela, ancorado embaixo, para a animação não depender de redimensionar a janela.
const OVERLAY_SIZE: (f64, f64) = (480.0, 150.0);

pub fn create_overlay(app: &AppHandle) -> tauri::Result<()> {
    let window = WebviewWindowBuilder::new(app, OVERLAY, WebviewUrl::App("overlay.html".into()))
        .title("Falai")
        .inner_size(OVERLAY_SIZE.0, OVERLAY_SIZE.1)
        .transparent(true)
        .decorations(false)
        .shadow(false)
        .resizable(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .visible_on_all_workspaces(true)
        // Não pode roubar o foco: o texto é colado no app que estava em uso.
        .focused(false)
        .focusable(false)
        .visible(false)
        .build()?;
    window.set_ignore_cursor_events(true)?;
    Ok(())
}

/// Mostra o indicador enquanto há algo para ver e o esconde no ocioso.
pub fn sync_overlay(app: &AppHandle, phase: &Phase) {
    let Some(window) = app.get_webview_window(OVERLAY) else { return };
    match phase {
        Phase::Recording | Phase::Transcribing | Phase::Revising | Phase::Error(_) => {
            if !window.is_visible().unwrap_or(false) {
                position_overlay(app, &window);
                let _ = window.show();
            }
        }
        Phase::Idle | Phase::Loading => {
            let _ = window.hide();
        }
    }
}

/// Centraliza na parte de baixo da tela onde está o mouse.
fn position_overlay(app: &AppHandle, window: &WebviewWindow) {
    let cursor = app.cursor_position().ok();
    let monitors = app.available_monitors().unwrap_or_default();
    let monitor = cursor
        .and_then(|c| {
            monitors.iter().find(|m| {
                let (p, s) = (m.position(), m.size());
                c.x >= p.x as f64 && c.x < (p.x + s.width as i32) as f64 && c.y >= p.y as f64 && c.y < (p.y + s.height as i32) as f64
            })
        })
        .cloned()
        .or_else(|| app.primary_monitor().ok().flatten());
    let Some(monitor) = monitor else { return };

    let scale = monitor.scale_factor();
    let area = monitor.work_area();
    let size = PhysicalSize::new((OVERLAY_SIZE.0 * scale) as u32, (OVERLAY_SIZE.1 * scale) as u32);
    let x = area.position.x + (area.size.width as i32 - size.width as i32) / 2;
    let y = area.position.y + area.size.height as i32 - size.height as i32;
    let _ = window.set_size(size);
    let _ = window.set_position(PhysicalPosition::new(x, y));
}

pub fn show_settings(app: &AppHandle) {
    // Com os Ajustes abertos o Falai vira um app comum (Dock e ⌘Tab); fechados, volta a
    // viver só na barra de menus.
    set_regular(app, true);
    if let Some(window) = app.get_webview_window(SETTINGS) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        return;
    }
    let builder = WebviewWindowBuilder::new(app, SETTINGS, WebviewUrl::App("settings.html".into()))
        .title("Ajustes do Falai")
        .inner_size(760.0, 580.0)
        .min_inner_size(640.0, 460.0)
        .center();
    // Barra de título embutida sobre a barra lateral translúcida, como nos Ajustes do Sistema.
    #[cfg(target_os = "macos")]
    let builder = builder
        .title_bar_style(tauri::TitleBarStyle::Overlay)
        .hidden_title(true)
        .traffic_light_position(tauri::LogicalPosition::new(18.0, 22.0))
        .transparent(true)
        .effects(
            tauri::window::EffectsBuilder::new()
                .effect(tauri::window::Effect::Sidebar)
                .state(tauri::window::EffectState::FollowsWindowActiveState)
                .build(),
        );
    match builder.build() {
        Ok(window) => {
            let handle = app.clone();
            window.on_window_event(move |event| {
                if matches!(event, tauri::WindowEvent::Destroyed) {
                    set_regular(&handle, false);
                }
            });
            let _ = window.set_focus();
        }
        Err(error) => log::error!("não consegui abrir os Ajustes: {error}"),
    }
}

fn set_regular(app: &AppHandle, regular: bool) {
    #[cfg(target_os = "macos")]
    {
        let policy = if regular { tauri::ActivationPolicy::Regular } else { tauri::ActivationPolicy::Accessory };
        let _ = app.set_activation_policy(policy);
        if regular {
            let _ = app.show();
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (app, regular);
}

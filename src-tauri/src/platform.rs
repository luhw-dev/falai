//! O que muda por sistema além da tecla: permissões, colar no cursor e sons.

use std::thread;
use std::time::Duration;

use anyhow::Result;

/// Coloca o texto na área de transferência e simula o atalho de colar no app em foco.
/// O conteúdo anterior (só texto) volta logo depois.
pub fn insert_text(text: &str) -> Result<()> {
    let mut clipboard = arboard::Clipboard::new()?;
    let previous = clipboard.get_text().ok();
    clipboard.set_text(text)?;

    if !has_accessibility() {
        // Sem permissão não dá para simular o atalho; o texto fica copiado.
        return Ok(());
    }
    paste_shortcut()?;

    // O app de destino lê a área de transferência de forma assíncrona; restaurar cedo
    // demais faz ele colar o conteúdo antigo.
    thread::sleep(Duration::from_millis(300));
    if let Some(previous) = previous {
        clipboard.set_text(previous)?;
    }
    Ok(())
}

pub fn copy_text(text: &str) -> Result<()> {
    arboard::Clipboard::new()?.set_text(text)?;
    Ok(())
}

#[derive(Clone, Copy)]
pub enum Sound {
    Start,
    Stop,
}

#[cfg(target_os = "macos")]
mod imp {
    use anyhow::{Result, anyhow};
    use core_foundation::base::TCFType;
    use core_foundation::boolean::CFBoolean;
    use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
    use core_foundation::string::CFString;
    use core_graphics::event::{CGEvent, CGEventFlags, CGEventTapLocation};
    use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};

    use super::Sound;

    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        fn AXIsProcessTrusted() -> bool;
        fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> bool;
    }

    pub fn has_accessibility() -> bool {
        unsafe { AXIsProcessTrusted() }
    }

    pub fn request_accessibility() {
        // Valor de kAXTrustedCheckOptionPrompt.
        let options = CFDictionary::from_CFType_pairs(&[(
            CFString::new("AXTrustedCheckOptionPrompt").as_CFType(),
            CFBoolean::true_value().as_CFType(),
        )]);
        unsafe { AXIsProcessTrustedWithOptions(options.as_concrete_TypeRef()) };
    }

    pub fn paste_shortcut() -> Result<()> {
        const V_KEY: u16 = 9;
        let source = CGEventSource::new(CGEventSourceStateID::CombinedSessionState)
            .map_err(|_| anyhow!("CGEventSource indisponível"))?;
        for down in [true, false] {
            let event = CGEvent::new_keyboard_event(source.clone(), V_KEY, down)
                .map_err(|_| anyhow!("não consegui criar o evento de teclado"))?;
            // Flags explícitas: a tecla gatilho (ex.: Option) pode ainda estar apertada.
            event.set_flags(CGEventFlags::CGEventFlagCommand);
            event.post(CGEventTapLocation::HID);
        }
        Ok(())
    }

    pub fn play(sound: Sound) {
        let name = match sound {
            Sound::Start => "Tink",
            Sound::Stop => "Pop",
        };
        let _ = std::process::Command::new("afplay")
            .arg(format!("/System/Library/Sounds/{name}.aiff"))
            .spawn();
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use anyhow::{Result, bail};

    use super::Sound;

    pub fn has_accessibility() -> bool {
        true
    }

    pub fn request_accessibility() {}

    pub fn paste_shortcut() -> Result<()> {
        bail!("colar automático ainda não implementado nesta plataforma; o texto ficou copiado")
    }

    pub fn play(_: Sound) {}
}

pub use imp::{has_accessibility, play, request_accessibility};
use imp::paste_shortcut;

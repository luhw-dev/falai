//! O que muda por sistema além da tecla: permissões, app em foco, texto selecionado,
//! área de transferência, colar no cursor e sons.

use std::thread;
use std::time::Duration;

use anyhow::Result;

/// Marca nos eventos de teclado que o próprio Falai posta (⌘C, ⌘V), para a escuta da
/// tecla global não tratá-los como um atalho apertado pela pessoa.
pub const SYNTHETIC_EVENT_TAG: i64 = 0x4641_4C41; // "FALA"

/// App em primeiro plano, para escolher o modo do texto.
#[derive(Clone, Debug, Default)]
pub struct FrontApp {
    pub bundle_id: String,
    pub name: String,
}

/// Coloca o texto no app em foco simulando o atalho de colar, e devolve a área de
/// transferência ao que era antes (inclusive imagens e arquivos).
pub fn insert_text(text: &str) -> Result<()> {
    let snapshot = imp::clipboard_snapshot();
    arboard::Clipboard::new()?.set_text(text)?;

    if !has_accessibility() {
        // Sem permissão não dá para simular o atalho; o texto fica copiado.
        return Ok(());
    }
    imp::post_shortcut(imp::Shortcut::Paste)?;

    // O app de destino lê a área de transferência de forma assíncrona; restaurar cedo
    // demais faz ele colar o conteúdo antigo.
    thread::sleep(Duration::from_millis(300));
    imp::clipboard_restore(snapshot);
    Ok(())
}

pub fn copy_text(text: &str) -> Result<()> {
    arboard::Clipboard::new()?.set_text(text)?;
    Ok(())
}

/// Texto selecionado no app em foco: primeiro pela Acessibilidade, que não mexe em nada;
/// se o app não expõe (navegadores, Electron), simula ⌘C e restaura a área de transferência.
pub fn selected_text() -> Option<String> {
    if let Some(text) = imp::accessibility_selected_text().filter(|t| !t.trim().is_empty()) {
        return Some(text);
    }
    if !has_accessibility() {
        return None;
    }
    let snapshot = imp::clipboard_snapshot();
    let before = imp::clipboard_change_count();
    imp::post_shortcut(imp::Shortcut::Copy).ok()?;
    let mut copied = None;
    for _ in 0..10 {
        thread::sleep(Duration::from_millis(30));
        if imp::clipboard_change_count() != before {
            copied = arboard::Clipboard::new().ok()?.get_text().ok();
            break;
        }
    }
    imp::clipboard_restore(snapshot);
    copied.filter(|t| !t.trim().is_empty())
}

#[derive(Clone, Copy)]
pub enum Sound {
    Start,
    Stop,
}

#[cfg(target_os = "macos")]
mod imp {
    use std::ffi::c_void;

    use anyhow::{Result, anyhow};
    use core_foundation::base::{CFRelease, CFTypeRef, TCFType};
    use core_foundation::boolean::CFBoolean;
    use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
    use core_foundation::string::{CFString, CFStringGetTypeID, CFStringRef};
    use core_graphics::event::{CGEvent, CGEventFlags, CGEventTapLocation, EventField};
    use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
    use objc2::rc::Retained;
    use objc2::runtime::ProtocolObject;
    use objc2_app_kit::{NSPasteboard, NSPasteboardItem, NSWorkspace};
    use objc2_foundation::{NSArray, NSData, NSString};

    use super::{FrontApp, SYNTHETIC_EVENT_TAG, Sound};

    type AXUIElementRef = *const c_void;

    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        fn AXIsProcessTrusted() -> bool;
        fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> bool;
        fn AXUIElementCreateSystemWide() -> AXUIElementRef;
        fn AXUIElementCopyAttributeValue(element: AXUIElementRef, attribute: CFStringRef, value: *mut CFTypeRef) -> i32;
        fn CFGetTypeID(cf: CFTypeRef) -> usize;
        fn CFEqual(a: CFTypeRef, b: CFTypeRef) -> u8;
    }

    /// Campo de texto em foco, lido pela Acessibilidade (para aprender com as correções).
    pub struct Field(AXUIElementRef);

    // Elementos AX são objetos CF imutáveis; consultar de outra thread é seguro.
    unsafe impl Send for Field {}

    impl Drop for Field {
        fn drop(&mut self) {
            unsafe { CFRelease(self.0) };
        }
    }

    impl Field {
        fn focused_element() -> Option<AXUIElementRef> {
            unsafe {
                let system = AXUIElementCreateSystemWide();
                let focused = copy_attribute(system, "AXFocusedUIElement");
                CFRelease(system);
                focused
            }
        }

        /// `None` sem foco ou num campo de senha (nunca lido).
        pub fn focused() -> Option<Self> {
            let field = Self(Self::focused_element()?);
            let secure = |name| field.string(name).is_some_and(|v| v == "AXSecureTextField");
            (!secure("AXRole") && !secure("AXSubrole")).then_some(field)
        }

        fn string(&self, name: &str) -> Option<String> {
            unsafe {
                let value = copy_attribute(self.0, name)?;
                if CFGetTypeID(value) != CFStringGetTypeID() as usize {
                    CFRelease(value);
                    return None;
                }
                Some(CFString::wrap_under_create_rule(value as CFStringRef).to_string())
            }
        }

        pub fn value(&self) -> Option<String> {
            self.string("AXValue")
        }

        pub fn is_focused(&self) -> bool {
            let Some(now) = Self::focused_element() else { return false };
            let same = unsafe { CFEqual(self.0, now) } != 0;
            unsafe { CFRelease(now) };
            same
        }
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

    pub fn front_app() -> FrontApp {
        let app = NSWorkspace::sharedWorkspace().frontmostApplication();
        FrontApp {
            bundle_id: app.as_ref().and_then(|a| a.bundleIdentifier()).map(|s| s.to_string()).unwrap_or_default(),
            name: app.as_ref().and_then(|a| a.localizedName()).map(|s| s.to_string()).unwrap_or_default(),
        }
    }

    /// Lê um atributo AX; o chamador libera o valor devolvido.
    unsafe fn copy_attribute(element: AXUIElementRef, name: &str) -> Option<CFTypeRef> {
        let attribute = CFString::new(name);
        let mut value: CFTypeRef = std::ptr::null();
        let status = unsafe { AXUIElementCopyAttributeValue(element, attribute.as_concrete_TypeRef(), &mut value) };
        (status == 0 && !value.is_null()).then_some(value)
    }

    pub fn accessibility_selected_text() -> Option<String> {
        unsafe {
            let system = AXUIElementCreateSystemWide();
            let focused = copy_attribute(system, "AXFocusedUIElement");
            CFRelease(system);
            let focused = focused?;
            let selected = copy_attribute(focused, "AXSelectedText");
            CFRelease(focused);
            let selected = selected?;
            if CFGetTypeID(selected) != CFStringGetTypeID() as usize {
                CFRelease(selected);
                return None;
            }
            Some(CFString::wrap_under_create_rule(selected as CFStringRef).to_string())
        }
    }

    pub enum Shortcut {
        Copy,
        Paste,
    }

    pub fn post_shortcut(shortcut: Shortcut) -> Result<()> {
        let key: u16 = match shortcut {
            Shortcut::Copy => 8,
            Shortcut::Paste => 9,
        };
        let source = CGEventSource::new(CGEventSourceStateID::CombinedSessionState)
            .map_err(|_| anyhow!("CGEventSource indisponível"))?;
        for down in [true, false] {
            let event = CGEvent::new_keyboard_event(source.clone(), key, down)
                .map_err(|_| anyhow!("não consegui criar o evento de teclado"))?;
            // Flags explícitas: a tecla gatilho (ex.: Option) pode ainda estar apertada.
            event.set_flags(CGEventFlags::CGEventFlagCommand);
            event.set_integer_value_field(EventField::EVENT_SOURCE_USER_DATA, SYNTHETIC_EVENT_TAG);
            event.post(CGEventTapLocation::HID);
        }
        Ok(())
    }

    /// Conteúdo completo da área de transferência: cada item com todos os seus tipos.
    pub type Snapshot = Vec<Vec<(String, Vec<u8>)>>;

    pub fn clipboard_snapshot() -> Snapshot {
        let pasteboard = NSPasteboard::generalPasteboard();
        let Some(items) = pasteboard.pasteboardItems() else { return Vec::new() };
        items
            .iter()
            .map(|item| {
                item.types()
                    .iter()
                    .filter_map(|kind| Some((kind.to_string(), item.dataForType(&kind)?.to_vec())))
                    .collect()
            })
            .collect()
    }

    pub fn clipboard_restore(snapshot: Snapshot) {
        let pasteboard = NSPasteboard::generalPasteboard();
        pasteboard.clearContents();
        if snapshot.is_empty() {
            return;
        }
        let items: Vec<Retained<ProtocolObject<_>>> = snapshot
            .into_iter()
            .map(|entries| {
                let item = NSPasteboardItem::new();
                for (kind, bytes) in entries {
                    item.setData_forType(&NSData::from_vec(bytes), &NSString::from_str(&kind));
                }
                ProtocolObject::from_retained(item)
            })
            .collect();
        pasteboard.writeObjects(&NSArray::from_retained_slice(&items));
    }

    pub fn clipboard_change_count() -> isize {
        NSPasteboard::generalPasteboard().changeCount()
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

    use super::{FrontApp, Sound};

    pub fn has_accessibility() -> bool {
        true
    }

    pub fn request_accessibility() {}

    pub fn front_app() -> FrontApp {
        FrontApp::default()
    }

    pub fn accessibility_selected_text() -> Option<String> {
        None
    }

    pub struct Field;

    impl Field {
        pub fn focused() -> Option<Self> {
            None
        }

        pub fn value(&self) -> Option<String> {
            None
        }

        pub fn is_focused(&self) -> bool {
            false
        }
    }

    pub enum Shortcut {
        Copy,
        Paste,
    }

    pub fn post_shortcut(_: Shortcut) -> Result<()> {
        bail!("atalhos simulados ainda não implementados nesta plataforma; o texto ficou copiado")
    }

    pub type Snapshot = ();

    pub fn clipboard_snapshot() -> Snapshot {}

    pub fn clipboard_restore(_: Snapshot) {}

    pub fn clipboard_change_count() -> isize {
        0
    }

    pub fn play(_: Sound) {}
}

pub use imp::{Field, front_app, has_accessibility, play, request_accessibility};

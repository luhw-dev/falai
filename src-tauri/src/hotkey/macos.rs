//! Escuta do teclado no macOS via `CGEventTap` só de leitura.
//!
//! Só olhamos `flagsChanged` e `keyDown` e nunca traduzimos teclas para texto: as APIs de
//! layout (TSM) exigem a thread principal e derrubam o app se chamadas daqui.

use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use core_foundation::runloop::CFRunLoop;
use core_graphics::event::{
    CGEventFlags, CGEventTap, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement, CGEventType,
    CallbackResult, EventField,
};

use super::{RawKey, Trigger};

const ESCAPE: i64 = 53;

fn key_code(trigger: Trigger) -> i64 {
    match trigger {
        Trigger::RightOption => 61,
        Trigger::RightCommand => 54,
        Trigger::RightControl => 62,
        Trigger::Function => 63,
    }
}

fn flag(trigger: Trigger) -> CGEventFlags {
    match trigger {
        Trigger::RightOption => CGEventFlags::CGEventFlagAlternate,
        Trigger::RightCommand => CGEventFlags::CGEventFlagCommand,
        Trigger::RightControl => CGEventFlags::CGEventFlagControl,
        Trigger::Function => CGEventFlags::CGEventFlagSecondaryFn,
    }
}

pub fn listen(trigger: Arc<Mutex<Trigger>>, handle: impl Fn(RawKey) + Send + 'static) {
    thread::Builder::new()
        .name("falai-hotkey".into())
        .spawn(move || {
            // A criação do tap falha até o app ter permissão de Acessibilidade; tentamos de
            // novo em silêncio até a pessoa conceder.
            loop {
                let result = CGEventTap::with_enabled(
                    CGEventTapLocation::Session,
                    CGEventTapPlacement::TailAppendEventTap,
                    CGEventTapOptions::ListenOnly,
                    vec![CGEventType::FlagsChanged, CGEventType::KeyDown],
                    |_, event_type, event| {
                        let code = event.get_integer_value_field(EventField::KEYBOARD_EVENT_KEYCODE);
                        let current = *trigger.lock().unwrap();
                        match event_type {
                            CGEventType::FlagsChanged if code == key_code(current) => {
                                handle(RawKey::Trigger { pressed: event.get_flags().contains(flag(current)) });
                            }
                            CGEventType::KeyDown if code == ESCAPE => handle(RawKey::Escape),
                            CGEventType::KeyDown => handle(RawKey::Other),
                            _ => {}
                        }
                        CallbackResult::Keep
                    },
                    CFRunLoop::run_current,
                );
                if result.is_ok() {
                    log::warn!("o run loop da tecla global terminou; reiniciando");
                }
                thread::sleep(Duration::from_secs(2));
            }
        })
        .expect("não consegui criar a thread da tecla global");
}

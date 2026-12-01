//! Escuta do teclado no macOS via `CGEventTap` só de leitura.
//!
//! Só olhamos `flagsChanged` e `keyDown` e nunca traduzimos teclas para texto: as APIs de
//! layout (TSM) exigem a thread principal e derrubam o app se chamadas daqui.

use std::thread;
use std::time::Duration;

use core_foundation::runloop::CFRunLoop;
use core_graphics::event::{
    CGEventFlags, CGEventTap, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement, CGEventType,
    CallbackResult, EventField,
};

use super::{RawKey, Trigger};
use crate::platform::SYNTHETIC_EVENT_TAG;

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

pub fn listen(handle: impl Fn(RawKey) + Send + 'static) {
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
                        if event.get_integer_value_field(EventField::EVENT_SOURCE_USER_DATA) == SYNTHETIC_EVENT_TAG {
                            return CallbackResult::Keep;
                        }
                        let code = event.get_integer_value_field(EventField::KEYBOARD_EVENT_KEYCODE);
                        let trigger = Trigger::ALL.into_iter().find(|t| key_code(*t) == code);
                        match (event_type, trigger) {
                            (CGEventType::FlagsChanged, Some(trigger)) => {
                                handle(RawKey::Trigger { trigger, pressed: event.get_flags().contains(flag(trigger)) });
                            }
                            (CGEventType::KeyDown, _) if code == ESCAPE => handle(RawKey::Escape),
                            (CGEventType::KeyDown, _) => handle(RawKey::Other),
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

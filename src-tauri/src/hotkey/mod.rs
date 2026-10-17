//! Tecla gatilho global.
//!
//! A lógica (segurar, toque rápido, atalho acidental, Esc) é a mesma em todo sistema e fica
//! aqui. Cada plataforma só traduz eventos do teclado em [`RawKey`].
//!
//! Segurar e soltar = push-to-talk. Um toque rápido liga o modo mãos livres, e o próximo
//! toque encerra. Se outra tecla for apertada junto (um atalho, um acento), o ditado é
//! descartado em vez de transcrito.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

#[cfg(target_os = "macos")]
mod macos;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Trigger {
    #[default]
    RightOption,
    RightCommand,
    RightControl,
    Function,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotkeyEvent {
    Begin,
    End,
    Cancel,
}

/// O que a camada de plataforma reporta.
#[derive(Clone, Copy, Debug)]
pub enum RawKey {
    /// A tecla gatilho mudou de estado.
    Trigger { pressed: bool },
    Escape,
    /// Qualquer outra tecla apertada.
    Other,
}

const HOLD_THRESHOLD: Duration = Duration::from_millis(350);

#[derive(Default)]
struct Machine {
    is_down: bool,
    pressed_at: Option<Instant>,
    hands_free: bool,
    active: bool,
    used_in_chord: bool,
}

impl Machine {
    fn handle(&mut self, key: RawKey) -> Option<HotkeyEvent> {
        match key {
            RawKey::Trigger { pressed: true } if !self.is_down => {
                self.is_down = true;
                self.used_in_chord = false;
                self.pressed_at = Some(Instant::now());
                if self.hands_free {
                    self.hands_free = false;
                    self.active = false;
                    Some(HotkeyEvent::End)
                } else if !self.active {
                    self.active = true;
                    Some(HotkeyEvent::Begin)
                } else {
                    None
                }
            }
            RawKey::Trigger { pressed: false } if self.is_down => {
                self.is_down = false;
                if !self.active {
                    return None;
                }
                let held = self.pressed_at.map_or(Duration::ZERO, |t| t.elapsed());
                if self.used_in_chord {
                    self.active = false;
                    Some(HotkeyEvent::Cancel)
                } else if held < HOLD_THRESHOLD {
                    self.hands_free = true;
                    None
                } else {
                    self.active = false;
                    Some(HotkeyEvent::End)
                }
            }
            RawKey::Escape if self.active => {
                *self = Machine::default();
                Some(HotkeyEvent::Cancel)
            }
            RawKey::Other if self.active && self.is_down => {
                self.used_in_chord = true;
                None
            }
            _ => None,
        }
    }
}

#[derive(Clone)]
pub struct Hotkey {
    machine: Arc<Mutex<Machine>>,
    trigger: Arc<Mutex<Trigger>>,
}

impl Hotkey {
    /// Começa a escutar o teclado. `on_event` roda na thread do listener.
    pub fn start(trigger: Trigger, on_event: impl Fn(HotkeyEvent) + Send + 'static) -> Self {
        let hotkey = Self {
            machine: Arc::default(),
            trigger: Arc::new(Mutex::new(trigger)),
        };
        let machine = hotkey.machine.clone();
        let handle = move |key: RawKey| {
            let event = machine.lock().unwrap().handle(key);
            if let Some(event) = event {
                on_event(event);
            }
        };

        #[cfg(target_os = "macos")]
        macos::listen(hotkey.trigger.clone(), handle);
        #[cfg(not(target_os = "macos"))]
        {
            let _ = handle;
            log::warn!("tecla global ainda não implementada nesta plataforma; use o menu da bandeja");
        }
        hotkey
    }

    pub fn set_trigger(&self, trigger: Trigger) {
        *self.trigger.lock().unwrap() = trigger;
    }

    /// Volta ao estado ocioso quando o ditado termina por outro caminho (menu, erro).
    pub fn reset(&self) {
        *self.machine.lock().unwrap() = Machine::default();
    }

    /// Ditado começou pelo menu: o próximo toque na tecla deve encerrar.
    pub fn enter_hands_free(&self) {
        *self.machine.lock().unwrap() = Machine { hands_free: true, active: true, ..Machine::default() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(m: &mut Machine, pressed: bool) -> Option<HotkeyEvent> {
        m.handle(RawKey::Trigger { pressed })
    }

    #[test]
    fn hold_is_push_to_talk() {
        let mut m = Machine::default();
        assert_eq!(press(&mut m, true), Some(HotkeyEvent::Begin));
        m.pressed_at = Some(Instant::now() - Duration::from_secs(1));
        assert_eq!(press(&mut m, false), Some(HotkeyEvent::End));
    }

    #[test]
    fn quick_tap_toggles_hands_free() {
        let mut m = Machine::default();
        assert_eq!(press(&mut m, true), Some(HotkeyEvent::Begin));
        assert_eq!(press(&mut m, false), None);
        assert_eq!(press(&mut m, true), Some(HotkeyEvent::End));
        assert_eq!(press(&mut m, false), None);
    }

    #[test]
    fn chord_cancels() {
        let mut m = Machine::default();
        press(&mut m, true);
        m.handle(RawKey::Other);
        assert_eq!(press(&mut m, false), Some(HotkeyEvent::Cancel));
    }

    #[test]
    fn escape_cancels_hands_free() {
        let mut m = Machine::default();
        press(&mut m, true);
        press(&mut m, false);
        assert_eq!(m.handle(RawKey::Escape), Some(HotkeyEvent::Cancel));
        assert_eq!(press(&mut m, true), Some(HotkeyEvent::Begin));
    }
}

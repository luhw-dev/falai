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

/// O que cada tecla gatilho faz.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Ditado normal: o texto é colado no cursor.
    Dictate,
    /// A fala é uma instrução aplicada ao texto selecionado (ou um pedido de texto novo).
    Edit,
}

/// Teclas configuradas. A de edição é opcional e precisa ser diferente da de ditado.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bindings {
    pub dictate: Trigger,
    pub edit: Option<Trigger>,
}

impl Bindings {
    pub fn action_for(&self, trigger: Trigger) -> Option<Action> {
        if trigger == self.dictate {
            Some(Action::Dictate)
        } else if self.edit == Some(trigger) {
            Some(Action::Edit)
        } else {
            None
        }
    }
}

/// O que a camada de plataforma reporta.
#[derive(Clone, Copy, Debug)]
pub enum RawKey {
    /// Uma tecla gatilho mudou de estado.
    Trigger { trigger: Trigger, pressed: bool },
    Escape,
    /// Qualquer outra tecla apertada.
    Other,
}

impl Trigger {
    pub const ALL: [Trigger; 4] = [Trigger::RightOption, Trigger::RightCommand, Trigger::RightControl, Trigger::Function];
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
            RawKey::Trigger { pressed: true, .. } if !self.is_down => {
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
            RawKey::Trigger { pressed: false, .. } if self.is_down => {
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

/// Uma máquina por ação, para segurar a tecla de edição não afetar o ditado.
#[derive(Default)]
struct Machines {
    dictate: Machine,
    edit: Machine,
}

impl Machines {
    fn get(&mut self, action: Action) -> &mut Machine {
        match action {
            Action::Dictate => &mut self.dictate,
            Action::Edit => &mut self.edit,
        }
    }
}

#[derive(Clone)]
pub struct Hotkey {
    machines: Arc<Mutex<Machines>>,
    bindings: Arc<Mutex<Bindings>>,
}

impl Hotkey {
    /// Começa a escutar o teclado. `on_event` roda na thread do listener.
    pub fn start(bindings: Bindings, on_event: impl Fn(Action, HotkeyEvent) + Send + 'static) -> Self {
        let hotkey = Self { machines: Arc::default(), bindings: Arc::new(Mutex::new(bindings)) };
        let machines = hotkey.machines.clone();
        let current = hotkey.bindings.clone();
        let handle = move |key: RawKey| {
            let bindings = *current.lock().unwrap();
            let mut machines = machines.lock().unwrap();
            let events: Vec<(Action, HotkeyEvent)> = match key {
                RawKey::Trigger { trigger, .. } => bindings
                    .action_for(trigger)
                    .and_then(|action| Some((action, machines.get(action).handle(key)?)))
                    .into_iter()
                    .collect(),
                // Esc e outras teclas valem para a ação que estiver ativa.
                _ => [Action::Dictate, Action::Edit]
                    .into_iter()
                    .filter_map(|action| Some((action, machines.get(action).handle(key)?)))
                    .collect(),
            };
            drop(machines);
            for (action, event) in events {
                on_event(action, event);
            }
        };

        #[cfg(target_os = "macos")]
        macos::listen(handle);
        #[cfg(not(target_os = "macos"))]
        {
            let _ = handle;
            log::warn!("tecla global ainda não implementada nesta plataforma; use o menu da bandeja");
        }
        hotkey
    }

    pub fn set_bindings(&self, bindings: Bindings) {
        *self.bindings.lock().unwrap() = bindings;
        self.reset();
    }

    /// Volta ao estado ocioso quando o ditado termina por outro caminho (menu, erro).
    pub fn reset(&self) {
        *self.machines.lock().unwrap() = Machines::default();
    }

    /// Ditado começou pelo menu: o próximo toque na tecla deve encerrar.
    pub fn enter_hands_free(&self, action: Action) {
        *self.machines.lock().unwrap().get(action) =
            Machine { hands_free: true, active: true, ..Machine::default() };
    }

    /// Se a gravação atual segue sem a tecla apertada (toque rápido ou menu).
    pub fn is_hands_free(&self) -> bool {
        let machines = self.machines.lock().unwrap();
        machines.dictate.hands_free || machines.edit.hands_free
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(m: &mut Machine, pressed: bool) -> Option<HotkeyEvent> {
        m.handle(RawKey::Trigger { trigger: Trigger::RightOption, pressed })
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

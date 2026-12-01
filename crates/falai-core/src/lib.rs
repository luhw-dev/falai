//! Núcleo do Falai: captura de áudio e motores de transcrição locais, sem nada de
//! interface. O app Tauri (`src-tauri`) cuida de tecla, janela e colar.

pub mod audio;
pub mod engine;
pub mod learn;
pub mod llm;
pub mod models;
pub mod postprocess;
pub mod text;
pub mod vad;

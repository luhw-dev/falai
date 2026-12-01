//! Motores de transcrição sobre o sherpa-onnx. Todo áudio que entra aqui é mono 16 kHz
//! ([`SAMPLE_RATE`]); quem captura reamostra antes.
//!
//! O Nemotron é streaming de verdade: cada pedaço de áudio avança o decoder e o parcial
//! sai na hora. Parakeet e Whisper são offline; para eles a prévia é feita retranscrevendo
//! o áudio acumulado de tempos em tempos, e só o resultado do `finish` é definitivo.
//!
//! O Whisper na GPU usa o whisper.cpp em vez do sherpa-onnx: roda em Metal (o sherpa-onnx
//! fica na CPU) e é o único que aceita um prompt, por onde entra o vocabulário da pessoa.

use std::path::Path;
use std::sync::{Mutex, Once};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use sherpa_onnx::{
    OfflineModelConfig, OfflineRecognizer, OfflineRecognizerConfig, OfflineTransducerModelConfig,
    OfflineWhisperModelConfig, OnlineModelConfig, OnlineRecognizer, OnlineRecognizerConfig,
    OnlineStream, OnlineTransducerModelConfig,
};
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperState};

use crate::models::{EngineKind, ModelInfo, WHISPER_FILE, find_file};
use crate::text::clean;

pub const SAMPLE_RATE: u32 = 16_000;

/// Silêncio enviado antes da fala. Sem ele o Nemotron tende a perder a primeira palavra
/// (o encoder ainda não tem contexto à esquerda), e cobre a latência de abrir o microfone.
const LEAD_IN_SECONDS: f32 = 0.3;
/// Silêncio no fim para o encoder streaming "ver" o contexto à direita da última palavra.
const TAIL_SECONDS: f32 = 0.8;

fn threads() -> i32 {
    std::thread::available_parallelism().map_or(4, |n| (n.get() as i32 - 2).clamp(1, 8))
}

pub enum Engine {
    Streaming(OnlineRecognizer),
    Offline(OfflineRecognizer),
    WhisperGpu(WhisperGpu),
}

pub struct WhisperGpu {
    /// O estado guarda os buffers da GPU; criar um por transcrição custaria memória e tempo.
    state: Mutex<WhisperState>,
    language: Option<String>,
}

impl Engine {
    pub fn load(model: &ModelInfo, dir: &Path, language: Option<&str>) -> Result<Self> {
        let file = |role: &str, ext: &str| find_file(dir, role, ext).map(Some);
        let num_threads = threads();

        Ok(match model.engine {
            EngineKind::NemotronStreaming => {
                let config = OnlineRecognizerConfig {
                    model_config: OnlineModelConfig {
                        transducer: OnlineTransducerModelConfig {
                            encoder: file("encoder", ".onnx")?,
                            decoder: file("decoder", ".onnx")?,
                            joiner: file("joiner", ".onnx")?,
                        },
                        tokens: file("tokens", ".txt")?,
                        num_threads,
                        ..Default::default()
                    },
                    decoding_method: Some("greedy_search".into()),
                    ..Default::default()
                };
                Engine::Streaming(OnlineRecognizer::create(&config).context("falha ao carregar o Nemotron")?)
            }
            EngineKind::NemoTransducer => {
                let config = OfflineRecognizerConfig {
                    model_config: OfflineModelConfig {
                        transducer: OfflineTransducerModelConfig {
                            encoder: file("encoder", ".onnx")?,
                            decoder: file("decoder", ".onnx")?,
                            joiner: file("joiner", ".onnx")?,
                        },
                        tokens: file("tokens", ".txt")?,
                        model_type: Some("nemo_transducer".into()),
                        num_threads,
                        ..Default::default()
                    },
                    decoding_method: Some("greedy_search".into()),
                    ..Default::default()
                };
                Engine::Offline(OfflineRecognizer::create(&config).context("falha ao carregar o Parakeet")?)
            }
            EngineKind::WhisperGpu => {
                static QUIET: Once = Once::new();
                // Sem isso o whisper.cpp despeja centenas de linhas por carga no stderr.
                QUIET.call_once(whisper_rs::install_logging_hooks);
                let path = dir.join(WHISPER_FILE);
                let context = WhisperContext::new_with_params(&path, WhisperContextParameters::default())
                    .map_err(|e| anyhow::anyhow!("falha ao carregar o Whisper: {e}"))?;
                let state = context.create_state().map_err(|e| anyhow::anyhow!("Whisper: {e}"))?;
                Engine::WhisperGpu(WhisperGpu { state: Mutex::new(state), language: language.map(String::from) })
            }
            EngineKind::Llm => anyhow::bail!("{} não é um modelo de fala", model.name),
            EngineKind::Whisper => {
                let config = OfflineRecognizerConfig {
                    model_config: OfflineModelConfig {
                        whisper: OfflineWhisperModelConfig {
                            encoder: file("encoder", ".onnx")?,
                            decoder: file("decoder", ".onnx")?,
                            // Vazio = detecção automática.
                            language: Some(language.unwrap_or_default().into()),
                            task: Some("transcribe".into()),
                            tail_paddings: -1,
                            ..Default::default()
                        },
                        tokens: file("tokens", ".txt")?,
                        num_threads,
                        ..Default::default()
                    },
                    decoding_method: Some("greedy_search".into()),
                    ..Default::default()
                };
                Engine::Offline(OfflineRecognizer::create(&config).context("falha ao carregar o Whisper")?)
            }
        })
    }

    /// Começa um ditado. `language` é ignorado por motores que só detectam sozinhos;
    /// `prompt` (vocabulário) só é usado pelo Whisper na GPU.
    pub fn session(&self, language: Option<&str>, prompt: &str) -> Session<'_> {
        let lead_in = silence(LEAD_IN_SECONDS);
        let kind = match self {
            Engine::Streaming(recognizer) => {
                let stream = recognizer.create_stream();
                stream.set_option("language", language.unwrap_or("auto"));
                stream.accept_waveform(SAMPLE_RATE as i32, &lead_in);
                SessionKind::Streaming { recognizer, stream, last: String::new() }
            }
            Engine::Offline(_) | Engine::WhisperGpu(_) => SessionKind::Offline {
                engine: self,
                prompt: prompt.to_string(),
                audio: lead_in,
                next_preview: Instant::now() + Duration::from_millis(700),
            },
        };
        Session { kind }
    }

    /// Transcreve uma gravação inteira de uma vez (usado pelo motor do texto final).
    pub fn transcribe(&self, audio: &[f32], language: Option<&str>, prompt: &str) -> String {
        let mut session = self.session(language, prompt);
        session.push(audio, false);
        session.finish()
    }
}

fn silence(seconds: f32) -> Vec<f32> {
    vec![0.0; (SAMPLE_RATE as f32 * seconds) as usize]
}

pub struct Session<'a> {
    kind: SessionKind<'a>,
}

enum SessionKind<'a> {
    Streaming {
        recognizer: &'a OnlineRecognizer,
        stream: OnlineStream,
        last: String,
    },
    Offline {
        engine: &'a Engine,
        prompt: String,
        audio: Vec<f32>,
        next_preview: Instant,
    },
}

impl Session<'_> {
    /// Entrega áudio e devolve um novo parcial quando o texto mudou. Com `preview`
    /// desligado só acumula (offline) ou decodifica sem reportar (streaming).
    pub fn push(&mut self, samples: &[f32], preview: bool) -> Option<String> {
        match &mut self.kind {
            SessionKind::Streaming { recognizer, stream, last } => {
                stream.accept_waveform(SAMPLE_RATE as i32, samples);
                while recognizer.is_ready(stream) {
                    recognizer.decode(stream);
                }
                if !preview {
                    return None;
                }
                let text = clean(&recognizer.get_result(stream)?.text);
                (text != *last).then(|| {
                    *last = text.clone();
                    text
                })
            }
            SessionKind::Offline { engine, prompt, audio, next_preview } => {
                audio.extend_from_slice(samples);
                // Cada chamada do Whisper custa ~0,9 s fixos (o encoder processa sempre 30 s);
                // com prévia ele rodaria várias vezes e o texto final esperaria a prévia em
                // andamento. Sem prévia, roda uma vez só, quando a pessoa solta a tecla.
                if !preview || matches!(engine, Engine::WhisperGpu(_)) || Instant::now() < *next_preview {
                    return None;
                }
                // O áudio cresce e cada prévia fica mais cara; esperar 1,5× o custo da
                // última evita que a prévia monopolize a CPU.
                let started = Instant::now();
                let text = engine.decode_offline(audio, prompt);
                *next_preview = Instant::now() + (started.elapsed() * 3 / 2).max(Duration::from_millis(400));
                text
            }
        }
    }

    pub fn finish(self) -> String {
        let tail = silence(TAIL_SECONDS);
        match self.kind {
            SessionKind::Streaming { recognizer, stream, .. } => {
                stream.accept_waveform(SAMPLE_RATE as i32, &tail);
                stream.input_finished();
                while recognizer.is_ready(&stream) {
                    recognizer.decode(&stream);
                }
                recognizer.get_result(&stream).map(|r| clean(&r.text)).unwrap_or_default()
            }
            SessionKind::Offline { engine, prompt, mut audio, .. } => {
                // O Whisper inventa fala ("Obrigado.") em silêncio no fim; ele não precisa
                // do contexto à direita que os transducers precisam.
                if !matches!(engine, Engine::WhisperGpu(_)) {
                    audio.extend_from_slice(&tail);
                }
                engine.decode_offline(&audio, &prompt).unwrap_or_default()
            }
        }
    }
}

impl Engine {
    fn decode_offline(&self, audio: &[f32], prompt: &str) -> Option<String> {
        match self {
            Engine::Offline(recognizer) => {
                let stream = recognizer.create_stream();
                stream.accept_waveform(SAMPLE_RATE as i32, audio);
                recognizer.decode(&stream);
                stream.get_result().map(|r| clean(&r.text))
            }
            Engine::WhisperGpu(whisper) => match whisper.decode(audio, prompt) {
                Ok(text) => Some(clean(&text)),
                Err(error) => {
                    log::warn!("Whisper falhou: {error:#}");
                    None
                }
            },
            Engine::Streaming(_) => None,
        }
    }
}

impl WhisperGpu {
    fn decode(&self, audio: &[f32], prompt: &str) -> Result<String> {
        // Beam search: com greedy o Turbo "resume" a fala (troca "tô" por "estou", pula
        // "vamos lá"); o custo extra fica em décimos de segundo na GPU.
        let mut params = FullParams::new(SamplingStrategy::BeamSearch { beam_size: 5, patience: -1.0 });
        params.set_language(Some(self.language.as_deref().unwrap_or("auto")));
        params.set_n_threads(threads());
        params.set_no_context(true);
        params.set_no_timestamps(true);
        params.set_suppress_blank(true);
        params.set_suppress_nst(true);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_special(false);
        params.set_print_timestamps(false);
        if !prompt.is_empty() {
            params.set_initial_prompt(prompt);
        }

        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.full(params, audio).map_err(|e| anyhow::anyhow!("{e}"))?;
        let mut text = String::new();
        for segment in state.as_iter() {
            text.push_str(&segment.to_str_lossy().map_err(|e| anyhow::anyhow!("{e}"))?);
        }
        Ok(text)
    }
}

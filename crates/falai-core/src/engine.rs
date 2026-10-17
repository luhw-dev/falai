//! Motores de transcrição sobre o sherpa-onnx.
//!
//! O Nemotron é streaming de verdade: cada pedaço de áudio avança o decoder e o parcial
//! sai na hora. Parakeet e Whisper são offline; para eles a prévia é feita retranscrevendo
//! o áudio acumulado de tempos em tempos, e só o resultado do `finish` é definitivo.

use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use sherpa_onnx::{
    OfflineModelConfig, OfflineRecognizer, OfflineRecognizerConfig, OfflineTransducerModelConfig,
    OfflineWhisperModelConfig, OnlineModelConfig, OnlineRecognizer, OnlineRecognizerConfig,
    OnlineStream, OnlineTransducerModelConfig,
};

use crate::models::{EngineKind, ModelInfo, find_file};
use crate::text::clean;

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

    pub fn is_streaming(&self) -> bool {
        matches!(self, Engine::Streaming(_))
    }

    /// Começa um ditado. `language` é ignorado por motores que só detectam sozinhos.
    pub fn session(&self, language: Option<&str>, sample_rate: u32) -> Session<'_> {
        let lead_in = vec![0.0; (sample_rate as f32 * LEAD_IN_SECONDS) as usize];
        let kind = match self {
            Engine::Streaming(recognizer) => {
                let stream = recognizer.create_stream();
                stream.set_option("language", language.unwrap_or("auto"));
                stream.accept_waveform(sample_rate as i32, &lead_in);
                SessionKind::Streaming { recognizer, stream, last: String::new() }
            }
            Engine::Offline(recognizer) => SessionKind::Offline {
                recognizer,
                audio: lead_in,
                next_preview: Instant::now() + Duration::from_millis(700),
                preview_cost: Duration::ZERO,
            },
        };
        Session { kind, sample_rate }
    }
}

pub struct Session<'a> {
    kind: SessionKind<'a>,
    sample_rate: u32,
}

enum SessionKind<'a> {
    Streaming {
        recognizer: &'a OnlineRecognizer,
        stream: OnlineStream,
        last: String,
    },
    Offline {
        recognizer: &'a OfflineRecognizer,
        audio: Vec<f32>,
        next_preview: Instant,
        /// Quanto a última prévia custou; o intervalo até a próxima acompanha isso.
        preview_cost: Duration,
    },
}

impl Session<'_> {
    /// Entrega áudio mono e devolve um novo parcial quando o texto mudou.
    /// `preview` desligado só acumula (offline) ou decodifica sem reportar (streaming).
    pub fn push(&mut self, samples: &[f32], preview: bool) -> Option<String> {
        let rate = self.sample_rate as i32;
        match &mut self.kind {
            SessionKind::Streaming { recognizer, stream, last } => {
                stream.accept_waveform(rate, samples);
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
            SessionKind::Offline { recognizer, audio, next_preview, preview_cost } => {
                audio.extend_from_slice(samples);
                if !preview || Instant::now() < *next_preview {
                    return None;
                }
                let started = Instant::now();
                let text = decode_offline(recognizer, rate, audio);
                *preview_cost = started.elapsed();
                *next_preview = Instant::now() + (*preview_cost * 3 / 2).max(Duration::from_millis(400));
                text
            }
        }
    }

    pub fn finish(self) -> String {
        let rate = self.sample_rate as i32;
        let tail = vec![0.0; (self.sample_rate as f32 * TAIL_SECONDS) as usize];
        match self.kind {
            SessionKind::Streaming { recognizer, stream, .. } => {
                stream.accept_waveform(rate, &tail);
                stream.input_finished();
                while recognizer.is_ready(&stream) {
                    recognizer.decode(&stream);
                }
                recognizer.get_result(&stream).map(|r| clean(&r.text)).unwrap_or_default()
            }
            SessionKind::Offline { recognizer, mut audio, .. } => {
                audio.extend_from_slice(&tail);
                decode_offline(recognizer, rate, &audio).unwrap_or_default()
            }
        }
    }
}

fn decode_offline(recognizer: &OfflineRecognizer, rate: i32, audio: &[f32]) -> Option<String> {
    let stream = recognizer.create_stream();
    stream.accept_waveform(rate, audio);
    recognizer.decode(&stream);
    stream.get_result().map(|r| clean(&r.text))
}

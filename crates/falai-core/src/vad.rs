//! Detecção de fala (Silero VAD) sobre o áudio em 16 kHz.
//!
//! Serve para três coisas: não transcrever gravações sem fala (onde os modelos inventam
//! texto), cortar o silêncio das pontas antes da transcrição final e parar sozinho no modo
//! mãos livres quando a pessoa fica um tempo calada.

use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result};
use sherpa_onnx::{SileroVadModelConfig, VadModelConfig, VoiceActivityDetector};

use crate::engine::SAMPLE_RATE;

/// Folga mantida antes do primeiro e depois do último trecho de fala. Generosa no começo:
/// o início de uma fala baixa ("amanhã…") pode ficar abaixo do limiar, e cortar palavras
/// é muito pior que transcrever um segundo a mais de silêncio.
const PAD_BEFORE: f32 = 1.0;
const PAD_AFTER: f32 = 0.6;

pub struct Vad {
    detector: VoiceActivityDetector,
    /// Trechos de fala já fechados, em amostras desde o início da gravação.
    segments: Vec<(usize, usize)>,
    total: usize,
    /// Última amostra em que havia fala.
    last_speech: Option<usize>,
}

impl Vad {
    pub fn new(model: &Path) -> Result<Self> {
        let config = VadModelConfig {
            silero_vad: SileroVadModelConfig {
                model: Some(model.to_string_lossy().into_owned()),
                threshold: 0.4,
                min_silence_duration: 0.5,
                min_speech_duration: 0.2,
                window_size: 512,
                max_speech_duration: 30.0,
            },
            sample_rate: SAMPLE_RATE as i32,
            num_threads: 1,
            ..Default::default()
        };
        let detector = VoiceActivityDetector::create(&config, 120.0).context("falha ao carregar o VAD")?;
        Ok(Self { detector, segments: Vec::new(), total: 0, last_speech: None })
    }

    pub fn push(&mut self, samples: &[f32]) {
        self.detector.accept_waveform(samples);
        self.total += samples.len();
        if self.detector.detected() {
            self.last_speech = Some(self.total);
        }
        self.drain();
    }

    pub fn heard_speech(&self) -> bool {
        self.last_speech.is_some() || !self.segments.is_empty()
    }

    /// Silêncio desde a última fala; `None` enquanto ninguém falou.
    pub fn silence(&self) -> Option<Duration> {
        let last = self.last_speech.or(self.segments.last().map(|s| s.1))?;
        Some(Duration::from_secs_f32((self.total - last) as f32 / SAMPLE_RATE as f32))
    }

    /// Fecha a gravação e devolve o intervalo com fala (com folga), ou `None` se não houve.
    pub fn finish(&mut self) -> Option<(usize, usize)> {
        self.detector.flush();
        self.drain();
        let start = self.segments.first()?.0;
        let end = self.segments.last()?.1;
        let pad = |seconds: f32| (seconds * SAMPLE_RATE as f32) as usize;
        Some((start.saturating_sub(pad(PAD_BEFORE)), (end + pad(PAD_AFTER)).min(self.total)))
    }

    fn drain(&mut self) {
        while let Some(segment) = self.detector.front() {
            let start = segment.start().max(0) as usize;
            self.segments.push((start, start + segment.n() as usize));
            self.detector.pop();
        }
    }
}

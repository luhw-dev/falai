//! Captura do microfone com cpal.
//!
//! O áudio sai mono, na taxa nativa do dispositivo; [`To16k`] converte para a taxa dos
//! modelos. O `cpal::Stream` não é `Send` em todas as plataformas, então quem cria o
//! `Recorder` deve mantê-lo na mesma thread até soltá-lo.

use std::sync::mpsc::{Receiver, Sender, channel};

use anyhow::{Context, Result, bail};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample};

pub struct Recorder {
    _stream: cpal::Stream,
    pub sample_rate: u32,
}

/// Bloco de áudio mono e o nível RMS normalizado (0...1) dele.
pub struct Chunk {
    pub samples: Vec<f32>,
    pub level: f32,
}

/// Nomes dos microfones disponíveis, na ordem do sistema.
pub fn input_devices() -> Vec<String> {
    cpal::default_host()
        .input_devices()
        .map(|devices| devices.filter_map(|d| d.name().ok()).collect())
        .unwrap_or_default()
}

impl Recorder {
    /// Abre o microfone pelo nome, ou o padrão do sistema se `device` for `None` ou não
    /// existir mais (um fone desconectado não deve impedir o ditado). Soltar o `Recorder`
    /// fecha o microfone.
    pub fn start(device: Option<&str>) -> Result<(Self, Receiver<Chunk>)> {
        let host = cpal::default_host();
        let chosen = device.and_then(|name| {
            host.input_devices().ok()?.find(|d| d.name().is_ok_and(|n| n == name))
        });
        let device = chosen
            .or_else(|| host.default_input_device())
            .context("nenhum microfone disponível")?;
        let config = device.default_input_config().context("microfone sem configuração de entrada")?;
        let sample_rate = config.sample_rate().0;
        let channels = config.channels() as usize;
        let (sender, receiver) = channel();

        let stream = match config.sample_format() {
            SampleFormat::F32 => build::<f32>(&device, &config.into(), channels, sender)?,
            SampleFormat::I16 => build::<i16>(&device, &config.into(), channels, sender)?,
            SampleFormat::U16 => build::<u16>(&device, &config.into(), channels, sender)?,
            SampleFormat::I32 => build::<i32>(&device, &config.into(), channels, sender)?,
            other => bail!("formato de áudio não suportado: {other:?}"),
        };
        stream.play().context("não consegui iniciar o microfone")?;
        Ok((Self { _stream: stream, sample_rate }, receiver))
    }
}

fn build<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    channels: usize,
    sender: Sender<Chunk>,
) -> Result<cpal::Stream>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let stream = device.build_input_stream(
        config,
        move |data: &[T], _| {
            let samples: Vec<f32> = data
                .chunks(channels)
                .map(|frame| frame.iter().map(|s| f32::from_sample(*s)).sum::<f32>() / channels as f32)
                .collect();
            let level = rms_level(&samples);
            let _ = sender.send(Chunk { samples, level });
        },
        |error| log::warn!("erro no microfone: {error}"),
        None,
    )?;
    Ok(stream)
}

fn rms_level(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let mean_square = samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32;
    // RMS de fala fica em ~0.01...0.3; a raiz quarta espalha melhor na barra.
    (mean_square.sqrt().sqrt() * 1.6).min(1.0)
}

/// Converte da taxa do microfone para os 16 kHz dos modelos.
pub struct To16k {
    resampler: Option<sherpa_onnx::LinearResampler>,
}

impl To16k {
    pub fn new(input_rate: u32) -> Self {
        let output = crate::engine::SAMPLE_RATE;
        let resampler = (input_rate != output)
            .then(|| sherpa_onnx::LinearResampler::create(input_rate as i32, output as i32))
            .flatten();
        Self { resampler }
    }

    pub fn convert(&self, samples: &[f32]) -> Vec<f32> {
        match &self.resampler {
            Some(resampler) => resampler.resample(samples, false),
            None => samples.to_vec(),
        }
    }
}

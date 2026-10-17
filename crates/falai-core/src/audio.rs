//! Captura do microfone com cpal.
//!
//! O áudio sai mono, na taxa nativa do dispositivo; o sherpa-onnx reamostra para 16 kHz
//! por conta própria. O `cpal::Stream` não é `Send` em todas as plataformas, então quem
//! cria o `Recorder` deve mantê-lo na mesma thread até soltá-lo.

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

impl Recorder {
    /// Abre o microfone padrão. Soltar o `Recorder` fecha o microfone.
    pub fn start() -> Result<(Self, Receiver<Chunk>)> {
        let device = cpal::default_host()
            .default_input_device()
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

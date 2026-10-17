//! Testa um modelo do catálogo pelo mesmo caminho do app: baixa se faltar, carrega e
//! transcreve um WAV mono em pedaços de 100 ms, como se fosse o microfone.
//!
//! cargo run --release -p falai-core --example transcribe -- <pasta-modelos> <id> <audio.wav> [lingua]

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use falai_core::{engine::Engine, models};

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [models_dir, id, wav, rest @ ..] = args.as_slice() else {
        bail!("uso: transcribe <pasta-modelos> <id> <audio.wav> [lingua]");
    };
    let language = rest.first().map(String::as_str);
    let models_dir = std::path::Path::new(models_dir);
    let model = models::find(id).context("id desconhecido")?;

    if !models::is_downloaded(models_dir, model) {
        println!("baixando {}…", model.name);
        std::fs::create_dir_all(models_dir)?;
        let mut last = 0;
        models::download(models_dir, model, Arc::new(AtomicBool::new(false)), |f| {
            let pct = (f * 100.0) as u32;
            if pct >= last + 10 {
                println!("  {pct}%");
                last = pct;
            }
        })?;
    }

    let started = Instant::now();
    let engine = Engine::load(model, &models::model_dir(models_dir, model), language)?;
    println!("carregado em {:.2?}", started.elapsed());

    let mut reader = hound::WavReader::open(wav)?;
    let spec = reader.spec();
    if spec.channels != 1 || spec.sample_format != hound::SampleFormat::Int {
        bail!("use WAV mono PCM inteiro");
    }
    let scale = (1_i64 << (spec.bits_per_sample - 1)) as f32;
    let samples: Vec<f32> = reader.samples::<i32>().map(|s| s.map(|v| v as f32 / scale)).collect::<Result<_, _>>()?;

    let started = Instant::now();
    let mut session = engine.session(language, spec.sample_rate);
    for chunk in samples.chunks(spec.sample_rate as usize / 10) {
        if let Some(partial) = session.push(chunk, true) {
            println!("  parcial: {partial}");
        }
    }
    let text = session.finish();
    let seconds = samples.len() as f32 / spec.sample_rate as f32;
    println!("\nfinal: {text}\n{seconds:.1} s de áudio em {:.2?}", started.elapsed());
    Ok(())
}

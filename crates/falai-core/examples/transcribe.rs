//! Testa um modelo do catálogo pelo mesmo caminho do app: baixa se faltar, carrega e
//! transcreve um WAV mono em pedaços de 100 ms, como se fosse o microfone.
//!
//! cargo run --release -p falai-core --example transcribe -- <pasta-modelos> <id> <audio.wav>... [lingua]
//!
//! Variáveis opcionais:
//! - `FALAI_VAD=<silero_vad.onnx>`: corta o silêncio com o VAD, como o app faz.
//! - `FALAI_FINAL=<id>`: transcreve o texto final com outro modelo (ex.: parakeet-v3).
//! - `FALAI_PROMPT=<texto>`: vocabulário, como o app monta (só o Whisper na GPU usa).
//! - `FALAI_PREVIEW=0`: não gera parciais (mede só o texto final).

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use falai_core::audio::To16k;
use falai_core::engine::Engine;
use falai_core::models::{self, ModelInfo};
use falai_core::vad::Vad;

fn ensure(models_dir: &Path, model: &ModelInfo) -> Result<()> {
    if models::is_downloaded(models_dir, model) {
        return Ok(());
    }
    println!("baixando {}…", model.name);
    std::fs::create_dir_all(models_dir)?;
    let mut last = 0;
    models::download(models_dir, model, Arc::new(AtomicBool::new(false)), |f| {
        let pct = (f * 100.0) as u32;
        if pct >= last + 10 {
            println!("  {pct}%");
            last = pct;
        }
    })
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [models_dir, id, rest @ ..] = args.as_slice() else {
        bail!("uso: transcribe <pasta-modelos> <id> <audio.wav>... [lingua]");
    };
    let (wavs, language): (Vec<&String>, Vec<&String>) = rest.iter().partition(|a| a.ends_with(".wav"));
    let language = language.first().map(|s| s.as_str());
    let prompt = std::env::var("FALAI_PROMPT").unwrap_or_default();
    let preview = std::env::var("FALAI_PREVIEW").map_or(true, |v| v != "0");
    let models_dir = Path::new(models_dir);
    let model = models::find(id).context("id desconhecido")?;
    ensure(models_dir, model)?;

    let started = Instant::now();
    let engine = Engine::load(model, &models::model_dir(models_dir, model), language)?;
    println!("carregado em {:.2?}", started.elapsed());

    let final_engine = match std::env::var("FALAI_FINAL") {
        // O mesmo modelo nos dois papéis: não carrega duas vezes.
        Ok(final_id) if final_id == *id => None,
        Ok(final_id) => {
            let final_model = models::find(&final_id).context("FALAI_FINAL desconhecido")?;
            ensure(models_dir, final_model)?;
            Some(Engine::load(final_model, &models::model_dir(models_dir, final_model), language)?)
        }
        Err(_) => None,
    };
    for wav in wavs {
        println!("\n== {wav}");
        let same = std::env::var("FALAI_FINAL").is_ok_and(|f| f == *id);
        run(&engine, final_engine.as_ref().or(same.then_some(&engine)), wav, language, &prompt, preview)?;
    }
    Ok(())
}

fn run(engine: &Engine, final_engine: Option<&Engine>, wav: &str, language: Option<&str>, prompt: &str, preview: bool) -> Result<()> {
    let mut vad = std::env::var("FALAI_VAD").ok().map(|p| Vad::new(Path::new(&p))).transpose()?;

    let mut reader = hound::WavReader::open(wav)?;
    let spec = reader.spec();
    if spec.channels != 1 || spec.sample_format != hound::SampleFormat::Int {
        bail!("use WAV mono PCM inteiro");
    }
    let scale = (1_i64 << (spec.bits_per_sample - 1)) as f32;
    let samples: Vec<f32> = reader.samples::<i32>().map(|s| s.map(|v| v as f32 / scale)).collect::<Result<_, _>>()?;

    let started = Instant::now();
    let to16k = To16k::new(spec.sample_rate);
    let mut session = engine.session(language, prompt);
    let mut audio = Vec::new();
    for chunk in samples.chunks(spec.sample_rate as usize / 10) {
        let chunk = to16k.convert(chunk);
        if let Some(vad) = &mut vad {
            vad.push(&chunk);
        }
        audio.extend_from_slice(&chunk);
        if let Some(partial) = session.push(&chunk, preview) {
            println!("  parcial: {partial}");
        }
    }

    let bounds = vad.as_mut().map(|v| v.finish());
    if let Some(bounds) = bounds {
        println!("VAD: {bounds:?} de {} amostras", audio.len());
        if bounds.is_none() {
            println!("\nnenhuma fala detectada");
            return Ok(());
        }
    }
    let text = match final_engine {
        Some(final_engine) => {
            let (start, end) = bounds.flatten().unwrap_or((0, audio.len()));
            final_engine.transcribe(&audio[start..end], language, prompt)
        }
        None => session.finish(),
    };
    let seconds = samples.len() as f32 / spec.sample_rate as f32;
    println!("\nfinal: {text}\n{seconds:.1} s de áudio em {:.2?}", started.elapsed());
    Ok(())
}

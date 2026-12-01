//! Catálogo de modelos locais, download e extração.
//!
//! Cada modelo vive em `<pasta-de-modelos>/<id>/`. O arquivo `.complete` só é criado
//! depois que a extração termina, então um download interrompido nunca parece pronto.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result, bail};
use serde::Serialize;

const RELEASE_URL: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models";
const COMPLETE_MARKER: &str = ".complete";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum EngineKind {
    /// Transducer com streaming nativo: o texto sai enquanto a pessoa fala.
    NemotronStreaming,
    /// Transducer offline da NVIDIA (Parakeet).
    NemoTransducer,
    Whisper,
    /// Whisper no whisper.cpp, na GPU (Metal no Mac). Aceita o vocabulário como prompt.
    WhisperGpu,
    /// Modelo de linguagem (GGUF) para revisão e edição de texto.
    Llm,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelInfo {
    pub id: &'static str,
    pub name: &'static str,
    pub summary: &'static str,
    pub size_mb: u32,
    pub engine: EngineKind,
    /// Tarball no release do sherpa-onnx, ou URL completa de um `.gguf`.
    #[serde(skip)]
    pub archive: &'static str,
}

impl ModelInfo {
    pub fn is_speech(&self) -> bool {
        self.engine != EngineKind::Llm
    }

    /// Nome do arquivo na pasta do modelo, para modelos que são um arquivo só (baixados
    /// direto, sem tarball).
    pub fn single_file(&self) -> Option<&'static str> {
        match self.engine {
            EngineKind::Llm => Some(LLM_FILE),
            EngineKind::WhisperGpu => Some(WHISPER_FILE),
            _ => None,
        }
    }
}

pub const CATALOG: &[ModelInfo] = &[
    ModelInfo {
        id: "nemotron-3.5-streaming",
        name: "Nemotron 3.5 Streaming",
        summary: "Texto ao vivo enquanto você fala. ~40 línguas, inclui português com pontuação.",
        size_mb: 453,
        engine: EngineKind::NemotronStreaming,
        archive: "sherpa-onnx-nemotron-3.5-asr-streaming-0.6b-560ms-int8-2026-06-11.tar.bz2",
    },
    ModelInfo {
        id: "parakeet-v3",
        name: "Parakeet v3",
        summary: "Muito rápido. 25 línguas europeias, inclui português.",
        size_mb: 464,
        engine: EngineKind::NemoTransducer,
        archive: "sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8.tar.bz2",
    },
    ModelInfo {
        id: "whisper-turbo-gpu",
        name: "Whisper Large v3 Turbo (GPU)",
        summary: "O mais preciso em português. Roda na GPU e usa o seu vocabulário.",
        size_mb: 1549,
        engine: EngineKind::WhisperGpu,
        archive: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo.bin",
    },
    ModelInfo {
        id: "whisper-turbo",
        name: "Whisper Large v3 Turbo",
        summary: "Cobre mais línguas. Mais lento que os outros na CPU.",
        size_mb: 537,
        engine: EngineKind::Whisper,
        archive: "sherpa-onnx-whisper-turbo.tar.bz2",
    },
    ModelInfo {
        id: "whisper-small",
        name: "Whisper Small",
        summary: "Leve e multilíngue, precisão modesta.",
        size_mb: 609,
        engine: EngineKind::Whisper,
        archive: "sherpa-onnx-whisper-small.tar.bz2",
    },
    ModelInfo {
        id: "qwen3.5-4b",
        name: "Qwen3.5 4B",
        summary: "Revisão e edição de texto. Bom equilíbrio entre qualidade e velocidade.",
        size_mb: 2613,
        engine: EngineKind::Llm,
        archive: "https://huggingface.co/unsloth/Qwen3.5-4B-GGUF/resolve/main/Qwen3.5-4B-Q4_K_M.gguf",
    },
    ModelInfo {
        id: "qwen3.5-2b",
        name: "Qwen3.5 2B",
        summary: "Revisão mais leve e rápida, para Macs com pouca memória.",
        size_mb: 1221,
        engine: EngineKind::Llm,
        archive: "https://huggingface.co/unsloth/Qwen3.5-2B-GGUF/resolve/main/Qwen3.5-2B-Q4_K_M.gguf",
    },
];

/// Arquivo do modelo de linguagem dentro da pasta do modelo.
pub const LLM_FILE: &str = "model.gguf";
/// Arquivo do Whisper (ggml) dentro da pasta do modelo.
pub const WHISPER_FILE: &str = "model.bin";

pub fn find(id: &str) -> Option<&'static ModelInfo> {
    CATALOG.iter().find(|m| m.id == id)
}

pub fn model_dir(models_dir: &Path, model: &ModelInfo) -> PathBuf {
    models_dir.join(model.id)
}

pub fn is_downloaded(models_dir: &Path, model: &ModelInfo) -> bool {
    model_dir(models_dir, model).join(COMPLETE_MARKER).exists()
}

pub fn delete(models_dir: &Path, model: &ModelInfo) -> Result<()> {
    let dir = model_dir(models_dir, model);
    if dir.exists() {
        fs::remove_dir_all(&dir).with_context(|| format!("apagando {}", dir.display()))?;
    }
    Ok(())
}

/// Baixa e extrai o modelo. `progress` recebe a fração (0...1) do download;
/// `cancel` interrompe entre blocos.
pub fn download(
    models_dir: &Path,
    model: &ModelInfo,
    cancel: Arc<AtomicBool>,
    mut progress: impl FnMut(f64),
) -> Result<()> {
    let target = model_dir(models_dir, model);
    let staging = models_dir.join(format!(".{}.partial", model.id));
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging)?;

    let result = (|| -> Result<()> {
        let url = if model.archive.starts_with("https://") {
            model.archive.to_string()
        } else {
            format!("{RELEASE_URL}/{}", model.archive)
        };
        let response = reqwest::blocking::get(&url)
            .and_then(|r| r.error_for_status())
            .with_context(|| format!("baixando {url}"))?;
        let total = response.content_length().unwrap_or(0);

        let reader = ProgressReader {
            inner: response,
            read: 0,
            total,
            cancel: &cancel,
            on_progress: &mut progress,
        };
        if let Some(name) = model.single_file() {
            let mut reader = reader;
            let mut file = fs::File::create(staging.join(name))?;
            std::io::copy(&mut reader, &mut file)?;
            return Ok(());
        }
        let mut archive = tar::Archive::new(bzip2::read::BzDecoder::new(reader));
        for entry in archive.entries()? {
            let mut entry = entry?;
            // Os tarballs têm uma pasta raiz com o nome do arquivo; achatamos.
            let path = entry.path()?.components().skip(1).collect::<PathBuf>();
            if path.as_os_str().is_empty() || path.starts_with("test_wavs") {
                continue;
            }
            let dest = staging.join(&path);
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)?;
            }
            entry.unpack(&dest)?;
        }
        if cancel.load(Ordering::Relaxed) {
            bail!("download cancelado");
        }
        Ok(())
    })();

    if let Err(error) = result {
        let _ = fs::remove_dir_all(&staging);
        return Err(error);
    }

    let _ = fs::remove_dir_all(&target);
    fs::rename(&staging, &target)?;
    fs::write(target.join(COMPLETE_MARKER), b"")?;
    Ok(())
}

struct ProgressReader<'a, R, F> {
    inner: R,
    read: u64,
    total: u64,
    cancel: &'a AtomicBool,
    on_progress: &'a mut F,
}

impl<R: Read, F: FnMut(f64)> Read for ProgressReader<'_, R, F> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(std::io::Error::new(std::io::ErrorKind::Interrupted, "download cancelado"));
        }
        let n = self.inner.read(buf)?;
        let before = self.read * 100 / self.total.max(1);
        self.read += n as u64;
        // Só reporta quando muda o ponto percentual, para não inundar a interface.
        if self.total > 0 && self.read * 100 / self.total != before {
            (self.on_progress)(self.read as f64 / self.total as f64);
        }
        Ok(n)
    }
}

/// Acha um arquivo do modelo pelo papel ("encoder", "tokens"...), preferindo a
/// versão int8. Os tarballs variam o prefixo (`turbo-encoder.int8.onnx`, `encoder.int8.onnx`).
pub fn find_file(dir: &Path, role: &str, extension: &str) -> Result<String> {
    let mut candidates: Vec<PathBuf> = fs::read_dir(dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            name.contains(role) && name.ends_with(extension)
        })
        .collect();
    candidates.sort_by_key(|p| !p.to_string_lossy().contains(".int8."));
    candidates
        .first()
        .map(|p| p.to_string_lossy().into_owned())
        .with_context(|| format!("{role}*{extension} não encontrado em {}", dir.display()))
}

//! Aprende vocabulário com as correções da pessoa. Depois de colar, acompanha o campo de
//! texto pela Acessibilidade; quando ela sai do campo, começa outro ditado ou o tempo
//! acaba, compara o texto colado com o que ficou e ensina o vocabulário
//! ([`falai_core::learn`]). Só lê o campo onde o Falai colou, nunca campos de senha, e
//! guarda só os pares de palavras trocadas.

use std::sync::atomic::Ordering;
use std::thread;
use std::time::{Duration, Instant};

use falai_core::learn;
use tauri::Emitter;

use crate::dictation::Shared;
use crate::platform::Field;

/// Tempo que a pessoa tem para corrigir o texto colado.
const WATCH: Duration = Duration::from_secs(120);
const POLL: Duration = Duration::from_millis(500);
/// Campos maiores (documentos inteiros) não são lidos a cada meio segundo.
const MAX_FIELD_BYTES: usize = 100_000;

/// Começa a acompanhar o campo em foco. `generation` é o número do ditado que colou;
/// um ditado novo encerra a observação.
pub fn watch(shared: Shared, pasted: String, generation: u64) {
    let spawned = thread::Builder::new().name("falai-learn".into()).spawn(move || {
        let Some(edited) = observe(&shared, &pasted, generation) else { return };
        let corrections = learn::corrections(&pasted, &edited);
        if corrections.is_empty() {
            log::info!("aprendizado: edição sem correção de palavra");
        }
        learn_from(&shared, corrections);
    });
    if let Err(error) = spawned {
        log::warn!("não consegui acompanhar a correção: {error}");
    }
}

/// Devolve o texto colado como ficou depois da edição, ou `None` se não deu para saber
/// (campo sem Acessibilidade, edição fora do trecho colado, nada mudou).
fn observe(shared: &Shared, pasted: &str, generation: u64) -> Option<String> {
    let current = || shared.learn_generation.load(Ordering::Relaxed) == generation;
    let Some(field) = Field::focused() else {
        log::info!("aprendizado: nenhum campo de texto legível em foco");
        return None;
    };

    // Alguns apps (Electron, navegadores) atualizam o valor um pouco depois de colar.
    let mut found = None;
    for _ in 0..5 {
        let Some(value) = field.value().filter(|v| v.len() <= MAX_FIELD_BYTES) else {
            log::info!("aprendizado: o campo não expõe o texto (ou é grande demais)");
            return None;
        };
        if let Some(start) = value.rfind(pasted) {
            found = Some((value, start));
            break;
        }
        thread::sleep(Duration::from_millis(150));
    }
    let Some((baseline, start)) = found else {
        log::info!("aprendizado: o texto colado não apareceu no campo");
        return None;
    };
    let prefix = &baseline[..start];
    let suffix = &baseline[start + pasted.len()..];

    let mut last = baseline.clone();
    let deadline = Instant::now() + WATCH;
    while Instant::now() < deadline && current() && field.is_focused() {
        thread::sleep(POLL);
        // O ditado novo pode colar no mesmo campo; o que vale é o que veio antes dele.
        if !current() {
            break;
        }
        match field.value() {
            Some(value) if value.len() <= MAX_FIELD_BYTES => last = value,
            _ => return None,
        }
    }
    if last == baseline {
        return None;
    }
    let edited = last.strip_prefix(prefix).and_then(|rest| rest.strip_suffix(suffix));
    if edited.is_none() {
        log::info!("aprendizado: o campo mudou fora do trecho colado; ignorando");
    }
    edited.map(str::to_string)
}

/// Ensina a prévia ao vivo com o texto final: onde o Whisper escreveu um termo do
/// vocabulário e o modelo ao vivo escreveu outra coisa ("broker f" -> "BrokerFy"), a
/// troca é contada e, repetida, entra no vocabulário e passa a valer na prévia. Só
/// pontos com termo do vocabulário: no resto o Whisper não é gabarito.
pub fn learn_from_live(shared: &Shared, live: &str, final_text: &str, glossary: &[&str]) {
    let corrections: Vec<_> = learn::corrections(live, final_text)
        .into_iter()
        .filter(|c| glossary.iter().any(|term| c.to.contains(term)))
        .collect();
    learn_from(shared, corrections);
}

fn learn_from(shared: &Shared, corrections: Vec<learn::Correction>) {
    let Some(history) = shared.history.as_ref() else { return };
    for correction in corrections {
        let hits = match history.count_correction(&correction.from, &correction.to) {
            Ok(hits) => hits,
            Err(error) => {
                log::warn!("não consegui registrar a correção: {error:#}");
                return;
            }
        };
        let updated = {
            let mut settings = shared.settings.write().unwrap();
            if !settings.learn {
                return;
            }
            learn::learn_into(&settings.vocabulary, &correction, hits).map(|vocabulary| {
                settings.vocabulary = vocabulary;
                settings.clone()
            })
        };
        let Some(settings) = updated else {
            log::info!("correção vista ({hits}x): {} -> {}", correction.from, correction.to);
            continue;
        };
        log::info!("aprendido: {} -> {} ({hits}x)", correction.from, correction.to);
        if let Err(error) = settings.save(&shared.config_dir) {
            log::warn!("não consegui salvar o vocabulário: {error:#}");
        }
        let _ = shared.app.emit("changed", ());
    }
}

//! Aprendizado de vocabulário a partir das correções da pessoa: compara o texto colado
//! com o que ficou no campo depois que ela editou e extrai trocas pequenas ("Work3" ->
//! "worktree"). Reescritas de conteúdo ("amanhã" -> "segunda") não são erro de
//! transcrição e ficam de fora.

use crate::postprocess::{VocabEntry, parse_vocabulary};

/// Uma palavra (ou poucas) que a pessoa trocou no texto colado.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Correction {
    pub from: String,
    pub to: String,
}

/// Trechos maiores que isso são reescrita, não correção de uma palavra mal ouvida.
const MAX_WORDS: usize = 3;
/// Acima dessa fração de palavras mudadas, a pessoa reescreveu o texto.
const MAX_CHANGED: f32 = 0.5;
/// Similaridade mínima (0...1) entre o errado e o certo para contar como mal ouvido.
const MIN_SIMILARITY: f32 = 0.4;

/// Palavras comuns demais para virar troca automática: "de => do" estragaria todo texto.
const COMMON: &[&str] = &[
    "a", "o", "as", "os", "um", "uma", "de", "do", "da", "dos", "das", "em", "no", "na", "nos", "nas", "por",
    "pra", "para", "com", "sem", "que", "se", "e", "é", "ou", "mas", "eu", "tu", "ele", "ela", "a gente", "nós",
    "eles", "elas", "você", "vocês", "me", "te", "lhe", "isso", "isto", "esse", "essa", "este", "esta", "aqui",
    "ali", "lá", "já", "não", "sim", "tá", "tô", "estou", "está", "foi", "ser", "ter", "tem", "vai", "vou", "faz",
    "fazer", "mais", "menos", "muito", "bem", "então", "aí", "né", "tipo", "quando", "como", "onde", "porque",
    "the", "a", "an", "to", "of", "and", "in", "is", "it", "on", "for",
];

/// Trocas entre o texto colado e o texto editado, palavra por palavra.
pub fn corrections(original: &str, edited: &str) -> Vec<Correction> {
    let a: Vec<&str> = original.split_whitespace().collect();
    let b: Vec<&str> = edited.split_whitespace().collect();
    if a.is_empty() || a.len() > 2000 || b.len() > 2000 {
        return Vec::new();
    }

    let hunks = diff(&a, &b);
    // Só conta o que foi trocado ou apagado do original: continuar escrevendo depois do
    // texto colado não é reescrita.
    let changed: usize = hunks.iter().map(|h| h.0.len()).sum();
    if changed as f32 > a.len() as f32 * MAX_CHANGED {
        return Vec::new();
    }

    let mut out = Vec::new();
    for (from, to) in hunks {
        let sentence_start = to.start == 0 || b[to.start - 1].ends_with(['.', '!', '?', ':']);
        let (from, to) = (&a[from], &b[to]);
        // Inserção ou remoção pura é a pessoa escrevendo, não corrigindo.
        if from.is_empty() || to.is_empty() || from.len() > MAX_WORDS || to.len() > MAX_WORDS {
            continue;
        }
        let from = trim_punctuation(&from.join(" "));
        let to = trim_punctuation(&to.join(" "));
        if from.is_empty() || to.is_empty() || from == to {
            continue;
        }
        // Só caixa ou acento: vale como termo ("laravel" -> "Laravel"), mas não a
        // maiúscula de começo de frase ("ok" -> "Ok").
        if normalize(&from) == normalize(&to) && (sentence_start || !looks_like_term(&to)) {
            continue;
        }
        if similarity(&normalize(&from), &normalize(&to)) < MIN_SIMILARITY && !looks_like_term(&to) {
            continue;
        }
        let correction = Correction { from, to };
        if !out.contains(&correction) {
            out.push(correction);
        }
    }
    out
}

/// Nome próprio, marca ou termo técnico: maiúscula no meio ("GitHub"), dígito ("M3"),
/// ou maiúscula num termo que o modelo escreveu minúsculo.
pub fn looks_like_term(text: &str) -> bool {
    text.split_whitespace().any(|word| {
        let mut chars = word.chars().filter(|c| c.is_alphanumeric());
        let first = chars.next();
        chars.any(char::is_uppercase)
            || word.chars().any(|c| c.is_ascii_digit())
            || (first.is_some_and(char::is_uppercase) && word.chars().count() > 1 && !is_common(word))
    })
}

/// Se a troca pode virar regra fixa "errado => certo".
pub fn safe_to_replace(correction: &Correction) -> bool {
    correction.from.chars().count() >= 4 && !is_common(&correction.from)
}

/// Quantas vezes a mesma troca precisa aparecer para virar regra "errado => certo".
pub const HITS_TO_REPLACE: u32 = 2;

/// Acrescenta ao texto do vocabulário o que a correção ensina, ou `None` se não muda nada.
/// Um termo entra na primeira vez (só orienta o Whisper); a troca fixa só depois de
/// [`HITS_TO_REPLACE`] vezes, porque troca errada estraga todo texto futuro.
pub fn learn_into(vocabulary: &str, correction: &Correction, hits: u32) -> Option<String> {
    let entries = parse_vocabulary(vocabulary);
    let mut lines: Vec<String> = Vec::new();

    let has_term = entries.iter().any(|e| match e {
        VocabEntry::Term(term) => term == &correction.to,
        VocabEntry::Replace { to, .. } => to == &correction.to,
    });
    let has_replace = entries.iter().any(|e| {
        matches!(e, VocabEntry::Replace { from, .. } if from.to_lowercase() == correction.from.to_lowercase())
    });

    if hits >= HITS_TO_REPLACE && safe_to_replace(correction) && !has_replace {
        lines.push(format!("{} => {}", correction.from, correction.to));
    } else if !has_term && looks_like_term(&correction.to) {
        lines.push(correction.to.clone());
    }
    if lines.is_empty() {
        return None;
    }
    let mut out = vocabulary.trim_end().to_string();
    for line in lines {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&line);
    }
    Some(out)
}

fn is_common(word: &str) -> bool {
    COMMON.contains(&trim_punctuation(word).to_lowercase().as_str())
}

fn trim_punctuation(text: &str) -> String {
    text.trim_matches(|c: char| !c.is_alphanumeric()).to_string()
}

/// Minúsculas e sem acento, para comparar o som aproximado.
fn normalize(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ã' | 'ä' => 'a',
            'é' | 'ê' | 'è' => 'e',
            'í' | 'ì' | 'î' => 'i',
            'ó' | 'ô' | 'õ' | 'ò' => 'o',
            'ú' | 'ü' | 'ù' => 'u',
            'ç' => 'c',
            c => c,
        })
        .filter(|c| c.is_alphanumeric())
        .collect()
}

/// 1 - distância de edição normalizada.
fn similarity(a: &str, b: &str) -> f32 {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let longest = a.len().max(b.len());
    if longest == 0 {
        return 1.0;
    }
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let above = row[j + 1];
            row[j + 1] = (diagonal + usize::from(ca != cb)).min(row[j] + 1).min(above + 1);
            diagonal = above;
        }
    }
    1.0 - row[b.len()] as f32 / longest as f32
}

/// Trecho diferente: intervalo de palavras no original e no editado.
type Hunk = (std::ops::Range<usize>, std::ops::Range<usize>);

/// Trechos diferentes entre as duas sequências (maior subsequência comum). Trechos
/// separados por uma palavra só viram um ("all for one" -> "All for One" é um termo,
/// não "All" e "One").
fn diff(a: &[&str], b: &[&str]) -> Vec<Hunk> {
    // Palavras iguais ignorando pontuação colada, para "isso," e "isso" casarem.
    let same = |x: &str, y: &str| trim_punctuation(x) == trim_punctuation(y);
    let mut lcs = vec![vec![0u16; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            lcs[i][j] = if same(a[i], b[j]) { lcs[i + 1][j + 1] + 1 } else { lcs[i + 1][j].max(lcs[i][j + 1]) };
        }
    }

    let mut hunks: Vec<Hunk> = Vec::new();
    let mut push = |from: std::ops::Range<usize>, to: std::ops::Range<usize>| {
        if let Some(last) = hunks.last_mut() {
            let replaces = |h: &Hunk| !h.0.is_empty() && !h.1.is_empty();
            if replaces(last) && !from.is_empty() && !to.is_empty() && from.start == last.0.end + 1 && to.start == last.1.end + 1 {
                last.0.end = from.end;
                last.1.end = to.end;
                return;
            }
        }
        hunks.push((from, to));
    };
    let (mut i, mut j) = (0, 0);
    let (mut from_start, mut to_start) = (0, 0);
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && same(a[i], b[j]) {
            if from_start < i || to_start < j {
                push(from_start..i, to_start..j);
            }
            i += 1;
            j += 1;
            from_start = i;
            to_start = j;
        } else if j < b.len() && (i == a.len() || lcs[i][j + 1] >= lcs[i + 1][j]) {
            j += 1;
        } else {
            i += 1;
        }
    }
    if from_start < i || to_start < j {
        push(from_start..i, to_start..j);
    }
    hunks
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(original: &str, edited: &str) -> Vec<(String, String)> {
        corrections(original, edited).into_iter().map(|c| (c.from, c.to)).collect()
    }

    #[test]
    fn learns_misheard_words() {
        assert_eq!(
            pairs(
                "Em um Work3 diferente, você vai analisar esse erro do WhatsApp.",
                "Em um worktree diferente, você vai analisar esse erro do WhatsApp."
            ),
            vec![("Work3".into(), "worktree".into())]
        );
        assert_eq!(
            pairs("abre o broker fy no navegador", "abre o BrokerFy no navegador"),
            vec![("broker fy".into(), "BrokerFy".into())]
        );
        assert_eq!(pairs("o vilão é o all for one", "o vilão é o All for One"), vec![("all for one".into(), "All for One".into())]);
        // Correções longe uma da outra continuam separadas.
        assert_eq!(
            pairs("abri o github e o broker fy hoje", "abri o GitHub e o BrokerFy hoje"),
            vec![("github".into(), "GitHub".into()), ("broker fy".into(), "BrokerFy".into())]
        );
    }

    #[test]
    fn learns_live_model_errors_from_final_text() {
        // Prévia do Nemotron contra o texto final do Whisper (já com o vocabulário).
        let live = "Amanhã eu vou abrir o broker f e revisar o código no GitHub";
        let final_text = "Amanhã eu vou abrir o BrokerFy e revisar o código no GitHub.";
        let found = corrections(live, final_text);
        assert_eq!(found, vec![Correction { from: "broker f".into(), to: "BrokerFy".into() }]);
        assert_eq!(learn_into("BrokerFy", &found[0], 1), None);
        assert_eq!(learn_into("BrokerFy", &found[0], 2).as_deref(), Some("BrokerFy\nbroker f => BrokerFy"));
    }

    #[test]
    fn ignores_rewrites_and_style() {
        // Conteúdo trocado, não mal ouvido.
        assert!(pairs("a reunião é amanhã às duas", "a reunião é segunda às duas").is_empty());
        // Só pontuação ou caixa no começo da frase.
        assert!(pairs("ok então vamos", "Ok, então vamos.").is_empty());
        // Texto que continuou sendo escrito depois do colado não bloqueia a correção.
        assert!(pairs("vamos amanhã", "vamos amanhã e depois a gente vê").is_empty());
        assert_eq!(
            pairs("abre o laravel agora", "abre o Laravel agora e depois roda os testes todos"),
            vec![("laravel".into(), "Laravel".into())]
        );
        // Reescrita da frase toda.
        assert!(pairs("eu acho que dá certo", "talvez funcione sim, veremos").is_empty());
    }

    #[test]
    fn term_and_replace_rules() {
        assert!(looks_like_term("GitHub"));
        assert!(looks_like_term("BrokerFy"));
        assert!(looks_like_term("M3"));
        assert!(looks_like_term("Laravel"));
        assert!(!looks_like_term("então"));
        assert!(!looks_like_term("Então"));
        assert!(!safe_to_replace(&Correction { from: "de".into(), to: "do".into() }));
        assert!(!safe_to_replace(&Correction { from: "muito".into(), to: "mutto".into() }));
        assert!(safe_to_replace(&Correction { from: "Work3".into(), to: "worktree".into() }));
    }

    #[test]
    fn learns_into_vocabulary() {
        let fix = |from: &str, to: &str| Correction { from: from.into(), to: to.into() };
        // Primeira vez: o termo entra (sem troca forçada).
        assert_eq!(learn_into("Rust", &fix("broker fy", "BrokerFy"), 1).as_deref(), Some("Rust\nBrokerFy"));
        // Termo que já está lá e ainda não repetiu: nada muda.
        assert_eq!(learn_into("Rust\nBrokerFy", &fix("broker fy", "BrokerFy"), 1), None);
        // Na segunda vez vira troca.
        assert_eq!(
            learn_into("Rust\nBrokerFy", &fix("broker fy", "BrokerFy"), 2).as_deref(),
            Some("Rust\nBrokerFy\nbroker fy => BrokerFy")
        );
        assert_eq!(learn_into("broker fy => BrokerFy", &fix("Broker Fy", "BrokerFy"), 3), None);
        // Palavra comum minúscula: nem termo, nem troca.
        assert_eq!(learn_into("", &fix("mutto", "muito"), 5), Some("mutto => muito".into()));
        assert_eq!(learn_into("", &fix("de", "do"), 5), None);
        // Sem cara de termo e na primeira vez: só conta, não aprende.
        assert_eq!(learn_into("", &fix("mutto", "muito"), 1), None);
    }

    #[test]
    fn similarity_is_symmetric_and_bounded() {
        assert_eq!(similarity("abc", "abc"), 1.0);
        assert_eq!(similarity("", "abc"), 0.0);
        assert!((similarity("work3", "worktree") - similarity("worktree", "work3")).abs() < f32::EPSILON);
    }
}

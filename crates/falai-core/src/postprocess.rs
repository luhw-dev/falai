//! Ajustes determinísticos no texto final, aplicados depois da transcrição e antes da
//! revisão por IA (se houver): vocabulário, comandos de voz e estilo do app de destino.

use regex::{Captures, Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

/// Estilo do texto conforme o app onde ele vai ser colado.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    #[default]
    Default,
    /// Mensagens: sem ponto final.
    Chat,
    /// E-mail e documentos: sem ajuste determinístico; a revisão por IA formaliza.
    Formal,
    /// Terminal e editores: sem ponto final e sem maiúscula automática no começo.
    Code,
}

/// Uma linha do vocabulário: um termo correto, ou uma troca "errado => certo".
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VocabEntry {
    Term(String),
    Replace { from: String, to: String },
}

/// Lê o vocabulário do formato do usuário: um item por linha, "errado => certo" para
/// trocas. Linhas vazias e começadas por `#` são ignoradas.
pub fn parse_vocabulary(text: &str) -> Vec<VocabEntry> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| match line.split_once("=>").or_else(|| line.split_once("->")) {
            Some((from, to)) if !from.trim().is_empty() => {
                VocabEntry::Replace { from: from.trim().into(), to: to.trim().into() }
            }
            _ => VocabEntry::Term(line.into()),
        })
        .collect()
}

/// Termos que o texto deve respeitar (vão para a revisão por IA como glossário).
pub fn glossary(entries: &[VocabEntry]) -> Vec<&str> {
    entries
        .iter()
        .map(|e| match e {
            VocabEntry::Term(term) => term.as_str(),
            VocabEntry::Replace { to, .. } => to.as_str(),
        })
        .collect()
}

/// Prompt do Whisper com o vocabulário. Frase pontuada e não lista solta: o Whisper imita
/// o estilo do prompt, e uma lista sem pontuação fazia o texto sair sem pontuação.
/// Termos do fim (os aprendidos mais recentes) têm prioridade se passar do limite.
pub fn whisper_prompt(entries: &[VocabEntry]) -> String {
    const MAX_CHARS: usize = 600;
    let mut terms: Vec<&str> = Vec::new();
    let mut size = 0;
    for term in glossary(entries).into_iter().rev() {
        if terms.contains(&term) {
            continue;
        }
        size += term.len() + 2;
        if size > MAX_CHARS {
            break;
        }
        terms.push(term);
    }
    if terms.is_empty() {
        return String::new();
    }
    terms.reverse();
    format!("Termos usados: {}.", terms.join(", "))
}

fn word_regex(phrase: &str) -> Option<Regex> {
    RegexBuilder::new(&format!(r"\b{}\b", regex::escape(phrase))).case_insensitive(true).build().ok()
}

pub fn apply_vocabulary(text: &str, entries: &[VocabEntry]) -> String {
    let mut out = text.to_string();
    for entry in entries {
        match entry {
            VocabEntry::Replace { from, to } => {
                if let Some(re) = word_regex(from) {
                    out = re.replace_all(&out, regex::NoExpand(to)).into_owned();
                }
            }
            // O termo existe, mas a caixa veio errada ("github" -> "GitHub").
            VocabEntry::Term(term) => {
                if let Some(re) = word_regex(term) {
                    out = re.replace_all(&out, regex::NoExpand(term)).into_owned();
                }
            }
        }
    }
    out
}

/// Comandos falados viram formatação. O modelo costuma pontuar em volta do comando
/// ("Oi. Nova linha. Tudo bem?"): a pontuação depois dele é absorvida, e a de antes fica,
/// exceto vírgula, que sobra quando o comando vira o fim da frase.
pub fn apply_voice_commands(text: &str) -> String {
    const COMMANDS: &[(&str, &str)] = &[
        ("novo parágrafo", "\n\n"),
        ("nova linha", "\n"),
        ("ponto de interrogação", "? "),
        ("ponto de exclamação", "! "),
        ("ponto final", ". "),
    ];
    let mut out = text.to_string();
    for (phrase, replacement) in COMMANDS {
        let pattern = format!(r"[\s,;]*\b{}\b[,.;:!?]*\s*", regex::escape(phrase));
        let re = RegexBuilder::new(&pattern).case_insensitive(true).build().expect("regex fixa");
        out = re.replace_all(&out, *replacement).into_owned();
    }
    // Depois de quebra de linha ou fim de frase inserido, a próxima letra é maiúscula.
    let after_break = Regex::new(r"([\n.?!]\s*)(\p{Ll})").expect("regex fixa");
    let out = after_break.replace_all(&out, |c: &Captures| format!("{}{}", &c[1], c[2].to_uppercase()));
    out.trim_matches(' ').to_string()
}

pub fn apply_mode(text: &str, mode: Mode) -> String {
    match mode {
        Mode::Default | Mode::Formal => text.to_string(),
        Mode::Chat => text.strip_suffix('.').unwrap_or(text).to_string(),
        Mode::Code => {
            let text = text.strip_suffix('.').unwrap_or(text);
            let mut chars = text.chars();
            match (chars.next(), chars.clone().next()) {
                // "Git status" -> "git status", mas preserva siglas ("API key").
                (Some(first), Some(second)) if first.is_uppercase() && !second.is_uppercase() => {
                    first.to_lowercase().chain(chars).collect()
                }
                _ => text.to_string(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_vocabulary() {
        let entries = parse_vocabulary("Rust\n# comentário\n\nIrast => Rust\ntauri -> Tauri");
        assert_eq!(
            entries,
            vec![
                VocabEntry::Term("Rust".into()),
                VocabEntry::Replace { from: "Irast".into(), to: "Rust".into() },
                VocabEntry::Replace { from: "tauri".into(), to: "Tauri".into() },
            ]
        );
    }

    #[test]
    fn applies_vocabulary_on_whole_words() {
        let entries = parse_vocabulary("Irast => Rust\nGitHub");
        assert_eq!(apply_vocabulary("o projeto irast no github", &entries), "o projeto Rust no GitHub");
        assert_eq!(apply_vocabulary("githubber", &entries), "githubber");
    }

    #[test]
    fn builds_whisper_prompt() {
        assert_eq!(whisper_prompt(&[]), "");
        let entries = parse_vocabulary("GitHub\nWork3 => worktree\nGitHub");
        assert_eq!(whisper_prompt(&entries), "Termos usados: worktree, GitHub.");
    }

    #[test]
    fn voice_commands() {
        assert_eq!(apply_voice_commands("Oi. Nova linha. tudo bem"), "Oi.\nTudo bem");
        assert_eq!(apply_voice_commands("Vamos amanhã ponto de interrogação"), "Vamos amanhã?");
        assert_eq!(apply_voice_commands("Vamos amanhã, ponto de interrogação."), "Vamos amanhã?");
        assert_eq!(apply_voice_commands("Item um, novo parágrafo, item dois."), "Item um\n\nItem dois.");
    }

    #[test]
    fn modes() {
        assert_eq!(apply_mode("Tá bom.", Mode::Chat), "Tá bom");
        assert_eq!(apply_mode("Tá bom?", Mode::Chat), "Tá bom?");
        assert_eq!(apply_mode("Git status.", Mode::Code), "git status");
        assert_eq!(apply_mode("API key.", Mode::Code), "API key");
    }
}

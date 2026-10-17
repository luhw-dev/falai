/// Normaliza o texto do modelo: espaços duplicados (o Nemotron junta frases com dois)
/// e marcas de silêncio do Whisper como "[BLANK_AUDIO]" ou "(música)".
pub fn clean(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut depth = 0u32;
    for c in raw.chars() {
        match c {
            '[' | '(' => depth += 1,
            ']' | ')' if depth > 0 => depth -= 1,
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::clean;

    #[test]
    fn collapses_spaces_and_drops_markers() {
        assert_eq!(clean("  Oi, tudo bem?  Estou aqui. "), "Oi, tudo bem? Estou aqui.");
        assert_eq!(clean("[BLANK_AUDIO] olá (música) mundo"), "olá mundo");
    }
}

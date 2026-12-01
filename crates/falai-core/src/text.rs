/// Hesitações que nunca são conteúdo. Ficam de fora palavras que às vezes são ("né",
/// "tipo", "ah", "um"), porque apagar conteúdo é pior que deixar uma hesitação.
const FILLERS: &[&str] = &["hum", "humm", "hummm", "hmm", "hm", "ãh", "ã", "ãã", "ahn", "hã", "éh", "eh", "uh", "uhm"];

/// Normaliza o texto do modelo: tira marcas de silêncio do Whisper ("[BLANK_AUDIO]",
/// "(música)"), hesitações ("hum", "ãh") e espaços duplicados (o Nemotron junta frases
/// com dois).
pub fn clean(raw: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    // Quando a hesitação abria a frase, a próxima palavra herda a maiúscula.
    let mut capitalize_next = false;

    for word in strip_markers(raw).split_whitespace() {
        let core = word.trim_end_matches([',', '.', '!', '?', '…']);
        if !FILLERS.contains(&core.to_lowercase().as_str()) {
            let word = if capitalize_next { capitalize(word) } else { word.to_string() };
            capitalize_next = false;
            out.push(word);
            continue;
        }

        // "vamos lá hum." -> "vamos lá.": o fim de frase da hesitação passa para a anterior.
        let ending = &word[core.len()..].trim_start_matches(',');
        if let Some(previous) = out.last_mut() {
            if !ending.is_empty() && !previous.ends_with(['.', '!', '?', '…']) {
                let trimmed = previous.trim_end_matches(',').len();
                previous.truncate(trimmed);
                previous.push_str(ending);
            }
        }
        if out.is_empty() || core.chars().next().is_some_and(char::is_uppercase) || !ending.is_empty() {
            capitalize_next = true;
        }
    }
    out.join(" ")
}

fn strip_markers(raw: &str) -> String {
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
    out
}

fn capitalize(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

#[cfg(test)]
mod tests {
    use super::clean;

    #[test]
    fn collapses_spaces_and_drops_markers() {
        assert_eq!(clean("  Oi, tudo bem?  Estou aqui. "), "Oi, tudo bem? Estou aqui.");
        assert_eq!(clean("[BLANK_AUDIO] olá (música) mundo"), "olá mundo");
    }

    #[test]
    fn drops_fillers() {
        assert_eq!(clean("Hum, então a gente vai amanhã."), "Então a gente vai amanhã.");
        assert_eq!(clean("eu acho que ãh a reunião é às duas"), "eu acho que a reunião é às duas");
        assert_eq!(clean("Vamos lá, hum. Depois eh vemos"), "Vamos lá. Depois vemos");
        assert_eq!(clean("Hmm"), "");
    }

    #[test]
    fn keeps_words_that_can_be_content() {
        assert_eq!(clean("Ah, tipo, um projeto, né?"), "Ah, tipo, um projeto, né?");
        assert_eq!(clean("É isso. Eh, é isso"), "É isso. É isso");
    }
}

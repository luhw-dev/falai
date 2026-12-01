# Falai

Ditado por voz 100% local, em Rust + Tauri. Segure uma tecla, fale, solte: o texto aparece onde o cursor estiver. O áudio e o texto nunca saem da máquina.

## O que faz

- **Prévia ao vivo** com o Nemotron (streaming) e **texto final** refeito com o Whisper Large v3 Turbo na GPU, que erra bem menos em português (~1 s para 30 s de fala num M3 Pro).
- **Detecção de fala (Silero VAD):** gravações sem fala não viram texto inventado, o silêncio das pontas é cortado, e no modo mãos livres o ditado pode parar sozinho depois de alguns segundos calado.
- **Vocabulário próprio:** fixa a grafia de termos ("GitHub") e troca erros recorrentes ("Irast => Rust"). No Whisper os termos também entram como prompt, e ele passa a ouvir certo ("Work3" vira "worktree").
- **Prévia ao vivo com o vocabulário:** trocas, grafia e comandos de voz valem também no texto ao vivo. E a prévia aprende sozinha com o texto final: onde o Whisper escreveu um termo do vocabulário e o Nemotron escreveu outra coisa ("supa b" -> "Supabase"), a troca entra no vocabulário depois de duas vezes. Hotwords no próprio Nemotron foram testados (sherpa-onnx 2.x) e descartados: com força suficiente para acertar, espalhavam os termos pelo texto ("Laravelão", "Claude Claude Claude").
- **Aprende com as correções:** depois de colar, acompanha o campo pela Acessibilidade por até 2 minutos; o que você corrigir vira termo do vocabulário, e a mesma correção duas vezes vira troca "errado => certo". Campos de senha nunca são lidos, e só os pares de palavras trocadas ficam guardados.
- **Comandos de voz:** "nova linha", "novo parágrafo", "ponto final", "ponto de interrogação", "ponto de exclamação".
- **Estilo por app:** sem ponto final em mensagens; sem ponto e sem maiúscula automática no terminal e no editor.
- **Revisão por IA local** (Qwen3.5 via llama.cpp, opcional): pontuação, vícios de fala, autocorreções ("às duas, não, às três") e listas, sem responder ao que foi ditado.
- **Edição por voz:** com texto selecionado, segure a tecla de edição e diga o que mudar ("deixa mais formal"); sem seleção, peça um texto novo.
- **Histórico** pesquisável (SQLite local), escolha de microfone, abrir com o sistema e área de transferência preservada por completo ao colar.
- Modelos soltos da memória depois de 10 minutos parado; voltam no próximo ditado.

## Motores

Fala via [sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx), que roda em macOS, Windows e Linux:

- **Nemotron 3.5 Streaming** (NVIDIA, padrão ao vivo): streaming de verdade. ~40 línguas.
- **Parakeet v3**: offline e muito rápido, mas fraco em português do Brasil (escreve "facto", escorrega para o inglês no meio da frase).
- **Whisper** (Large v3 Turbo, Small): cobre mais línguas, mais lento na CPU.

Whisper na GPU via [whisper.cpp](https://github.com/ggml-org/whisper.cpp) (`whisper-rs`, Metal no Mac): **padrão do texto final**. Beam search 5 (o greedy "resumia" a fala, trocando "tô" por "estou" e pulando "vamos lá", e custa o mesmo na GPU), sem silêncio extra no fim (era ele que fazia o Whisper inventar "Obrigado.") e o vocabulário como prompt no formato "Termos usados: a, b." (lista solta sem pontuação fazia o texto sair sem pontuação).

No Nemotron, a língua "pt" usa o prompt de português que pontua. O locale `pt-BR` tira toda a pontuação, e a detecção automática às vezes confunde sotaque brasileiro com francês; por isso o padrão é "pt".

IA via [llama.cpp](https://github.com/ggml-org/llama.cpp) (`llama-cpp-2`, Metal no Mac): Qwen3.5 4B ou 2B em GGUF Q4_K_M.

CoreML não acelerou os modelos de fala (a biblioteca pré-compilada cai na CPU), então eles rodam na CPU.

## Estrutura

- `crates/falai-core`: áudio (cpal), motores, VAD, pós-processamento, IA, catálogo e download de modelos. Sem interface.
- `src-tauri`: bandeja, tecla global, colar no cursor, seleção, histórico, janelas e comandos.
- `ui`: Ajustes e indicador flutuante (HTML/CSS/JS sem build).

## Instalar (macOS, Apple Silicon)

Requisitos: macOS 13 ou mais novo, Xcode Command Line Tools (`xcode-select --install`), [Rust](https://rustup.rs) e CMake (`brew install cmake`).

```bash
git clone https://github.com/luhw-dev/falai.git
cd falai
cargo install tauri-cli --version "^2" --locked
cd src-tauri
cargo tauri build --bundles app        # ~5 min na primeira vez (compila whisper.cpp, llama.cpp e sherpa-onnx)
ditto ../target/release/bundle/macos/Falai.app ~/Applications/Falai.app
open ~/Applications/Falai.app
```

Na primeira vez:

1. Os Ajustes abrem sozinhos. Em **Geral**, clique em **Permitir…** na Acessibilidade e ligue o Falai em Ajustes do Sistema › Privacidade e Segurança › Acessibilidade. Se o Falai já estiver na lista, remova e adicione de novo depois de cada build sem assinatura (o macOS prende a permissão à assinatura).
2. Em **Modelos**, baixe o **Nemotron 3.5 Streaming** (texto ao vivo) e o **Whisper Large v3 Turbo (GPU)** (texto final, ~1,5 GB), e escolha o Whisper em "Refazer a transcrição no fim com".
3. Segure **⌥ Option direito** (dá para trocar em Geral), fale e solte. O macOS pede o microfone no primeiro ditado.

## Desenvolvimento

Requer o mesmo da instalação.

```bash
cargo test
# fala: VAD e motor final opcionais, como o app faz
FALAI_VAD=src-tauri/resources/silero_vad.onnx FALAI_FINAL=whisper-turbo-gpu \
  cargo run --release -p falai-core --example transcribe -- <pasta-modelos> nemotron-3.5-streaming audio.wav pt
# só o texto final, várias gravações, com vocabulário
FALAI_PREVIEW=0 FALAI_FINAL=whisper-turbo-gpu FALAI_PROMPT="Termos usados: worktree, GitHub." \
  cargo run --release -p falai-core --example transcribe -- <pasta-modelos> whisper-turbo-gpu a.wav b.wav pt
# revisão e edição por IA com casos difíceis
cargo run --release -p falai-core --example revise -- <pasta-modelos> qwen3.5-4b
cd src-tauri && APPLE_SIGNING_IDENTITY=<SHA> cargo tauri build --bundles app
```

Assine com um certificado "Apple Development" fixo: assim o macOS não pede Acessibilidade de novo a cada build.

Para investigar uma transcrição, abra o app com `open --env FALAI_DEBUG_AUDIO=/tmp/falai-last.wav Falai.app`: cada gravação é salva ali (16 kHz) e o log mostra o trecho que o VAD considerou fala.

O perfil release não usa `strip`: o do Xcode 27 corrompia dylibs de proc-macro de forma intermitente ("mis-aligned LINKEDIT string pool").

## Estado por plataforma

| | macOS | Windows | Linux |
|---|---|---|---|
| Motores, áudio e IA | ✓ | portável, não testado | portável, não testado |
| Tecla global | ✓ | falta | falta (Wayland limita) |
| Colar, seleção, app em foco | ✓ | falta (só copia) | falta (só copia) |
| Builds automáticos | falta | falta | falta |

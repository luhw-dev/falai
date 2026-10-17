# Falai

Ditado por voz 100% local, em Rust + Tauri. Segure uma tecla, fale, solte: o texto aparece onde o cursor estiver. O áudio nunca sai da máquina.

## Motores

Todos via [sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx), que roda em macOS, Windows e Linux:

- **Nemotron 3.5 Streaming** (NVIDIA, padrão): streaming de verdade, o texto sai enquanto você fala. ~40 línguas.
- **Parakeet v3**: offline e muito rápido. 25 línguas europeias.
- **Whisper** (Large v3 Turbo, Small): cobre mais línguas, mais lento na CPU.

No Nemotron, deixe a língua em "Detectar automaticamente": com `pt-BR` ele perde a pontuação, e `pt` sozinho é português de Portugal.

## Estrutura

- `crates/falai-core`: áudio (cpal), motores, catálogo e download de modelos. Sem interface.
- `src-tauri`: bandeja, tecla global, colar no cursor, janelas e comandos.
- `ui`: Ajustes e indicador flutuante (HTML/CSS/JS sem build).

## Desenvolvimento

Requer Rust e `cargo install tauri-cli --version "^2"`.

```bash
cargo test                                   # testes do núcleo e da lógica da tecla
cargo run --release -p falai-core --example transcribe -- <pasta-modelos> nemotron-3.5-streaming audio.wav
cd src-tauri && APPLE_SIGNING_IDENTITY=<SHA> cargo tauri build --bundles app
```

Assine com um certificado "Apple Development" fixo: assim o macOS não pede Acessibilidade de novo a cada build.

Se o build falhar com `mis-aligned LINKEDIT string pool` (bug intermitente do linker do Xcode 27), rode `cargo clean --release` e compile de novo.

## Estado por plataforma

| | macOS | Windows | Linux |
|---|---|---|---|
| Motores e áudio | ✓ | portável, não testado | portável, não testado |
| Tecla global | ✓ | falta | falta (Wayland limita) |
| Colar no cursor | ✓ | falta (só copia) | falta (só copia) |

const { listen } = window.__TAURI__.event;

const card = document.getElementById("card");
const preview = document.getElementById("preview");
const bars = document.getElementById("bars");
const label = document.getElementById("label");

// Barras simétricas; o peso dá o formato de onda.
const WEIGHTS = [0.35, 0.6, 0.85, 1, 0.85, 0.6, 0.35, 0.6, 0.85, 1, 0.85, 0.6, 0.35];
const barEls = WEIGHTS.map(() => bars.appendChild(document.createElement("span")));

let phase = "idle";
let text = "";

function render() {
  // Revisando tem a mesma cara de transcrevendo (spinner e rótulo).
  card.className = `card ${phase === "revising" ? "transcribing" : phase}`;
  // A prévia continua visível na transcrição final, para o texto não sumir e voltar colado.
  const showPreview = text && ["recording", "transcribing", "revising"].includes(phase);
  card.classList.toggle("compact", !showPreview);
  preview.textContent = showPreview ? text : "";
}

listen("status", ({ payload }) => {
  phase = payload.phase;
  if (phase === "transcribing") label.textContent = "Transcrevendo…";
  if (phase === "revising") label.textContent = "Revisando…";
  if (phase === "error") label.textContent = payload.message;
  if (phase === "idle") text = "";
  render();
});

listen("preview", ({ payload }) => {
  text = payload;
  render();
});

listen("level", ({ payload }) => {
  barEls.forEach((bar, i) => {
    bar.style.height = `${4 + 18 * payload * WEIGHTS[i]}px`;
  });
});

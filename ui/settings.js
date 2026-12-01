const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const $ = (id) => document.getElementById(id);
let state = null;

const TRIGGERS = [
  ["rightOption", "⌥ Option direito"],
  ["rightCommand", "⌘ Command direito"],
  ["rightControl", "⌃ Control direito"],
  ["function", "fn / 🌐"],
];
const MODES = [
  ["default", "Normal"],
  ["chat", "Mensagens"],
  ["formal", "Formal"],
  ["code", "Código"],
];
const ENGINE_TAG = {
  nemotronStreaming: "Streaming",
  nemoTransducer: "Parakeet",
  whisper: "Whisper",
  whisperGpu: "Whisper GPU",
  llm: "IA",
};

function el(tag, props = {}, children = []) {
  const node = Object.assign(document.createElement(tag), props);
  node.append(...children);
  return node;
}

function options(select, entries, value) {
  select.replaceChildren(...entries.map(([v, label]) => el("option", { value: v ?? "", textContent: label })));
  select.value = value ?? "";
}

/** Não sobrescreve um campo que a pessoa está editando. */
function editing(node) {
  return node.contains(document.activeElement);
}

// --- Abas ---------------------------------------------------------------

for (const button of $("tabs").children) {
  button.onclick = () => {
    for (const b of $("tabs").children) b.classList.toggle("active", b === button);
    for (const tab of document.querySelectorAll(".tab")) tab.classList.toggle("active", tab.id === button.dataset.tab);
    if (button.dataset.tab === "history") loadHistory();
  };
}

// --- Estado -------------------------------------------------------------

function statusText({ status, models }) {
  const loaded = models.find((m) => m.id === status.loadedModel);
  switch (status.phase) {
    case "recording": return "Gravando…";
    case "transcribing": return "Transcrevendo…";
    case "revising": return "Revisando…";
    case "loading": return "Carregando modelos…";
    case "error": return status.message;
    default:
      if (!loaded) return "Nenhum modelo pronto: baixe um na aba Modelos.";
      return status.standby ? `Em espera · ${loaded.name} (carrega no próximo ditado)` : `Pronto · ${loaded.name}`;
  }
}

function sizeText(mb) {
  return mb >= 1000 ? `${(mb / 1000).toFixed(1)} GB` : `${mb} MB`;
}

function modelRow(model, selectedId, onSelect) {
  const selected = selectedId === model.id;
  const actions = el("div", { className: "actions" });

  if (model.progress != null) {
    actions.append(
      el("progress", { max: 1, value: model.progress }),
      el("button", { className: "secondary", textContent: "Cancelar", onclick: () => invoke("cancel_download", { id: model.id }) }),
    );
  } else if (!model.downloaded) {
    actions.append(
      el("button", {
        textContent: "Baixar",
        onclick: async () => {
          await invoke("download_model", { id: model.id });
          await onSelect();
        },
      }),
    );
  } else {
    const inUse = state.status.loadedModel === model.id;
    const label = selected ? (inUse || model.engine === "llm" ? "Escolhido" : "Carregando…") : "Baixado";
    actions.append(
      el("span", { className: selected ? "granted" : "detail", textContent: label }),
      el("button", {
        className: "link",
        textContent: "Apagar",
        onclick: (event) => {
          event.stopPropagation();
          invoke("delete_model", { id: model.id });
        },
      }),
    );
  }

  const row = el("div", { className: `item model${selected ? " selected" : ""}${model.downloaded ? " downloaded" : ""}` }, [
    el("span", { className: "pick" }),
    el("div", { className: "info" }, [
      el("div", { className: "title" }, [model.name, el("span", { className: "tag", textContent: ENGINE_TAG[model.engine] })]),
      el("div", { className: "detail", textContent: model.summary }),
      el("div", { className: "meta", textContent: sizeText(model.sizeMb) }),
    ]),
    actions,
  ]);
  if (model.downloaded && !selected) row.onclick = onSelect;
  return row;
}

function renderModels() {
  const { models, settings } = state;
  const speech = models.filter((m) => m.engine !== "llm");
  const llms = models.filter((m) => m.engine === "llm");

  $("speech-models").replaceChildren(...speech.map((m) => modelRow(m, settings.model, () => save({ model: m.id }))));
  $("llm-models").replaceChildren(...llms.map((m) => modelRow(m, settings.llmModel, () => save({ llmModel: m.id }))));

  options(
    $("final-model"),
    [
      [null, "Mesmo modelo ao vivo"],
      ...speech
        .filter((m) => m.id !== settings.model)
        .map((m) => [m.id, m.downloaded ? m.name : `${m.name} (baixe na lista acima)`]),
    ],
    // O modelo ao vivo não aparece na lista; escolhido nos dois papéis, vale "mesmo modelo".
    settings.finalModel === settings.model ? null : settings.finalModel,
  );

  $("download-error").hidden = !state.downloadError;
  $("download-error").textContent = state.downloadError ?? "";
}

function renderRules() {
  const container = $("app-rules");
  if (editing(container)) return;
  container.replaceChildren(
    ...state.settings.appRules.map((rule, index) => {
      const input = el("input", { type: "text", value: rule.app, placeholder: "Nome do app" });
      input.onchange = () => updateRule(index, { app: input.value.trim() });
      const select = el("select");
      options(select, MODES, rule.mode);
      select.onchange = () => updateRule(index, { mode: select.value });
      const remove = el("button", { className: "link", textContent: "Remover", onclick: () => removeRule(index) });
      return el("div", { className: "item rule" }, [input, select, remove]);
    }),
  );
}

function updateRule(index, patch) {
  const appRules = state.settings.appRules.map((r, i) => (i === index ? { ...r, ...patch } : r));
  save({ appRules });
}

function removeRule(index) {
  save({ appRules: state.settings.appRules.filter((_, i) => i !== index) });
}

$("add-rule").onclick = async () => {
  await save({ appRules: [...state.settings.appRules, { app: "", mode: "chat" }] });
  $("app-rules").lastElementChild?.querySelector("input")?.focus();
};

function render() {
  const { settings, accessibility, languages, microphones, platform, models } = state;
  $("status").textContent = statusText(state);

  $("permissions").hidden = platform !== "macos";
  $("accessibility").replaceChildren(
    accessibility
      ? el("span", { className: "granted", textContent: "✓ Concedida" })
      : el("button", { textContent: "Permitir", onclick: () => invoke("request_accessibility") }),
  );

  options($("trigger"), TRIGGERS, settings.trigger);
  options(
    $("edit-trigger"),
    [[null, "Desligada"], ...TRIGGERS.filter(([v]) => v !== settings.trigger)],
    settings.editTrigger,
  );
  options($("microphone"), [[null, "Padrão do sistema"], ...microphones.map((m) => [m, m])], settings.microphone);
  options($("language"), languages.map((l) => [l.code, l.name]), settings.language);
  $("auto-stop").value = settings.autoStopSeconds ?? "";
  $("preview").checked = settings.preview;
  $("sounds").checked = settings.sounds;
  $("autostart").checked = state.autostart;

  const llmReady = models.some((m) => m.id === settings.llmModel && m.downloaded);
  $("revise").checked = settings.revise && llmReady;
  $("revise").disabled = !llmReady;
  $("edit-trigger").disabled = !llmReady;
  $("revise-detail").textContent = llmReady
    ? 'Arruma pontuação, tira vícios de fala e autocorreções ("às duas, não, às três"). Adiciona ~1 s.'
    : "Baixe um modelo na seção IA local da aba Modelos para ativar.";
  $("voice-commands").checked = settings.voiceCommands;
  $("learn").checked = settings.learn;
  if (!editing($("vocabulary"))) $("vocabulary").value = settings.vocabulary;
  $("history-enabled").checked = settings.history;

  renderModels();
  renderRules();
}

async function refresh() {
  state = await invoke("get_state");
  render();
}

async function save(patch) {
  // Lê de novo antes de salvar: o aprendizado pode ter mudado o vocabulário desde que
  // esta janela leu o estado, e salvar a cópia velha apagaria o que foi aprendido.
  const { settings } = await invoke("get_state");
  await invoke("update_settings", { new: { ...settings, ...patch } });
  await refresh();
}

const orNull = (value) => (value === "" ? null : value);

$("trigger").onchange = (e) => save({ trigger: e.target.value });
$("edit-trigger").onchange = (e) => save({ editTrigger: orNull(e.target.value) });
$("microphone").onchange = (e) => save({ microphone: orNull(e.target.value) });
$("language").onchange = (e) => save({ language: orNull(e.target.value) });
$("auto-stop").onchange = (e) => save({ autoStopSeconds: e.target.value ? Number(e.target.value) : null });
$("final-model").onchange = (e) => save({ finalModel: orNull(e.target.value) });
$("preview").onchange = (e) => save({ preview: e.target.checked });
$("sounds").onchange = (e) => save({ sounds: e.target.checked });
$("revise").onchange = (e) => save({ revise: e.target.checked });
$("voice-commands").onchange = (e) => save({ voiceCommands: e.target.checked });
$("learn").onchange = (e) => save({ learn: e.target.checked });
$("history-enabled").onchange = (e) => save({ history: e.target.checked });
$("vocabulary").onchange = (e) => save({ vocabulary: e.target.value });
$("autostart").onchange = async (e) => {
  await invoke("set_autostart", { enabled: e.target.checked });
  await refresh();
};

// --- Histórico ----------------------------------------------------------

function formatDate(seconds) {
  return new Date(seconds * 1000).toLocaleString("pt-BR", { dateStyle: "short", timeStyle: "short" });
}

async function loadHistory() {
  const entries = await invoke("history_list", { query: $("history-search").value });
  $("history-empty").hidden = entries.length > 0;
  $("history-list").hidden = entries.length === 0;
  $("history-list").replaceChildren(
    ...entries.map((entry) =>
      el("div", { className: "item entry" }, [
        el("div", { className: "info" }, [
          el("div", { className: "text", textContent: entry.text }),
          el("div", { className: "meta", textContent: [formatDate(entry.createdAt), entry.app].filter(Boolean).join(" · ") }),
        ]),
        el("div", { className: "actions" }, [
          el("button", { className: "secondary", textContent: "Copiar", onclick: () => invoke("copy_text", { text: entry.text }) }),
          el("button", {
            className: "link",
            textContent: "Apagar",
            onclick: async () => {
              await invoke("history_delete", { id: entry.id });
              loadHistory();
            },
          }),
        ]),
      ]),
    ),
  );
}

let searchTimer;
$("history-search").oninput = () => {
  clearTimeout(searchTimer);
  searchTimer = setTimeout(loadHistory, 200);
};
$("history-clear").onclick = async () => {
  await invoke("history_clear");
  loadHistory();
};

// --- Eventos ------------------------------------------------------------

listen("changed", refresh);
listen("status", (event) => {
  refresh();
  // Um ditado acabou de terminar: atualiza a lista se ela estiver à vista.
  if (event.payload.phase === "idle" && $("history").classList.contains("active")) loadHistory();
});
// A permissão de Acessibilidade é concedida fora do app; conferimos ao voltar.
window.addEventListener("focus", refresh);
refresh();

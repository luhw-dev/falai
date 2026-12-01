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
/** Como a tecla aparece desenhada na barra lateral. */
const KEYCAP = {
  rightOption: "⌥ direito",
  rightCommand: "⌘ direito",
  rightControl: "⌃ direito",
  function: "fn",
};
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
    for (const tab of document.querySelectorAll(".tab")) {
      const active = tab.id === button.dataset.tab;
      tab.classList.toggle("active", active);
      if (active) {
        $("page-title").textContent = tab.dataset.title;
        tab.scrollTop = 0;
      }
    }
    document.querySelector(".content").classList.remove("scrolled");
    if (button.dataset.tab === "history") loadHistory();
  };
}

// Linha sob o título só quando o conteúdo rolou, como nas janelas do sistema.
for (const tab of document.querySelectorAll(".tab")) {
  tab.addEventListener("scroll", () => document.querySelector(".content").classList.toggle("scrolled", tab.scrollTop > 0));
}

// --- Estado -------------------------------------------------------------

function renderStatus({ status, models, settings }) {
  const loaded = models.find((m) => m.id === status.loadedModel);
  const [kind, text] = {
    recording: ["recording", "Gravando"],
    transcribing: ["busy", "Transcrevendo"],
    revising: ["busy", "Revisando"],
    loading: ["busy", "Carregando modelos"],
    error: ["error", status.message],
  }[status.phase] ?? (loaded ? [status.standby ? "idle" : "ready", status.standby ? "Em espera" : "Pronto"] : ["idle", "Sem modelo"]);

  $("state-dot").className = `dot ${kind}`;
  $("state-text").textContent = text;
  $("state-model").textContent = loaded
    ? status.standby ? `${loaded.name} (carrega no próximo ditado)` : loaded.name
    : "Baixe um modelo em Modelos.";
  $("state-key").textContent = KEYCAP[settings.trigger] ?? settings.trigger;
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
      el("button", { className: "text-button", textContent: "Cancelar", onclick: (e) => { e.stopPropagation(); invoke("cancel_download", { id: model.id }); } }),
    );
  } else if (!model.downloaded) {
    actions.append(
      el("button", {
        textContent: `Baixar (${sizeText(model.sizeMb)})`,
        onclick: async (e) => {
          e.stopPropagation();
          await invoke("download_model", { id: model.id });
          await onSelect();
        },
      }),
    );
  } else {
    const inUse = state.status.loadedModel === model.id;
    if (selected) {
      const ready = inUse || model.engine === "llm";
      actions.append(el("span", { className: `status-text${ready ? " on" : ""}`, textContent: ready ? "Em uso" : "Carregando…" }));
    }
    actions.append(
      el("button", {
        className: "text-button danger",
        textContent: "Apagar",
        title: `Apagar ${model.name} do disco`,
        onclick: (event) => {
          event.stopPropagation();
          invoke("delete_model", { id: model.id });
        },
      }),
    );
  }

  const choosable = model.downloaded && !selected;
  const row = el("div", { className: `row model${selected ? " selected" : ""}${model.downloaded ? " downloaded" : ""}${choosable ? " choosable" : ""}` }, [
    el("span", { className: "pick" }),
    el("div", { className: "info" }, [
      el("div", { className: "title", textContent: model.name }),
      el("div", { className: "detail", textContent: model.summary }),
      model.downloaded ? el("div", { className: "meta", textContent: sizeText(model.sizeMb) }) : "",
    ]),
    actions,
  ]);
  if (choosable) {
    row.onclick = onSelect;
    row.tabIndex = 0;
    row.onkeydown = (e) => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); onSelect(); } };
  }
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
      const remove = el("button", { className: "text-button danger", textContent: "Remover", onclick: () => removeRule(index) });
      return el("div", { className: "row rule" }, [input, select, remove]);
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
  renderStatus(state);

  $("permissions").hidden = platform !== "macos";
  $("accessibility").replaceChildren(
    accessibility
      ? el("span", { className: "granted", textContent: "✓ Concedida" })
      : el("button", { textContent: "Permitir…", onclick: () => invoke("request_accessibility") }),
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
    ? "Arruma a pontuação e tira vícios de fala e autocorreções (“às duas, não, às três”). Leva cerca de 1 segundo a mais."
    : "Para ligar, baixe um modelo em Modelos › IA local.";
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
      el("div", { className: "row entry" }, [
        el("div", { className: "info" }, [
          el("div", { className: "text", textContent: entry.text }),
          el("div", { className: "meta", textContent: [formatDate(entry.createdAt), entry.app].filter(Boolean).join(" · ") }),
        ]),
        el("div", { className: "actions" }, [
          el("button", { className: "text-button", textContent: "Copiar", onclick: () => invoke("copy_text", { text: entry.text }) }),
          el("button", {
            className: "text-button danger",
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
// Dois cliques: o primeiro pede confirmação no próprio botão (diálogos bloqueiam a janela).
let clearTimer;
$("history-clear").onclick = async (event) => {
  const button = event.currentTarget;
  if (!button.dataset.confirm) {
    button.dataset.confirm = "1";
    button.textContent = "Clique de novo para apagar tudo";
    clearTimeout(clearTimer);
    clearTimer = setTimeout(() => {
      delete button.dataset.confirm;
      button.textContent = "Apagar todo o histórico…";
    }, 3000);
    return;
  }
  clearTimeout(clearTimer);
  delete button.dataset.confirm;
  button.textContent = "Apagar todo o histórico…";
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

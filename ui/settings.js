const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const $ = (id) => document.getElementById(id);
let state = null;

const ENGINE_TAG = {
  nemotronStreaming: "Streaming",
  nemoTransducer: "Parakeet",
  whisper: "Whisper",
};

function statusText({ status, models }) {
  const loaded = models.find((m) => m.id === status.loadedModel);
  switch (status.phase) {
    case "recording": return "Gravando…";
    case "transcribing": return "Transcrevendo…";
    case "loading": return "Carregando modelo…";
    case "error": return status.message;
    default: return loaded ? `Pronto · ${loaded.name}` : "Nenhum modelo pronto: baixe um abaixo.";
  }
}

function sizeText(mb) {
  return mb >= 1000 ? `${(mb / 1000).toFixed(1)} GB` : `${mb} MB`;
}

function el(tag, props = {}, children = []) {
  const node = Object.assign(document.createElement(tag), props);
  node.append(...children);
  return node;
}

function renderModels() {
  const { models, settings, status } = state;
  $("models").replaceChildren(
    ...models.map((model) => {
      const selected = settings.model === model.id;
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
              await save({ model: model.id });
            },
          }),
        );
      } else {
        const label = selected ? (status.loadedModel === model.id ? "Em uso" : "Carregando…") : "Baixado";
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
      if (model.downloaded && !selected) row.onclick = () => save({ model: model.id });
      return row;
    }),
  );
}

function render() {
  const { settings, accessibility, languages, downloadError, platform } = state;
  $("status").textContent = statusText(state);

  $("accessibility-row").hidden = platform !== "macos";
  $("accessibility").replaceChildren(
    accessibility
      ? el("span", { className: "granted", textContent: "✓ Concedida" })
      : el("button", { textContent: "Permitir", onclick: () => invoke("request_accessibility") }),
  );

  const language = $("language");
  if (!language.options.length) {
    language.append(...languages.map((l) => el("option", { value: l.code ?? "", textContent: l.name })));
  }
  language.value = settings.language ?? "";
  $("trigger").value = settings.trigger;
  $("preview").checked = settings.preview;
  $("sounds").checked = settings.sounds;

  $("download-error").hidden = !downloadError;
  $("download-error").textContent = downloadError ?? "";
  renderModels();
}

async function refresh() {
  state = await invoke("get_state");
  render();
}

async function save(patch) {
  await invoke("update_settings", { new: { ...state.settings, ...patch } });
  await refresh();
}

$("trigger").onchange = (e) => save({ trigger: e.target.value });
$("language").onchange = (e) => save({ language: e.target.value || null });
$("preview").onchange = (e) => save({ preview: e.target.checked });
$("sounds").onchange = (e) => save({ sounds: e.target.checked });

listen("changed", refresh);
listen("status", refresh);
// A permissão de Acessibilidade é concedida fora do app; conferimos ao voltar.
window.addEventListener("focus", refresh);
refresh();

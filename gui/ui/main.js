// narou.rs かんたん起動ランチャーの画面制御。
// Rust 側のコマンド (invoke) とイベント (listen) でサーバー状態と同期する。

const invoke = window.__TAURI__.core.invoke;
const listen = window.__TAURI__.event.listen;

const el = {
  pill: document.getElementById("status-pill"),
  baseUrl: document.getElementById("base-url"),
  initBadge: document.getElementById("init-badge"),
  libraryPath: document.getElementById("library-path"),
  error: document.getElementById("error-banner"),
  log: document.getElementById("log"),
  btnMain: document.getElementById("btn-main"),
  btnBrowser: document.getElementById("btn-browser"),
  btnRestart: document.getElementById("btn-restart"),
  btnStop: document.getElementById("btn-stop"),
  btnQuit: document.getElementById("btn-quit"),
  btnChoose: document.getElementById("btn-choose"),
  btnOpenFolder: document.getElementById("btn-open-folder"),
};

let busy = false;

function showError(message) {
  if (!message) {
    el.error.hidden = true;
    el.error.textContent = "";
    return;
  }
  el.error.hidden = false;
  el.error.textContent = String(message);
}

function appendLogLine(line) {
  const text = el.log.textContent;
  el.log.textContent = text ? text + "\n" + line : line;
  const lines = el.log.textContent.split("\n");
  if (lines.length > 400) {
    el.log.textContent = lines.slice(lines.length - 400).join("\n");
  }
  el.log.scrollTop = el.log.scrollHeight;
}

function renderLogs(logs) {
  el.log.textContent = (logs || []).join("\n");
  el.log.scrollTop = el.log.scrollHeight;
}

function setPill(text, kind) {
  el.pill.textContent = text;
  el.pill.className = "pill" + (kind ? " pill-" + kind : "");
}

function render(state) {
  el.libraryPath.textContent = state.library_dir;
  el.baseUrl.textContent = state.base_url || "—";
  if (state.initialized) {
    el.initBadge.textContent = "初期化済み";
    el.initBadge.className = "badge badge-ok";
  } else {
    el.initBadge.textContent = "未初期化 (起動時に自動作成)";
    el.initBadge.className = "badge";
  }

  if (state.running) {
    setPill("起動中", "ok");
    el.btnMain.textContent = "Web UI を開く";
    el.btnMain.disabled = busy;
    el.btnBrowser.disabled = busy;
    el.btnRestart.disabled = busy;
    el.btnStop.disabled = busy;
  } else if (state.starting || busy) {
    setPill("起動しています…", "");
    el.btnMain.textContent = "起動しています…";
    el.btnMain.disabled = true;
    el.btnBrowser.disabled = true;
    el.btnRestart.disabled = true;
    el.btnStop.disabled = true;
  } else {
    setPill("停止中", "idle");
    el.btnMain.textContent = "サーバーを起動して Web UI を開く";
    el.btnMain.disabled = false;
    el.btnBrowser.disabled = true;
    el.btnRestart.disabled = true;
    el.btnStop.disabled = true;
  }
  el.btnQuit.disabled = busy && state.starting;
}

async function refresh(withLogs) {
  try {
    const state = await invoke("get_state");
    render(state);
    if (withLogs) {
      renderLogs(state.logs);
    }
    return state;
  } catch (e) {
    showError(e);
    return null;
  }
}

async function runBusy(fn) {
  busy = true;
  showError("");
  await refresh(false);
  try {
    await fn();
  } catch (e) {
    showError(e);
    document.getElementById("log-details").open = true;
  } finally {
    busy = false;
    await refresh(true);
  }
}

async function openWebui() {
  await invoke("open_webui");
}

async function ensureStartedAndOpen() {
  await runBusy(async () => {
    await invoke("start_server");
    await openWebui();
  });
}

el.btnMain.addEventListener("click", async () => {
  const state = await refresh(false);
  if (state && state.running) {
    await runBusy(openWebui);
  } else {
    await ensureStartedAndOpen();
  }
});

el.btnRestart.addEventListener("click", () => {
  runBusy(async () => {
    await invoke("restart_server");
    await openWebui();
  });
});

el.btnStop.addEventListener("click", () => {
  runBusy(async () => {
    await invoke("stop_server");
  });
});

el.btnBrowser.addEventListener("click", () => {
  runBusy(async () => {
    await invoke("open_browser");
  });
});

el.btnQuit.addEventListener("click", () => {
  invoke("quit_app");
});

el.btnChoose.addEventListener("click", () => {
  runBusy(async () => {
    const chosen = await invoke("choose_library");
    if (chosen) {
      // ライブラリが変わったらサーバーを作り直す。
      await invoke("restart_server");
      await openWebui();
    }
  });
});

el.btnOpenFolder.addEventListener("click", async () => {
  try {
    await invoke("open_library_folder");
  } catch (e) {
    showError(e);
  }
});

async function init() {
  await listen("log-line", (event) => {
    appendLogLine(String(event.payload));
  });
  await listen("server-ready", async () => {
    showError("");
    await refresh(true);
    try {
      await openWebui();
    } catch (e) {
      showError(e);
    }
    await refresh(false);
  });
  await listen("server-exited", async () => {
    await refresh(false);
  });
  await listen("gui-error", (event) => {
    showError(event.payload);
    document.getElementById("log-details").open = true;
  });

  const state = await refresh(true);
  if (state && state.running) {
    try {
      await openWebui();
    } catch (e) {
      showError(e);
    }
  } else if (state && !state.starting) {
    // Rust 側の自動起動が間に合わなかった場合の保険。
    ensureStartedAndOpen();
  }
}

init();

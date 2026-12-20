import "./styles.css";
import {
  App,
  applyDocumentTheme,
  applyHostStyleVariables,
} from "@modelcontextprotocol/ext-apps";

interface ConfirmationDetail {
  request_id: string;
  action: string;
  intent: string;
  reason: string;
  category: string;
}

interface LiveState {
  live_active?: boolean;
  connection_state?: string;
  live_status?: string;
  mic_muted?: boolean;
  mic_level?: number;
  user_transcript?: string;
  agent_transcript?: string;
  privacy_blackout?: boolean;
  last_error?: string;
}

interface DisplayEntry {
  id: string;
  name: string;
  logical_width: number;
  logical_height: number;
  is_focused?: boolean;
  is_virtual?: boolean;
}

interface AuditEntry {
  ts?: string;
  event?: string;
  data?: Record<string, unknown>;
}

interface ThemePreset {
  id: string;
  name: string;
  description: string;
  colors: Record<string, string>;
}

interface ColorKeyMeta {
  key: string;
  label: string;
  group: string;
}

interface EndpointTemplate {
  id: string;
  name: string;
  base_url: string;
  default_model: string;
  api_key_optional: boolean;
  placeholder: string;
}

interface EndpointEntry {
  id: string;
  name: string;
  base_url: string;
  default_model: string;
  enabled: boolean;
  has_api_key?: boolean;
  api_key_masked?: string;
  api_key?: string;
}

interface TierRoute {
  provider: string;
  model: string;
}

interface SettingsPayload {
  settings_path: string;
  theme: {
    preset: string;
    colors: Record<string, string>;
    overrides: Record<string, string>;
    corner_radius: number;
    hud_opacity: number;
  };
  gemini: {
    has_saved_key: boolean;
    has_key: boolean;
    key_source: string;
    api_key_masked: string;
    live_model: string;
    available_models: string[];
  };
  endpoints: EndpointEntry[];
  tier_routes: Record<string, TierRoute>;
  presets: ThemePreset[];
  color_keys: ColorKeyMeta[];
  endpoint_templates: EndpointTemplate[];
}

interface DashboardState {
  status?: {
    state?: string;
    reason?: string;
    task_running?: boolean;
    hud_clients?: number;
    confirmation_details?: ConfirmationDetail[];
    live?: LiveState;
  };
  displays?: DisplayEntry[];
  active_window?: {
    title?: string;
    app_class?: string;
  };
  preview?: {
    width?: number;
    height?: number;
    mime_type?: string;
    data_base64?: string;
  } | null;
  recent_audit?: AuditEntry[];
  settings?: SettingsPayload;
  error?: string;
}

const el = <T extends HTMLElement>(id: string): T =>
  document.getElementById(id) as T;

const stateDot = el<HTMLSpanElement>("state-dot");
const stateBadge = el<HTMLSpanElement>("state-badge");
const hudCount = el<HTMLSpanElement>("hud-count");
const bannerError = el<HTMLElement>("banner-error");
const btnTabDashboard = el<HTMLButtonElement>("btn-tab-dashboard");
const btnTabSettings = el<HTMLButtonElement>("btn-tab-settings");
const dashboardView = el<HTMLDivElement>("dashboard-view");
const settingsView = el<HTMLDivElement>("settings-view");

const confCard = el<HTMLElement>("confirmation-card");
const confCategory = el<HTMLSpanElement>("conf-category");
const confIntent = el<HTMLParagraphElement>("conf-intent");
const confReason = el<HTMLParagraphElement>("conf-reason");
const btnConfApprove = el<HTMLButtonElement>("btn-conf-approve");
const btnConfDeny = el<HTMLButtonElement>("btn-conf-deny");

const btnToggleHud = el<HTMLButtonElement>("btn-toggle-hud");
const btnStop = el<HTMLButtonElement>("btn-stop");
const btnToggleMic = el<HTMLButtonElement>("btn-toggle-mic");
const btnToggleLive = el<HTMLButtonElement>("btn-toggle-live");
const privacyBadge = el<HTMLSpanElement>("privacy-badge");
const rmsBar = el<HTMLDivElement>("rms-bar");
const userTranscriptRow = el<HTMLDivElement>("user-transcript-row");
const userTranscript = el<HTMLSpanElement>("user-transcript");
const agentTranscriptRow = el<HTMLDivElement>("agent-transcript-row");
const agentTranscript = el<HTMLSpanElement>("agent-transcript");

const modeExecuteBtn = el<HTMLButtonElement>("mode-execute");
const modeGuideBtn = el<HTMLButtonElement>("mode-guide");
const modelTierSelect = el<HTMLSelectElement>("model-tier");
const displaySelect = el<HTMLSelectElement>("display-select");
const virtualCheckbox = el<HTMLInputElement>("virtual-desktop");
const goalInput = el<HTMLInputElement>("goal-input");
const btnRun = el<HTMLButtonElement>("btn-run");
const btnClearOverlays = el<HTMLButtonElement>("btn-clear-overlays");

const activeWindowMeta = el<HTMLSpanElement>("active-window-meta");
const autoPollCheckbox = el<HTMLInputElement>("auto-poll");
const btnRefresh = el<HTMLButtonElement>("btn-refresh");
const btnAttachContext = el<HTMLButtonElement>("btn-attach-context");
const btnAskChat = el<HTMLButtonElement>("btn-ask-chat");
const previewImg = el<HTMLImageElement>("preview-img");
const previewEmpty = el<HTMLDivElement>("preview-empty");

const auditCount = el<HTMLSpanElement>("audit-count");
const auditList = el<HTMLDivElement>("audit-list");

// Settings elements
const settingsStatus = el<HTMLElement>("settings-status");
const presetGrid = el<HTMLDivElement>("preset-grid");
const themeRadius = el<HTMLInputElement>("theme-radius");
const radiusVal = el<HTMLElement>("radius-val");
const themeOpacity = el<HTMLInputElement>("theme-opacity");
const opacityVal = el<HTMLElement>("opacity-val");
const colorGrid = el<HTMLDivElement>("color-grid");
const btnResetTheme = el<HTMLButtonElement>("btn-reset-theme");
const btnSaveTheme = el<HTMLButtonElement>("btn-save-theme");

const geminiKeyBadge = el<HTMLSpanElement>("gemini-key-badge");
const geminiApiKey = el<HTMLInputElement>("gemini-api-key");
const geminiLiveModel = el<HTMLInputElement>("gemini-live-model");
const btnTestGemini = el<HTMLButtonElement>("btn-test-gemini");
const btnClearGeminiKey = el<HTMLButtonElement>("btn-clear-gemini-key");
const btnSaveGemini = el<HTMLButtonElement>("btn-save-gemini");

const endpointTemplates = el<HTMLDivElement>("endpoint-templates");
const endpointsList = el<HTMLDivElement>("endpoints-list");
const btnSaveEndpoints = el<HTMLButtonElement>("btn-save-endpoints");
const routesList = el<HTMLDivElement>("routes-list");
const btnSaveRoutes = el<HTMLButtonElement>("btn-save-routes");
const allModelsDatalist = el<HTMLDataListElement>("all-models-datalist");

let currentView: "dashboard" | "settings" = "dashboard";
let currentMode: "execute" | "guide" = "execute";
let latestState: DashboardState = {};
let activeSettings: SettingsPayload | null = null;
let draftPreset = "antigravity_dark";
let draftColors: Record<string, string> = {};
let draftEndpoints: EndpointEntry[] = [];
let draftRoutes: Record<string, TierRoute> = {};
const discoveredModels: Record<string, string[]> = {};
const endpointTestStatus: Record<string, { ok?: boolean; text: string }> = {};

let activeConfirmationId: string | null = null;
let pollTimer: number | null = null;
let pollInFlight = false;

const CSS_VAR_MAP: Record<string, string> = {
  background: "--bg",
  surface: "--surface",
  surface_alt: "--surface-alt",
  border: "--border",
  foreground: "--text",
  muted: "--muted",
  accent: "--accent",
  accent_foreground: "--accent-text",
  success: "--success",
  warning: "--warning",
  danger: "--danger",
};

const app = new App({ name: "Antigravity Computer Use", version: "0.1.0" }, {});

function showError(msg: string | null): void {
  if (!msg) {
    bannerError.textContent = "";
    bannerError.classList.add("hidden");
    return;
  }
  bannerError.textContent = msg;
  bannerError.classList.remove("hidden");
}

function showSettingsStatus(msg: string | null): void {
  if (!msg) {
    settingsStatus.textContent = "";
    settingsStatus.classList.add("hidden");
    return;
  }
  settingsStatus.textContent = msg;
  settingsStatus.classList.remove("hidden");
}

const HEX_COLOR_RE = /^#[0-9a-fA-F]{6}$/;

function applyCustomTheme(settings?: SettingsPayload): void {
  if (!settings?.theme) return;
  const rootStyle = document.documentElement.style;
  const isSystemAuto = settings.theme.preset === "system_auto";
  const hasOverrides = Object.keys(settings.theme.overrides || {}).length > 0;
  if (isSystemAuto && !hasOverrides) {
    for (const cssVar of Object.values(CSS_VAR_MAP)) {
      rootStyle.removeProperty(cssVar);
    }
    return;
  }
  const source = isSystemAuto ? settings.theme.overrides : settings.theme.colors;
  for (const [token, cssVar] of Object.entries(CSS_VAR_MAP)) {
    const val = source[token];
    if (val && HEX_COLOR_RE.test(val)) {
      rootStyle.setProperty(cssVar, val);
    } else if (isSystemAuto) {
      rootStyle.removeProperty(cssVar);
    }
  }
}

function updateTierDropdownLabels(settings?: SettingsPayload): void {
  if (!settings?.tier_routes) return;
  const labels: Record<string, string> = {
    fast: "Fast",
    balanced: "Balanced",
    reasoning: "Reasoning",
    lite: "Lite",
  };
  for (const opt of Array.from(modelTierSelect.options)) {
    const route = settings.tier_routes[opt.value];
    if (!route) continue;
    const ep = settings.endpoints.find((e) => e.id === route.provider);
    const providerLabel = route.provider === "gemini" ? "" : `${ep?.name || route.provider}: `;
    opt.textContent = `${labels[opt.value] || opt.value} (${providerLabel}${route.model})`;
  }
}

function summarizeAuditEvent(ev: AuditEntry): string {
  const data = ev.data || {};
  if (typeof data.intent === "string" && data.intent) return data.intent;
  if (typeof data.goal === "string" && data.goal) return data.goal;
  if (typeof data.summary === "string" && data.summary) return data.summary;
  if (typeof data.reason === "string" && data.reason) return data.reason;
  if (typeof data.error === "string" && data.error) return data.error;
  if (typeof data.action === "string" && data.action) return `action=${data.action}`;
  return JSON.stringify(data);
}

function renderDashboard(state: DashboardState): void {
  const stName = state.status?.state || "IDLE";
  stateBadge.textContent = stName;
  stateDot.className = "state-dot";
  if (stName === "ACTUATING" || stName === "GUIDING") {
    stateDot.classList.add("active");
  } else if (stName === "AWAITING_CONFIRMATION") {
    stateDot.classList.add("warning");
  } else if (stName === "PAUSED_BY_USER" || stName === "STOPPED") {
    stateDot.classList.add("danger");
  } else {
    stateDot.classList.add("idle");
  }

  hudCount.textContent = `HUD: ${state.status?.hud_clients ?? 0}`;

  const confs = state.status?.confirmation_details || [];
  if (confs.length > 0) {
    const c = confs[0];
    activeConfirmationId = c.request_id;
    confCategory.textContent = c.category || "safety";
    confIntent.textContent = `${c.action}: ${c.intent}`;
    confReason.textContent = c.reason;
    confCard.classList.remove("hidden");
  } else {
    activeConfirmationId = null;
    confCard.classList.add("hidden");
  }

  const live = state.status?.live || {};
  const liveActive = Boolean(live.live_active);
  const micMuted = Boolean(live.mic_muted);
  const micLevel = Math.max(0, Math.min(1, Number(live.mic_level ?? 0)));

  btnToggleLive.textContent = liveActive ? "End Live" : "Start Voice";
  btnToggleLive.className = liveActive ? "btn btn-danger" : "btn btn-primary";
  btnToggleMic.disabled = !liveActive;
  btnToggleMic.textContent = micMuted ? "Unmute" : "Mute";
  rmsBar.style.width = `${liveActive && !micMuted ? Math.round(micLevel * 100) : 0}%`;
  privacyBadge.classList.toggle("hidden", !live.privacy_blackout);

  const uText = live.user_transcript || "";
  const aText = live.agent_transcript || "";
  userTranscript.textContent = uText;
  agentTranscript.textContent = aText;
  userTranscriptRow.classList.toggle("hidden", !liveActive || !uText);
  agentTranscriptRow.classList.toggle("hidden", !liveActive || !aText);

  const prevDisplay = displaySelect.value || "focused";
  const displays = state.displays || [];
  displaySelect.innerHTML = "";
  const focusedOpt = document.createElement("option");
  focusedOpt.value = "focused";
  focusedOpt.textContent = "Focused Display";
  displaySelect.appendChild(focusedOpt);
  for (const d of displays) {
    const opt = document.createElement("option");
    opt.value = d.name;
    const tag = d.is_virtual ? " [virtual]" : d.is_focused ? " [focused]" : "";
    opt.textContent = `${d.name} (${d.logical_width}x${d.logical_height})${tag}`;
    displaySelect.appendChild(opt);
  }
  displaySelect.value = [...displaySelect.options].some((o) => o.value === prevDisplay)
    ? prevDisplay
    : "focused";

  const win = state.active_window;
  activeWindowMeta.textContent =
    win && (win.app_class || win.title)
      ? `${win.app_class || "window"} — ${win.title || ""}`.trim()
      : "No active window";

  if (state.preview?.data_base64) {
    const rawMime = state.preview.mime_type || "image/jpeg";
    const mime = rawMime === "image/png" ? "image/png" : "image/jpeg";
    previewImg.src = `data:${mime};base64,${state.preview.data_base64}`;
    previewImg.classList.remove("hidden");
    previewEmpty.classList.add("hidden");
  } else {
    previewImg.classList.add("hidden");
    previewEmpty.classList.remove("hidden");
  }

  const events = [...(state.recent_audit || [])].reverse();
  auditCount.textContent = `${events.length} event${events.length === 1 ? "" : "s"}`;
  auditList.innerHTML = "";
  if (events.length === 0) {
    const empty = document.createElement("div");
    empty.className = "empty-note";
    empty.textContent = "No audit events recorded yet.";
    auditList.appendChild(empty);
  } else {
    for (const ev of events) {
      const row = document.createElement("div");
      row.className = "audit-item";

      const ts = document.createElement("span");
      ts.className = "audit-ts";
      ts.textContent = ev.ts ? ev.ts.slice(11, 19) : "--:--:--";

      const kind = document.createElement("span");
      const evName = ev.event || "event";
      kind.className = "audit-event";
      if (evName.includes("error") || evName.includes("blocked")) kind.classList.add("err");
      else if (evName.includes("yield") || evName.includes("fallback") || evName.includes("cancel"))
        kind.classList.add("warn");
      kind.textContent = evName;

      const detail = document.createElement("span");
      detail.className = "audit-detail";
      detail.textContent = summarizeAuditEvent(ev);

      row.append(ts, kind, detail);
      auditList.appendChild(row);
    }
  }
}

function hydrateSettingsDraft(settings: SettingsPayload): void {
  activeSettings = settings;
  draftPreset = settings.theme.preset;
  draftColors = { ...settings.theme.colors };
  themeRadius.value = String(settings.theme.corner_radius);
  radiusVal.textContent = `${settings.theme.corner_radius}px`;
  themeOpacity.value = String(settings.theme.hud_opacity);
  opacityVal.textContent = `${Math.round(settings.theme.hud_opacity * 100)}%`;
  geminiLiveModel.value = settings.gemini.live_model || "gemini-4-live";
  draftEndpoints = settings.endpoints.map((ep) => ({ ...ep }));
  draftRoutes = JSON.parse(JSON.stringify(settings.tier_routes || {}));
  renderSettings();
}

function refreshModelsDatalist(): void {
  allModelsDatalist.innerHTML = "";
  const seen = new Set<string>();
  const add = (m: string) => {
    if (!m || seen.has(m)) return;
    seen.add(m);
    const opt = document.createElement("option");
    opt.value = m;
    allModelsDatalist.appendChild(opt);
  };
  for (const m of activeSettings?.gemini.available_models || []) add(m);
  for (const list of Object.values(discoveredModels)) {
    for (const m of list) add(m);
  }
}

function renderSettings(): void {
  if (!activeSettings) return;

  // Presets
  presetGrid.innerHTML = "";
  for (const p of activeSettings.presets) {
    const card = document.createElement("button");
    card.type = "button";
    card.className = `preset-card${draftPreset === p.id ? " active" : ""}`;
    const name = document.createElement("span");
    name.className = "preset-name";
    name.textContent = p.name;
    const sw = document.createElement("div");
    sw.className = "preset-swatches";
    for (const k of ["background", "surface_alt", "foreground", "accent", "success", "danger"]) {
      const dot = document.createElement("span");
      dot.className = "swatch-dot";
      dot.style.background = p.colors[k] || "#000000";
      sw.appendChild(dot);
    }
    card.append(name, sw);
    card.addEventListener("click", () => {
      draftPreset = p.id;
      draftColors = { ...p.colors };
      renderSettings();
      void saveSettingsPatch({ theme: { preset: p.id, reset_colors: true } }, `Applied preset: ${p.name}`);
    });
    presetGrid.appendChild(card);
  }

  // All 15 Colors
  colorGrid.innerHTML = "";
  for (const ck of activeSettings.color_keys) {
    const item = document.createElement("div");
    item.className = "color-item";
    const curVal = draftColors[ck.key] || "#000000";

    const picker = document.createElement("input");
    picker.type = "color";
    picker.value = /^#[0-9a-fA-F]{6}$/.test(curVal) ? curVal : "#000000";

    const lbl = document.createElement("span");
    lbl.className = "color-item-label";
    lbl.textContent = ck.label;

    const hex = document.createElement("input");
    hex.type = "text";
    hex.className = "color-hex";
    hex.value = curVal;

    picker.addEventListener("input", () => {
      const upper = picker.value.toUpperCase();
      hex.value = upper;
      draftColors[ck.key] = upper;
    });
    hex.addEventListener("input", () => {
      const v = hex.value.trim().toUpperCase();
      draftColors[ck.key] = v;
      if (/^#[0-9A-F]{6}$/.test(v)) picker.value = v;
    });

    item.append(picker, lbl, hex);
    colorGrid.appendChild(item);
  }

  // Gemini status badge
  const g = activeSettings.gemini;
  geminiKeyBadge.textContent = g.has_key
    ? `Active (${g.key_source}: ${g.api_key_masked})`
    : "Missing Key";
  geminiKeyBadge.className = g.has_key ? "pill" : "pill pill-warning";

  // Endpoint quick-add templates
  endpointTemplates.innerHTML = "";
  for (const tpl of activeSettings.endpoint_templates) {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "btn btn-secondary";
    btn.textContent = `+ ${tpl.name}`;
    btn.addEventListener("click", () => {
      const id = `${tpl.id}-${Math.floor(1000 + Math.random() * 8999)}`;
      draftEndpoints.push({
        id,
        name: tpl.name,
        base_url: tpl.base_url,
        default_model: tpl.default_model,
        enabled: true,
        api_key: "",
      });
      renderEndpointsAndRoutes();
    });
    endpointTemplates.appendChild(btn);
  }

  renderEndpointsAndRoutes();
}

function renderEndpointsAndRoutes(): void {
  refreshModelsDatalist();
  endpointsList.innerHTML = "";
  if (draftEndpoints.length === 0) {
    const note = document.createElement("div");
    note.className = "empty-note";
    note.textContent = "No custom endpoints added yet. Click '+ llama.cpp (Local / LAN)' or any template above.";
    endpointsList.appendChild(note);
  } else {
    draftEndpoints.forEach((ep, idx) => {
      const card = document.createElement("div");
      card.className = "endpoint-card";

      const head = document.createElement("div");
      head.className = "endpoint-card-head";

      const title = document.createElement("strong");
      title.textContent = ep.name || ep.id;

      const actions = document.createElement("div");
      actions.className = "btn-row";

      const btnTest = document.createElement("button");
      btnTest.type = "button";
      btnTest.className = "btn btn-secondary";
      btnTest.textContent = "Test & Fetch Models";
      btnTest.addEventListener("click", () => void testEndpoint(ep));

      const btnRemove = document.createElement("button");
      btnRemove.type = "button";
      btnRemove.className = "btn btn-danger";
      btnRemove.textContent = "Remove";
      btnRemove.addEventListener("click", () => {
        draftEndpoints.splice(idx, 1);
        renderEndpointsAndRoutes();
      });

      actions.append(btnTest, btnRemove);
      head.append(title, actions);

      const grid = document.createElement("div");
      grid.className = "settings-grid-2";

      const makeInput = (
        label: string,
        val: string,
        placeholder: string,
        type: string,
        onChange: (v: string) => void,
        listId?: string
      ) => {
        const f = document.createElement("label");
        f.className = "field";
        const span = document.createElement("span");
        span.className = "field-label";
        span.textContent = label;
        const inp = document.createElement("input");
        inp.type = type;
        inp.className = "text-input";
        inp.value = val;
        inp.placeholder = placeholder;
        if (listId) inp.setAttribute("list", listId);
        inp.addEventListener("input", () => onChange(inp.value));
        f.append(span, inp);
        return f;
      };

      const nameInput = makeInput("Display Name", ep.name, "My LAN llama.cpp", "text", (v) => {
        ep.name = v;
        title.textContent = v || ep.id;
      });
      const urlInput = makeInput(
        "Base URL (OpenAI /v1)",
        ep.base_url,
        "http://192.168.1.50:8080/v1",
        "text",
        (v) => {
          ep.base_url = v;
        }
      );
      const keyPlaceholder = ep.has_api_key
        ? `Saved (${ep.api_key_masked}) — blank keeps it`
        : "Optional for llama.cpp / Ollama";
      const keyInput = makeInput("API Key (optional)", ep.api_key || "", keyPlaceholder, "password", (v) => {
        ep.api_key = v;
      });
      const modelInput = makeInput(
        "Default Model",
        ep.default_model,
        "e.g. qwen2.5-vl-7b-instruct",
        "text",
        (v) => {
          ep.default_model = v;
        },
        "all-models-datalist"
      );

      grid.append(nameInput, urlInput, keyInput, modelInput);
      card.append(head, grid);

      const st = endpointTestStatus[ep.id];
      if (st) {
        const statusEl = document.createElement("div");
        statusEl.className = `endpoint-status ${st.ok === true ? "ok" : st.ok === false ? "err" : ""}`;
        statusEl.textContent = st.text;
        card.appendChild(statusEl);
      }

      endpointsList.appendChild(card);
    });
  }

  // Tier Routing
  routesList.innerHTML = "";
  for (const tier of ["fast", "balanced", "reasoning", "lite"]) {
    const route = draftRoutes[tier] || { provider: "gemini", model: "" };
    draftRoutes[tier] = route;

    const row = document.createElement("div");
    row.className = "route-row";

    const lbl = document.createElement("span");
    lbl.className = "route-tier-label";
    lbl.textContent = tier;

    const provSel = document.createElement("select");
    provSel.className = "select";
    const gemOpt = document.createElement("option");
    gemOpt.value = "gemini";
    gemOpt.textContent = "Gemini (Google API)";
    provSel.appendChild(gemOpt);
    for (const ep of draftEndpoints) {
      const opt = document.createElement("option");
      opt.value = ep.id;
      opt.textContent = `${ep.name || ep.id} (${ep.base_url})`;
      provSel.appendChild(opt);
    }
    provSel.value = [...provSel.options].some((o) => o.value === route.provider)
      ? route.provider
      : "gemini";

    const modelInp = document.createElement("input");
    modelInp.type = "text";
    modelInp.className = "text-input";
    modelInp.setAttribute("list", "all-models-datalist");
    modelInp.value = route.model || "";
    modelInp.placeholder = "Model ID";

    provSel.addEventListener("change", () => {
      route.provider = provSel.value;
      if (route.provider !== "gemini") {
        const ep = draftEndpoints.find((e) => e.id === route.provider);
        if (ep?.default_model) {
          route.model = ep.default_model;
          modelInp.value = ep.default_model;
        }
      }
    });
    modelInp.addEventListener("input", () => {
      route.model = modelInp.value.trim();
    });

    row.append(lbl, provSel, modelInp);
    routesList.appendChild(row);
  }
}

function render(state: DashboardState): void {
  latestState = state;
  if (state.error) {
    showError(state.error);
  } else if (state.status?.live?.last_error) {
    showError(state.status.live.last_error);
  } else {
    showError(null);
  }

  if (state.settings) {
    applyCustomTheme(state.settings);
    updateTierDropdownLabels(state.settings);
    // Only overwrite form drafts when the user is not actively editing in Settings.
    if (currentView !== "settings" || !activeSettings) {
      hydrateSettingsDraft(state.settings);
    }
  }

  renderDashboard(state);
}

function setView(view: "dashboard" | "settings"): void {
  currentView = view;
  const isSettings = view === "settings";
  btnTabDashboard.classList.toggle("active", !isSettings);
  btnTabSettings.classList.toggle("active", isSettings);
  dashboardView.classList.toggle("hidden", isSettings);
  settingsView.classList.toggle("hidden", !isSettings);
  if (isSettings) {
    showSettingsStatus(null);
    if (latestState.settings) {
      hydrateSettingsDraft(latestState.settings);
    }
    void fetchSettings();
  }
}

function setMode(mode: "execute" | "guide"): void {
  currentMode = mode;
  modeExecuteBtn.classList.toggle("active", mode === "execute");
  modeGuideBtn.classList.toggle("active", mode === "guide");
  btnRun.textContent = mode === "guide" ? "Guide" : "Run";
}

async function fetchSettings(): Promise<void> {
  try {
    const res = await app.callServerTool({
      name: "acu_app_dispatch",
      arguments: { operation: "get_settings", payload: {} },
    });
    const payload = res.structuredContent as { settings?: SettingsPayload } | undefined;
    if (payload?.settings) {
      applyCustomTheme(payload.settings);
      updateTierDropdownLabels(payload.settings);
      hydrateSettingsDraft(payload.settings);
    }
  } catch (err) {
    showSettingsStatus(`Failed to load settings: ${err instanceof Error ? err.message : String(err)}`);
  }
}

async function saveSettingsPatch(patch: Record<string, unknown>, okMessage: string): Promise<void> {
  try {
    const res = await app.callServerTool({
      name: "acu_app_dispatch",
      arguments: { operation: "update_settings", payload: patch },
    });
    if (res.structuredContent) {
      const state = res.structuredContent as DashboardState;
      latestState = state;
      if (state.settings) {
        applyCustomTheme(state.settings);
        updateTierDropdownLabels(state.settings);
        hydrateSettingsDraft(state.settings);
      }
      showSettingsStatus(okMessage);
    }
  } catch (err) {
    showSettingsStatus(`Save failed: ${err instanceof Error ? err.message : String(err)}`);
  }
}

async function testEndpoint(ep: EndpointEntry): Promise<void> {
  endpointTestStatus[ep.id] = { text: "Testing connection..." };
  renderEndpointsAndRoutes();
  try {
    const res = await app.callServerTool({
      name: "acu_app_dispatch",
      arguments: {
        operation: "test_endpoint",
        payload: {
          provider: "openai",
          endpoint_id: ep.id,
          base_url: ep.base_url,
          api_key: ep.api_key || "",
        },
      },
    });
    const tr = (res.structuredContent as { test_result?: Record<string, unknown> } | undefined)?.test_result;
    if (tr?.ok) {
      const models = Array.isArray(tr.models) ? (tr.models as string[]) : [];
      discoveredModels[ep.id] = models;
      if (!ep.default_model && models.length > 0) {
        ep.default_model = models[0];
      }
      endpointTestStatus[ep.id] = {
        ok: true,
        text: `Connected (${tr.latency_ms ?? 0} ms) — ${models.length} model(s): ${models.slice(0, 4).join(", ")}`,
      };
    } else {
      endpointTestStatus[ep.id] = {
        ok: false,
        text: `Error: ${String(tr?.error || "Connection failed")}`,
      };
    }
  } catch (err) {
    endpointTestStatus[ep.id] = {
      ok: false,
      text: `Error: ${err instanceof Error ? err.message : String(err)}`,
    };
  }
  renderEndpointsAndRoutes();
}

async function callDispatch(operation: string, payload: Record<string, unknown> = {}): Promise<void> {
  try {
    const res = await app.callServerTool({
      name: "acu_app_dispatch",
      arguments: { operation, payload },
    });
    if (res.structuredContent) {
      render(res.structuredContent as DashboardState);
    }
  } catch (err) {
    showError(err instanceof Error ? err.message : String(err));
  }
}

async function pollState(): Promise<void> {
  if (pollInFlight || currentView === "settings") return;
  pollInFlight = true;
  try {
    const res = await app.callServerTool({
      name: "acu_app_poll_state",
      arguments: {
        include_screenshot: true,
        display_id: displaySelect.value || "focused",
      },
    });
    if (res.structuredContent) {
      render(res.structuredContent as DashboardState);
    }
  } catch (err) {
    showError(err instanceof Error ? err.message : String(err));
  } finally {
    pollInFlight = false;
  }
}

function syncPolling(): void {
  if (pollTimer !== null) {
    window.clearInterval(pollTimer);
    pollTimer = null;
  }
  if (autoPollCheckbox.checked) {
    pollTimer = window.setInterval(() => {
      void pollState();
    }, 2000);
  }
}

// SDK handlers
app.ontoolinput = () => {
  previewEmpty.textContent = "Connecting to acu-daemon...";
};
app.ontoolresult = (result) => {
  if (result.structuredContent) render(result.structuredContent as DashboardState);
};
app.onhostcontextchanged = (ctx) => {
  if (ctx.theme) applyDocumentTheme(ctx.theme);
  if (ctx.styles?.variables) applyHostStyleVariables(ctx.styles.variables);
  if (activeSettings) applyCustomTheme(activeSettings);
};

// Navigation & Dashboard bindings
btnTabDashboard.addEventListener("click", () => setView("dashboard"));
btnTabSettings.addEventListener("click", () => setView("settings"));
modeExecuteBtn.addEventListener("click", () => setMode("execute"));
modeGuideBtn.addEventListener("click", () => setMode("guide"));
btnToggleHud.addEventListener("click", () => void callDispatch("toggle_pill"));
btnStop.addEventListener("click", () => void callDispatch("emergency_stop", { reason: "MCP_APP_STOP" }));
btnToggleLive.addEventListener("click", () => void callDispatch("toggle_live"));
btnToggleMic.addEventListener("click", () => void callDispatch("toggle_mic"));
btnClearOverlays.addEventListener("click", () => void callDispatch("clear_annotations"));
btnRefresh.addEventListener("click", () => void pollState());
autoPollCheckbox.addEventListener("change", () => syncPolling());
displaySelect.addEventListener("change", () => void pollState());

btnConfApprove.addEventListener("click", () => {
  if (activeConfirmationId)
    void callDispatch("confirm", { request_id: activeConfirmationId, approved: true });
});
btnConfDeny.addEventListener("click", () => {
  if (activeConfirmationId)
    void callDispatch("confirm", { request_id: activeConfirmationId, approved: false });
});

async function submitGoal(): Promise<void> {
  const goal = goalInput.value.trim();
  if (!goal) return;
  goalInput.value = "";
  await callDispatch("submit_prompt", {
    goal,
    mode: currentMode,
    model: modelTierSelect.value,
    display: displaySelect.value || "focused",
    virtual_desktop: virtualCheckbox.checked,
  });
}

btnRun.addEventListener("click", () => void submitGoal());
goalInput.addEventListener("keydown", (e) => {
  if (e.key === "Enter") void submitGoal();
});

// Settings bindings
themeRadius.addEventListener("input", () => {
  radiusVal.textContent = `${themeRadius.value}px`;
});
themeOpacity.addEventListener("input", () => {
  opacityVal.textContent = `${Math.round(Number(themeOpacity.value) * 100)}%`;
});
btnResetTheme.addEventListener("click", () => {
  void saveSettingsPatch({ theme: { preset: draftPreset, reset_colors: true } }, "Theme reset to preset defaults.");
});
btnSaveTheme.addEventListener("click", () => {
  void saveSettingsPatch(
    {
      theme: {
        preset: draftPreset,
        colors: draftColors,
        corner_radius: Number(themeRadius.value),
        hud_opacity: Number(themeOpacity.value),
      },
    },
    "Theme saved and synced to HUD."
  );
});
btnSaveGemini.addEventListener("click", () => {
  const patch: Record<string, unknown> = { live_model: geminiLiveModel.value.trim() || "gemini-4-live" };
  if (geminiApiKey.value.trim()) patch.api_key = geminiApiKey.value.trim();
  geminiApiKey.value = "";
  void saveSettingsPatch({ gemini: patch }, "Gemini settings saved.");
});
btnClearGeminiKey.addEventListener("click", () => {
  geminiApiKey.value = "";
  void saveSettingsPatch({ gemini: { clear_api_key: true } }, "Saved Gemini API key cleared.");
});
btnTestGemini.addEventListener("click", async () => {
  showSettingsStatus("Testing Gemini API connectivity...");
  try {
    const res = await app.callServerTool({
      name: "acu_app_dispatch",
      arguments: {
        operation: "test_endpoint",
        payload: { provider: "gemini", api_key: geminiApiKey.value.trim() },
      },
    });
    const tr = (res.structuredContent as { test_result?: Record<string, unknown> } | undefined)?.test_result;
    showSettingsStatus(
      tr?.ok
        ? `Gemini API connected (${tr.latency_ms ?? 0} ms).`
        : `Gemini test failed: ${String(tr?.error || "Unknown error")}`
    );
  } catch (err) {
    showSettingsStatus(`Gemini test failed: ${err instanceof Error ? err.message : String(err)}`);
  }
});
btnSaveEndpoints.addEventListener("click", () => {
  const payload = draftEndpoints.map((ep) => ({
    id: ep.id,
    name: ep.name,
    base_url: ep.base_url,
    default_model: ep.default_model,
    enabled: ep.enabled,
    ...(ep.api_key && ep.api_key.trim() ? { api_key: ep.api_key.trim() } : {}),
  }));
  void saveSettingsPatch({ endpoints: payload }, "Endpoints saved.");
});
btnSaveRoutes.addEventListener("click", () => {
  void saveSettingsPatch({ tier_routes: draftRoutes }, "Model tier routing saved.");
});

btnAttachContext.addEventListener("click", async () => {
  const win = latestState.active_window;
  const st = latestState.status;
  const text = [
    `Active display: ${displaySelect.value || "focused"}`,
    `Active window: ${win?.app_class || "unknown"} — ${win?.title || ""}`.trim(),
    `acu state: ${st?.state || "IDLE"}`,
  ].join("\n");
  try {
    await app.updateModelContext({ content: [{ type: "text", text }] });
  } catch (err) {
    showError(err instanceof Error ? err.message : String(err));
  }
});

btnAskChat.addEventListener("click", async () => {
  const win = latestState.active_window;
  try {
    await app.sendMessage({
      role: "user",
      content: [
        {
          type: "text",
          text: `Inspect my currently focused desktop window (${win?.app_class || "unknown"} — ${win?.title || ""}) using acu_capture_desktop and tell me what you see.`,
        },
      ],
    });
  } catch (err) {
    showError(err instanceof Error ? err.message : String(err));
  }
});

async function boot(): Promise<void> {
  await app.connect();
  const ctx = app.getHostContext();
  if (ctx?.theme) applyDocumentTheme(ctx.theme);
  if (ctx?.styles?.variables) applyHostStyleVariables(ctx.styles.variables);

  const caps = app.getHostCapabilities();
  if (caps?.updateModelContext) btnAttachContext.classList.remove("hidden");
  if (caps?.message) btnAskChat.classList.remove("hidden");

  if (!latestState.status) await pollState();
  syncPolling();
}

void boot();

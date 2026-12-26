import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  ArrowDown,
  Brain,
  Check,
  ChevronDown,
  ChevronRight,
  Code2,
  Copy,
  Download,
  Eye,
  RefreshCw,
  RotateCcw,
  Search,
  Send,
  SlidersHorizontal,
  Square,
  Terminal,
  Trash2,
  X,
} from "lucide-react";
import { ApiError, runPlaygroundChat } from "../api";
import { Button, INPUT_CLASS } from "../components/UiPrimitives";
import type { ApiKeyView, OpenAiModelEntry } from "../types";
import { formatCompactNumber, formatMs, formatTps } from "../utils/format";

type EffortLevel = "auto" | "none" | "low" | "medium" | "high" | "xhigh" | "max";

interface DebugExchange {
  statusCode?: number;
  requestHeaders?: Record<string, string>;
  requestBody?: Record<string, unknown>;
  responseHeaders?: Record<string, string>;
  rawErrorBody?: string;
}

interface TranscriptEntry {
  id: string;
  role: "user" | "assistant" | "system_log";
  content: string;
  timestamp: number;
  model?: string;
  reasoning?: string;
  proxyUsed?: string | null;
  egressIp?: string | null;
  resolvedModel?: string | null;
  comboUsed?: string | null;
  ttftMs?: number | null;
  latencyMs?: number;
  tokensPerSec?: number | null;
  promptTokens?: number;
  cachedTokens?: number;
  completionTokens?: number;
  totalTokens?: number;
  error?: string;
  isErrorLog?: boolean;
  debug?: DebugExchange;
}

interface ModelOption {
  id: string;
  spec: string;
  displayName: string;
  ownedBy: string;
  contextLength?: number;
  reasoning?: boolean;
  vision?: boolean;
}

interface SlashCommandDef {
  name: string;
  args?: string;
  desc: string;
}

const SLASH_COMMANDS: SlashCommandDef[] = [
  { name: "/help", desc: "Show commands and keyboard shortcuts" },
  { name: "/model", args: "<spec|query>", desc: "Switch active model (partial match supported)" },
  { name: "/models", args: "[filter]", desc: "List available models from catalog" },
  { name: "/system", args: "[prompt|clear]", desc: "View, set, or clear system prompt" },
  { name: "/effort", args: "<auto|none|low|medium|high|xhigh|max>", desc: "Set reasoning_effort" },
  { name: "/temp", args: "<0-2|auto>", desc: "Set or clear temperature" },
  { name: "/max", args: "<tokens|auto>", desc: "Set or clear max_tokens" },
  { name: "/stream", args: "<on|off>", desc: "Toggle SSE streaming" },
  { name: "/session", args: "[id|new]", desc: "Inspect, set, or rotate x-session-id" },
  { name: "/headers", args: "[json|clear]", desc: "View, set, or clear extra HTTP headers JSON" },
  { name: "/payload", args: "[json|clear]", desc: "View, set, or clear extra JSON body fields" },
  { name: "/raw", args: "[on|off]", desc: "Toggle raw HTTP request/response inspector" },
  { name: "/curl", desc: "Print copy-ready curl command ($TESIE_API_KEY)" },
  { name: "/stats", desc: "Show cumulative session token and latency stats" },
  { name: "/export", args: "[json|md]", desc: "Download session transcript" },
  { name: "/rerun", desc: "Re-send the most recent user prompt" },
  { name: "/clear", desc: "Clear terminal output (Ctrl+L)" },
  { name: "/reset", desc: "Clear output, rotate session ID, reset overrides" },
];

const EFFORT_LEVELS: EffortLevel[] = ["auto", "none", "low", "medium", "high", "xhigh", "max"];
const STORAGE_KEY_SETTINGS = "tesie.playground.cli.settings.v1";
const STORAGE_KEY_HISTORY = "tesie.playground.cli.history.v1";
const STORAGE_KEY_MESSAGES = "tesie.playground.cli.messages.v1";
const MAX_HISTORY_ITEMS = 80;
const MAX_PERSISTED_MESSAGES = 40;

let lastCopyAnnouncement = "";

function legacyCopyText(text: string): boolean {
  const previousFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;
  const field = Object.assign(document.createElement("textarea"), { value: text });
  field.setAttribute("readonly", "");
  field.style.cssText = "position:fixed;inset-block-start:0;opacity:0";
  document.body.append(field);
  field.select();
  try {
    return document.execCommand("copy");
  } finally {
    field.remove();
    previousFocus?.focus({ preventScroll: true });
  }
}

async function copyToClipboard(text: string): Promise<boolean> {
  if (!text) return false;
  try {
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text);
      return true;
    }
    return legacyCopyText(text);
  } catch {
    return legacyCopyText(text);
  }
}

function CopyButton({
  text,
  label,
  compact = false,
  className = "",
}: {
  text: string;
  label: string;
  compact?: boolean;
  className?: string;
}) {
  const btnRef = useRef<HTMLButtonElement | null>(null);
  const tipRef = useRef<HTMLSpanElement | null>(null);
  const timerRef = useRef<number | null>(null);
  const [copiedState, setCopiedState] = useState<"idle" | "copied" | "failed">("idle");

  useEffect(() => {
    return () => {
      if (timerRef.current !== null) {
        window.clearTimeout(timerRef.current);
      }
    };
  }, []);

  const handleClick = useCallback(async () => {
    const ok = await copyToClipboard(text);
    const btn = btnRef.current;
    const tip = tipRef.current;
    if (timerRef.current !== null) {
      window.clearTimeout(timerRef.current);
    }

    let message = ok ? "Copied" : "Copy failed";
    if (message === lastCopyAnnouncement) message += "\u00A0";
    lastCopyAnnouncement = message;

    setCopiedState(ok ? "copied" : "failed");
    if (btn) {
      btn.removeAttribute("data-copied");
      btn.removeAttribute("data-failed");
      void btn.offsetWidth;
      btn.setAttribute(ok ? "data-copied" : "data-failed", "");
    }
    if (tip) {
      tip.textContent = "";
      window.requestAnimationFrame(() => {
        if (tipRef.current) tipRef.current.textContent = message;
      });
    }

    timerRef.current = window.setTimeout(() => {
      setCopiedState("idle");
      if (btnRef.current) {
        btnRef.current.removeAttribute("data-copied");
        btnRef.current.removeAttribute("data-failed");
      }
      if (tipRef.current) {
        tipRef.current.textContent = "";
      }
    }, 1800);
  }, [text]);

  return (
    <span className={`relative inline-flex items-center ${className}`}>
      <button
        ref={btnRef}
        type="button"
        onClick={handleClick}
        aria-label={label}
        title={label}
        className={`pg-copy-btn inline-flex items-center justify-center gap-1 rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] text-[var(--text-muted)] transition-colors hover:border-[var(--border-strong)] hover:text-[var(--text-primary)] focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-[var(--accent)] ${
          compact ? "px-1.5 py-0.5 text-[10px]" : "px-2 py-1 font-mono text-[11px]"
        }`}
      >
        {copiedState === "copied" ? (
          <Check className="h-3 w-3 text-[var(--success)]" aria-hidden="true" />
        ) : (
          <Copy className="h-3 w-3" aria-hidden="true" />
        )}
        {!compact && <span>{copiedState === "copied" ? "Copied" : copiedState === "failed" ? "Failed" : "Copy"}</span>}
      </button>
      <span
        ref={tipRef}
        role="status"
        className="pg-copy-tip pointer-events-none absolute -top-7 right-0 z-30 whitespace-nowrap rounded border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-1.5 py-0.5 font-mono text-[10px] font-medium text-[var(--text-primary)] shadow-[var(--shadow-float)]"
      />
    </span>
  );
}

function generateSessionId(): string {
  const rand = Math.random().toString(36).slice(2, 8);
  const ts = Date.now().toString(36).slice(-5);
  return `cli-${ts}-${rand}`;
}

function formatModelSpec(m: OpenAiModelEntry): string {
  if (m.id.includes("/") || m.owned_by === "combo") return m.id;
  if (m.owned_by === "antigravity") return `ag/${m.id}`;
  if (m.owned_by === "ovh") return `ovh/${m.id}`;
  if (m.owned_by === "codex") return `cx/${m.id}`;
  if (m.owned_by === "freebuff") return `fb/${m.id}`;
  if (m.owned_by === "freecode") return `fc/${m.id}`;
  if (m.owned_by === "openai") return `oa/${m.id}`;
  return `oc/${m.id}`;
}

function formatClock(ts: number): string {
  const d = new Date(ts);
  const hh = String(d.getHours()).padStart(2, "0");
  const mm = String(d.getMinutes()).padStart(2, "0");
  const ss = String(d.getSeconds()).padStart(2, "0");
  return `${hh}:${mm}:${ss}`;
}

function isFreebuffSpec(spec: string): boolean {
  const s = spec.trim().toLowerCase();
  return s.startsWith("fb/") || s.startsWith("freebuff/") || s.includes("freebuff");
}

function safeParseJsonObject(raw: string): { ok: true; value: Record<string, unknown> } | { ok: false; error: string } {
  const trimmed = raw.trim();
  if (!trimmed) return { ok: true, value: {} };
  try {
    const parsed: unknown = JSON.parse(trimmed);
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      return { ok: false, error: "Expected a JSON object ({ ... })" };
    }
    return { ok: true, value: parsed as Record<string, unknown> };
  } catch (err) {
    return { ok: false, error: err instanceof Error ? err.message : "Invalid JSON" };
  }
}

function buildCurlCommand(opts: {
  model: string;
  stream: boolean;
  systemPrompt: string;
  sessionId: string;
  effort: EffortLevel;
  temperature: string;
  maxTokens: string;
  extraHeadersRaw: string;
  extraPayloadRaw: string;
  lastUserPrompt?: string;
}): string {
  const origin =
    typeof window !== "undefined" && window.location?.origin
      ? window.location.origin
      : "http://127.0.0.1:20129";
  const messages: Array<{ role: string; content: string }> = [];
  if (opts.systemPrompt.trim()) {
    messages.push({ role: "system", content: opts.systemPrompt.trim() });
  }
  messages.push({ role: "user", content: opts.lastUserPrompt || "Hello from Tesie CLI" });

  const body: Record<string, unknown> = {
    model: opts.model.trim() || "oc/deepseek-v4.1-flash-free",
    stream: opts.stream,
    messages,
  };
  const tempNum = Number(opts.temperature);
  if (opts.temperature.trim() && Number.isFinite(tempNum)) {
    body.temperature = tempNum;
  }
  const maxNum = Number(opts.maxTokens);
  if (opts.maxTokens.trim() && Number.isFinite(maxNum) && maxNum > 0) {
    body.max_tokens = Math.round(maxNum);
  }
  if (opts.effort !== "auto") {
    body.reasoning_effort = opts.effort;
  }
  const parsedPayload = safeParseJsonObject(opts.extraPayloadRaw);
  if (parsedPayload.ok) {
    Object.assign(body, parsedPayload.value);
  }

  const lines = [
    `curl -N -sS ${origin}/v1/chat/completions \\`,
    `  -H "Content-Type: application/json" \\`,
    `  -H "Authorization: Bearer $TESIE_API_KEY" \\`,
  ];
  if (opts.sessionId.trim()) {
    lines.push(`  -H "x-session-id: ${opts.sessionId.trim().replace(/"/g, '\\"')}" \\`);
  }
  const parsedHeaders = safeParseJsonObject(opts.extraHeadersRaw);
  if (parsedHeaders.ok) {
    for (const [k, v] of Object.entries(parsedHeaders.value)) {
      if (k.toLowerCase() === "authorization") continue;
      lines.push(`  -H "${k}: ${String(v).replace(/"/g, '\\"')}" \\`);
    }
  }
  const json = JSON.stringify(body, null, 2).replace(/'/g, "'\\''");
  lines.push(`  -d '${json}'`);
  return lines.join("\n");
}

function downloadFile(filename: string, content: string, mime: string) {
  const blob = new Blob([content], { type: mime });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  a.remove();
  URL.revokeObjectURL(url);
}

interface PersistedSettings {
  model?: string;
  stream?: boolean;
  systemPrompt?: string;
  effort?: EffortLevel;
  temperature?: string;
  maxTokens?: string;
  showRaw?: boolean;
  sessionId?: string;
  extraHeadersRaw?: string;
  extraPayloadRaw?: string;
}

function loadSettings(): PersistedSettings {
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY_SETTINGS);
    return raw ? (JSON.parse(raw) as PersistedSettings) : {};
  } catch {
    return {};
  }
}

function loadHistory(): string[] {
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY_HISTORY);
    const parsed: unknown = raw ? JSON.parse(raw) : [];
    return Array.isArray(parsed) ? parsed.filter((x): x is string => typeof x === "string") : [];
  } catch {
    return [];
  }
}

function loadMessages(): TranscriptEntry[] {
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY_MESSAGES);
    const parsed: unknown = raw ? JSON.parse(raw) : [];
    return Array.isArray(parsed) ? (parsed as TranscriptEntry[]) : [];
  } catch {
    return [];
  }
}

function formatHelpText(): string {
  const lines = [
    "Commands:",
    ...SLASH_COMMANDS.map((c) => {
      const cmd = c.args ? `${c.name} ${c.args}` : c.name;
      return `  ${cmd.padEnd(42)} ${c.desc}`;
    }),
    "",
    "Shortcuts:",
    "  Enter                  Send prompt or run command (IME-safe)",
    "  Shift+Enter            Insert newline",
    "  ArrowUp / ArrowDown    Navigate prompt history or command palette",
    "  Tab                    Autocomplete slash command or model spec",
    "  Esc / Ctrl+C           Abort active stream or close palette",
    "  Ctrl+L                 Clear terminal transcript",
  ];
  return lines.join("\n");
}

export const PlaygroundView = memo(function PlaygroundView({
  models,
  keys = [],
  initialModel,
  onCompleted,
}: {
  models: OpenAiModelEntry[];
  keys?: ApiKeyView[];
  initialModel: string;
  onCompleted: () => void;
}) {
  const initialSettings = useMemo(() => loadSettings(), []);
  const [model, setModel] = useState(
    initialModel || initialSettings.model || "oc/deepseek-v4.1-flash-free",
  );
  const [stream, setStream] = useState(initialSettings.stream ?? true);
  const [apiKey, setApiKey] = useState("");
  const [systemPrompt, setSystemPrompt] = useState(
    initialSettings.systemPrompt ?? "You are a helpful, concise engineering assistant.",
  );
  const [effort, setEffort] = useState<EffortLevel>(initialSettings.effort ?? "auto");
  const [temperature, setTemperature] = useState(initialSettings.temperature ?? "");
  const [maxTokens, setMaxTokens] = useState(initialSettings.maxTokens ?? "");
  const [sessionId, setSessionId] = useState(
    () => initialSettings.sessionId || generateSessionId(),
  );
  const [extraHeadersRaw, setExtraHeadersRaw] = useState(initialSettings.extraHeadersRaw ?? "");
  const [extraPayloadRaw, setExtraPayloadRaw] = useState(initialSettings.extraPayloadRaw ?? "");
  const [showRaw, setShowRaw] = useState(initialSettings.showRaw ?? false);
  const [configOpen, setConfigOpen] = useState(false);
  const [modelPickerOpen, setModelPickerOpen] = useState(false);
  const [modelSearch, setModelSearch] = useState("");

  const [input, setInput] = useState("");
  const [messages, setMessages] = useState<TranscriptEntry[]>(() => loadMessages());
  const [history, setHistory] = useState<string[]>(() => loadHistory());
  const [historyIdx, setHistoryIdx] = useState(-1);
  const draftRef = useRef("");

  const [running, setRunning] = useState(false);
  const [lastStatusCode, setLastStatusCode] = useState<number | null>(null);
  const [expandedReasoning, setExpandedReasoning] = useState<Record<string, boolean>>({});
  const [expandedRaw, setExpandedRaw] = useState<Record<string, boolean>>({});
  const [showJumpBottom, setShowJumpBottom] = useState(false);
  const [acIndex, setAcIndex] = useState(0);

  const abortRef = useRef<AbortController | null>(null);
  const scrollContainerRef = useRef<HTMLDivElement | null>(null);
  const isPinnedBottomRef = useRef(true);
  const composerRef = useRef<HTMLTextAreaElement | null>(null);
  const pickerRef = useRef<HTMLDivElement | null>(null);
  const pickerSearchRef = useRef<HTMLInputElement | null>(null);
  const rafIdRef = useRef<number | null>(null);
  const pendingProgressRef = useRef<{
    asstId: string;
    content: string;
    reasoning?: string;
    proxyUsed?: string | null;
    egressIp?: string | null;
    resolvedModel?: string | null;
    comboUsed?: string | null;
    ttftMs?: number | null;
    elapsedMs: number;
    liveTps?: number | null;
    approxTokens?: number;
  } | null>(null);

  const anyEnabledKeyExists = keys.some((k) => k.enabled);

  useEffect(() => {
    if (initialModel) {
      setModel(initialModel);
    }
  }, [initialModel]);

  useEffect(() => {
    try {
      const payload: PersistedSettings = {
        model,
        stream,
        systemPrompt,
        effort,
        temperature,
        maxTokens,
        showRaw,
        sessionId,
        extraHeadersRaw,
        extraPayloadRaw,
      };
      window.localStorage.setItem(STORAGE_KEY_SETTINGS, JSON.stringify(payload));
    } catch {
      // ignore storage quota errors
    }
  }, [
    model,
    stream,
    systemPrompt,
    effort,
    temperature,
    maxTokens,
    showRaw,
    sessionId,
    extraHeadersRaw,
    extraPayloadRaw,
  ]);

  useEffect(() => {
    try {
      window.localStorage.setItem(
        STORAGE_KEY_HISTORY,
        JSON.stringify(history.slice(-MAX_HISTORY_ITEMS)),
      );
    } catch {
      // ignore
    }
  }, [history]);

  useEffect(() => {
    if (running) return;
    try {
      const slim = messages.slice(-MAX_PERSISTED_MESSAGES).map((m) => ({
        ...m,
        content: m.content.length > 16000 ? `${m.content.slice(0, 16000)}\n…[truncated]` : m.content,
        debug: undefined,
      }));
      window.localStorage.setItem(STORAGE_KEY_MESSAGES, JSON.stringify(slim));
    } catch {
      // ignore
    }
  }, [messages, running]);

  useEffect(() => {
    return () => {
      if (rafIdRef.current !== null) {
        window.cancelAnimationFrame(rafIdRef.current);
        rafIdRef.current = null;
      }
      pendingProgressRef.current = null;
      abortRef.current?.abort();
    };
  }, []);

  // Close model picker on outside click
  useEffect(() => {
    if (!modelPickerOpen) return;
    window.requestAnimationFrame(() => pickerSearchRef.current?.focus());
    const onDown = (e: MouseEvent) => {
      if (pickerRef.current && !pickerRef.current.contains(e.target as Node)) {
        setModelPickerOpen(false);
      }
    };
    document.addEventListener("mousedown", onDown);
    return () => document.removeEventListener("mousedown", onDown);
  }, [modelPickerOpen]);

  const scrollToBottom = useCallback((smooth = false) => {
    const el = scrollContainerRef.current;
    if (!el) return;
    el.scrollTo({ top: el.scrollHeight, behavior: smooth ? "smooth" : "auto" });
    isPinnedBottomRef.current = true;
    setShowJumpBottom(false);
  }, []);

  const handleTranscriptScroll = useCallback(() => {
    const el = scrollContainerRef.current;
    if (!el) return;
    const distance = el.scrollHeight - el.scrollTop - el.clientHeight;
    const nearBottom = distance < 64;
    isPinnedBottomRef.current = nearBottom;
    setShowJumpBottom(!nearBottom && el.scrollHeight > el.clientHeight + 40);
  }, []);

  useEffect(() => {
    if (isPinnedBottomRef.current) {
      const el = scrollContainerRef.current;
      if (el) el.scrollTop = el.scrollHeight;
    }
  }, [messages]);

  const modelOptions = useMemo<ModelOption[]>(() => {
    const list = models.map((m) => ({
      id: m.id,
      spec: formatModelSpec(m),
      displayName: m.display_name || m.id,
      ownedBy: m.owned_by || "other",
      contextLength: m.context_length ?? m.limit?.context,
      reasoning: m.reasoning,
      vision: m.attachment || m.modalities?.includes("image"),
    }));
    return list;
  }, [models]);

  const filteredPickerModels = useMemo(() => {
    const q = modelSearch.trim().toLowerCase();
    if (!q) return modelOptions;
    return modelOptions.filter(
      (m) =>
        m.spec.toLowerCase().includes(q) ||
        m.displayName.toLowerCase().includes(q) ||
        m.ownedBy.toLowerCase().includes(q),
    );
  }, [modelOptions, modelSearch]);

  const activeModelMeta = useMemo(
    () => modelOptions.find((m) => m.spec === model || m.id === model),
    [modelOptions, model],
  );

  const quickModels = useMemo(() => modelOptions.slice(0, 6), [modelOptions]);

  const freebuffSelected = isFreebuffSpec(model);

  const sessionStats = useMemo(() => {
    let reqs = 0;
    let errors = 0;
    let promptTokens = 0;
    let cachedTokens = 0;
    let completionTokens = 0;
    let tpsSum = 0;
    let tpsCount = 0;
    let ttftSum = 0;
    let ttftCount = 0;
    let lastRoute = "";

    for (const m of messages) {
      if (m.role !== "assistant") continue;
      reqs += 1;
      if (m.error) {
        errors += 1;
        continue;
      }
      promptTokens += m.promptTokens ?? 0;
      cachedTokens += m.cachedTokens ?? 0;
      completionTokens += m.completionTokens ?? 0;
      if (typeof m.tokensPerSec === "number" && m.tokensPerSec > 0) {
        tpsSum += m.tokensPerSec;
        tpsCount += 1;
      }
      if (typeof m.ttftMs === "number" && m.ttftMs > 0) {
        ttftSum += m.ttftMs;
        ttftCount += 1;
      }
      if (m.comboUsed || m.resolvedModel || m.proxyUsed) {
        const parts: string[] = [];
        if (m.comboUsed && m.resolvedModel) parts.push(`${m.comboUsed} → ${m.resolvedModel}`);
        else if (m.resolvedModel) parts.push(m.resolvedModel);
        else if (m.comboUsed) parts.push(m.comboUsed);
        if (m.proxyUsed) parts.push(m.proxyUsed);
        lastRoute = parts.join(" · ");
      }
    }

    return {
      reqs,
      errors,
      promptTokens,
      cachedTokens,
      completionTokens,
      avgTps: tpsCount > 0 ? tpsSum / tpsCount : null,
      avgTtft: ttftCount > 0 ? Math.round(ttftSum / ttftCount) : null,
      lastRoute,
    };
  }, [messages]);

  const extraHeadersCheck = useMemo(() => safeParseJsonObject(extraHeadersRaw), [extraHeadersRaw]);
  const extraPayloadCheck = useMemo(() => safeParseJsonObject(extraPayloadRaw), [extraPayloadRaw]);

  const lastUserPrompt = useMemo(() => {
    for (let i = messages.length - 1; i >= 0; i--) {
      if (messages[i].role === "user") return messages[i].content;
    }
    return undefined;
  }, [messages]);

  const curlPreview = useMemo(
    () =>
      buildCurlCommand({
        model,
        stream,
        systemPrompt,
        sessionId,
        effort,
        temperature,
        maxTokens,
        extraHeadersRaw,
        extraPayloadRaw,
        lastUserPrompt,
      }),
    [
      model,
      stream,
      systemPrompt,
      sessionId,
      effort,
      temperature,
      maxTokens,
      extraHeadersRaw,
      extraPayloadRaw,
      lastUserPrompt,
    ],
  );

  // Slash command & model autocomplete suggestions
  const autocompleteItems = useMemo<Array<{ value: string; label: string; hint: string }>>(() => {
    if (!input.startsWith("/") || input.includes("\n")) return [];
    const spaceIdx = input.indexOf(" ");
    if (spaceIdx === -1) {
      const q = input.toLowerCase();
      return SLASH_COMMANDS.filter((c) => c.name.startsWith(q)).map((c) => ({
        value: c.args ? `${c.name} ` : c.name,
        label: c.args ? `${c.name} ${c.args}` : c.name,
        hint: c.desc,
      }));
    }
    const cmd = input.slice(0, spaceIdx).toLowerCase();
    const arg = input.slice(spaceIdx + 1).trim().toLowerCase();
    if (cmd === "/model") {
      return modelOptions
        .filter(
          (m) =>
            !arg ||
            m.spec.toLowerCase().includes(arg) ||
            m.displayName.toLowerCase().includes(arg),
        )
        .slice(0, 10)
        .map((m) => ({
          value: `/model ${m.spec}`,
          label: m.spec,
          hint: m.displayName !== m.spec ? m.displayName : m.ownedBy,
        }));
    }
    if (cmd === "/effort") {
      return EFFORT_LEVELS.filter((lvl) => !arg || lvl.startsWith(arg)).map((lvl) => ({
        value: `/effort ${lvl}`,
        label: lvl,
        hint: lvl === "auto" ? "omit reasoning_effort" : `reasoning_effort="${lvl}"`,
      }));
    }
    if (cmd === "/stream" || cmd === "/raw") {
      return ["on", "off"]
        .filter((v) => !arg || v.startsWith(arg))
        .map((v) => ({ value: `${cmd} ${v}`, label: v, hint: `turn ${cmd.slice(1)} ${v}` }));
    }
    if (cmd === "/export") {
      return [
        { value: "/export md", label: "md", hint: "Markdown transcript" },
        { value: "/export json", label: "json", hint: "Structured JSON (headers masked)" },
      ].filter((x) => !arg || x.label.startsWith(arg));
    }
    return [];
  }, [input, modelOptions]);

  useEffect(() => {
    setAcIndex(0);
  }, [input]);

  const appendLog = useCallback((content: string, isErrorLog = false) => {
    setMessages((prev) => [
      ...prev,
      {
        id: `log-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`,
        role: "system_log",
        content,
        timestamp: Date.now(),
        isErrorLog,
      },
    ]);
    isPinnedBottomRef.current = true;
  }, []);

  const exportTranscript = useCallback(
    (fmt: "md" | "json") => {
      const ts = new Date().toISOString().replace(/[:.]/g, "-").slice(0, 19);
      if (fmt === "json") {
        const sanitized = messages.map((m) => ({
          id: m.id,
          role: m.role,
          timestamp: new Date(m.timestamp).toISOString(),
          model: m.model,
          content: m.content,
          reasoning: m.reasoning,
          error: m.error,
          metrics:
            m.role === "assistant"
              ? {
                  comboUsed: m.comboUsed,
                  resolvedModel: m.resolvedModel,
                  proxyUsed: m.proxyUsed,
                  egressIp: m.egressIp,
                  ttftMs: m.ttftMs,
                  latencyMs: m.latencyMs,
                  tokensPerSec: m.tokensPerSec,
                  promptTokens: m.promptTokens,
                  cachedTokens: m.cachedTokens,
                  completionTokens: m.completionTokens,
                  totalTokens: m.totalTokens,
                }
              : undefined,
          debug: m.debug,
        }));
        downloadFile(
          `tesie-cli-${ts}.json`,
          JSON.stringify({ sessionId, model, exportedAt: new Date().toISOString(), messages: sanitized }, null, 2),
          "application/json",
        );
      } else {
        const lines: string[] = [
          `# Tesie CLI Session`,
          ``,
          `- Session: \`${sessionId}\``,
          `- Model: \`${model}\``,
          `- Exported: ${new Date().toISOString()}`,
          ``,
        ];
        for (const m of messages) {
          if (m.role === "system_log") continue;
          lines.push(`## ${m.role === "user" ? "User" : `Assistant (${m.resolvedModel || m.model || model})`} · ${formatClock(m.timestamp)}`);
          lines.push(``);
          if (m.reasoning) {
            lines.push(`<details><summary>Reasoning (${m.reasoning.length} chars)</summary>\n\n${m.reasoning}\n\n</details>\n`);
          }
          if (m.error) {
            lines.push(`> **Error:** ${m.error}\n`);
          } else {
            lines.push(`${m.content}\n`);
          }
        }
        downloadFile(`tesie-cli-${ts}.md`, lines.join("\n"), "text/markdown");
      }
      appendLog(`Exported ${messages.length} entries as ${fmt.toUpperCase()}.`);
    },
    [appendLog, messages, model, sessionId],
  );

  const sendPrompt = useCallback(
    async (promptText: string, baseMessages?: TranscriptEntry[]) => {
      const prompt = promptText.trim();
      if (!prompt || running) return;

      if (!extraHeadersCheck.ok) {
        appendLog(`Invalid custom headers JSON: ${extraHeadersCheck.error}`, true);
        return;
      }
      if (!extraPayloadCheck.ok) {
        appendLog(`Invalid extra payload JSON: ${extraPayloadCheck.error}`, true);
        return;
      }

      const sourceMessages = baseMessages ?? messages;
      const historyForApi: Array<{ role: "system" | "user" | "assistant"; content: string }> = [];
      if (systemPrompt.trim()) {
        historyForApi.push({ role: "system", content: systemPrompt.trim() });
      }
      for (const m of sourceMessages) {
        if ((m.role === "user" || m.role === "assistant") && !m.error && m.content) {
          historyForApi.push({ role: m.role, content: m.content });
        }
      }
      historyForApi.push({ role: "user", content: prompt });

      const userMsg: TranscriptEntry = {
        id: `u-${Date.now()}`,
        role: "user",
        content: prompt,
        timestamp: Date.now(),
        model: model.trim(),
      };
      const asstId = `a-${Date.now() + 1}`;
      const placeholder: TranscriptEntry = {
        id: asstId,
        role: "assistant",
        content: "",
        timestamp: Date.now(),
        model: model.trim(),
      };

      isPinnedBottomRef.current = true;
      setMessages((prev) => [...(baseMessages ?? prev), userMsg, placeholder]);
      setRunning(true);

      const ctrl = new AbortController();
      abortRef.current = ctrl;

      const parsedTemp = temperature.trim() ? Number(temperature) : null;
      const parsedMax = maxTokens.trim() ? Number(maxTokens) : null;
      const extraHeaders = extraHeadersCheck.value as Record<string, string>;
      const extraPayload = extraPayloadCheck.value;

      try {
        const result = await runPlaygroundChat({
          model: model.trim(),
          messages: historyForApi,
          stream,
          apiKey: apiKey.trim() || undefined,
          sessionId: sessionId.trim() || undefined,
          temperature: parsedTemp !== null && Number.isFinite(parsedTemp) ? parsedTemp : null,
          maxTokens: parsedMax !== null && Number.isFinite(parsedMax) && parsedMax > 0 ? parsedMax : null,
          reasoningEffort: effort !== "auto" ? effort : null,
          extraHeaders: Object.keys(extraHeaders).length > 0 ? extraHeaders : undefined,
          extraPayload: Object.keys(extraPayload).length > 0 ? extraPayload : undefined,
          signal: ctrl.signal,
          onProgress: (p) => {
            pendingProgressRef.current = {
              asstId,
              content: p.content,
              reasoning: p.reasoning,
              proxyUsed: p.proxyUsed,
              egressIp: p.egressIp,
              resolvedModel: p.resolvedModel,
              comboUsed: p.comboUsed,
              ttftMs: p.ttftMs,
              elapsedMs: p.elapsedMs,
              liveTps: p.liveTps,
              approxTokens: p.approxTokens,
            };
            if (rafIdRef.current === null) {
              rafIdRef.current = window.requestAnimationFrame(() => {
                rafIdRef.current = null;
                const snap = pendingProgressRef.current;
                if (!snap) return;
                pendingProgressRef.current = null;
                setMessages((prev) =>
                  prev.map((m) =>
                    m.id === snap.asstId
                      ? {
                          ...m,
                          content: snap.content,
                          reasoning: snap.reasoning,
                          proxyUsed: snap.proxyUsed,
                          egressIp: snap.egressIp,
                          resolvedModel: snap.resolvedModel,
                          comboUsed: snap.comboUsed,
                          ttftMs: snap.ttftMs,
                          latencyMs: snap.elapsedMs,
                          tokensPerSec: snap.liveTps,
                          completionTokens: snap.approxTokens,
                        }
                      : m,
                  ),
                );
              });
            }
          },
        });

        if (rafIdRef.current !== null) {
          window.cancelAnimationFrame(rafIdRef.current);
          rafIdRef.current = null;
        }
        pendingProgressRef.current = null;
        setLastStatusCode(result.statusCode);

        setMessages((prev) =>
          prev.map((m) =>
            m.id === asstId
              ? {
                  ...m,
                  content: result.content,
                  reasoning: result.reasoning,
                  proxyUsed: result.proxyUsed,
                  egressIp: result.egressIp,
                  resolvedModel: result.resolvedModel,
                  comboUsed: result.comboUsed,
                  ttftMs: result.ttftMs,
                  latencyMs: result.latencyMs,
                  tokensPerSec: result.tokensPerSec,
                  promptTokens: result.promptTokens,
                  cachedTokens: result.cachedTokens,
                  completionTokens: result.completionTokens,
                  totalTokens: result.totalTokens,
                  debug: {
                    statusCode: result.statusCode,
                    requestHeaders: result.requestHeaders,
                    requestBody: result.requestBody,
                    responseHeaders: result.responseHeaders,
                  },
                }
              : m,
          ),
        );
        onCompleted();
      } catch (err) {
        if (rafIdRef.current !== null) {
          window.cancelAnimationFrame(rafIdRef.current);
          rafIdRef.current = null;
        }
        pendingProgressRef.current = null;
        const apiErr = err instanceof ApiError ? err : null;
        if (apiErr) setLastStatusCode(apiErr.status);
        const msg = ctrl.signal.aborted
          ? "Aborted by user (Ctrl+C / Esc)"
          : apiErr
            ? `HTTP ${apiErr.status}: ${apiErr.message}`
            : err instanceof Error
              ? err.message
              : "Request failed";

        setMessages((prev) =>
          prev.map((m) =>
            m.id === asstId
              ? {
                  ...m,
                  error: msg,
                  debug: apiErr
                    ? {
                        statusCode: apiErr.status,
                        responseHeaders: apiErr.responseHeaders,
                        rawErrorBody: apiErr.rawBody,
                      }
                    : undefined,
                }
              : m,
          ),
        );
        onCompleted();
      } finally {
        abortRef.current = null;
        setRunning(false);
        window.requestAnimationFrame(() => composerRef.current?.focus());
      }
    },
    [
      apiKey,
      appendLog,
      effort,
      extraHeadersCheck,
      extraPayloadCheck,
      maxTokens,
      messages,
      model,
      onCompleted,
      running,
      sessionId,
      stream,
      systemPrompt,
      temperature,
    ],
  );

  const runSlashCommand = useCallback(
    (rawLine: string) => {
      const trimmed = rawLine.trim();
      const firstSpace = trimmed.indexOf(" ");
      const cmd = (firstSpace === -1 ? trimmed : trimmed.slice(0, firstSpace)).toLowerCase();
      const arg = firstSpace === -1 ? "" : trimmed.slice(firstSpace + 1).trim();

      switch (cmd) {
        case "/help":
        case "/?":
          appendLog(formatHelpText());
          return;
        case "/clear":
          setMessages([]);
          setLastStatusCode(null);
          return;
        case "/reset": {
          const nextSid = generateSessionId();
          setMessages([]);
          setSessionId(nextSid);
          setEffort("auto");
          setTemperature("");
          setMaxTokens("");
          setExtraHeadersRaw("");
          setExtraPayloadRaw("");
          setLastStatusCode(null);
          appendLog(`Session reset. New x-session-id: ${nextSid}`);
          return;
        }
        case "/model": {
          if (!arg) {
            appendLog(`Active model: ${model}${activeModelMeta && activeModelMeta.displayName !== model ? ` (${activeModelMeta.displayName})` : ""}`);
            return;
          }
          const q = arg.toLowerCase();
          const exact = modelOptions.find((m) => m.spec.toLowerCase() === q || m.id.toLowerCase() === q);
          const partial = modelOptions.find(
            (m) => m.spec.toLowerCase().includes(q) || m.displayName.toLowerCase().includes(q),
          );
          const picked = exact?.spec ?? partial?.spec ?? arg;
          setModel(picked);
          const note = exact || partial ? "" : " (custom spec)";
          appendLog(`Model switched → ${picked}${note}`);
          return;
        }
        case "/models": {
          const q = arg.toLowerCase();
          const list = modelOptions.filter(
            (m) =>
              !q ||
              m.spec.toLowerCase().includes(q) ||
              m.displayName.toLowerCase().includes(q) ||
              m.ownedBy.toLowerCase().includes(q),
          );
          if (list.length === 0) {
            appendLog(`No models matching "${arg}".`, true);
            return;
          }
          const lines = [
            `Available models (${list.length}):`,
            ...list.map((m) => {
              const tags: string[] = [];
              if (m.contextLength) tags.push(`ctx ${formatCompactNumber(m.contextLength)}`);
              if (m.vision) tags.push("vision");
              if (m.reasoning) tags.push("think");
              const mark = m.spec === model ? "*" : " ";
              const nameCol = m.displayName !== m.spec ? `  — ${m.displayName}` : "";
              const tagCol = tags.length > 0 ? `  [${tags.join(", ")}]` : "";
              return `${mark} ${m.spec}${nameCol}${tagCol}`;
            }),
          ];
          appendLog(lines.join("\n"));
          return;
        }
        case "/system": {
          if (!arg) {
            appendLog(systemPrompt ? `System prompt:\n${systemPrompt}` : "System prompt is empty.");
            return;
          }
          if (arg.toLowerCase() === "clear" || arg.toLowerCase() === "none") {
            setSystemPrompt("");
            appendLog("System prompt cleared.");
            return;
          }
          setSystemPrompt(arg);
          appendLog(`System prompt updated (${arg.length} chars).`);
          return;
        }
        case "/effort": {
          if (!arg) {
            appendLog(`reasoning_effort: ${effort}`);
            return;
          }
          const lvl = arg.toLowerCase() as EffortLevel;
          if (!EFFORT_LEVELS.includes(lvl)) {
            appendLog(`Invalid effort "${arg}". Use: ${EFFORT_LEVELS.join(" | ")}`, true);
            return;
          }
          setEffort(lvl);
          appendLog(`reasoning_effort → ${lvl}`);
          return;
        }
        case "/temp": {
          if (!arg) {
            appendLog(`temperature: ${temperature || "auto (omitted)"}`);
            return;
          }
          if (arg.toLowerCase() === "auto" || arg.toLowerCase() === "clear") {
            setTemperature("");
            appendLog("temperature cleared (omitted from request).");
            return;
          }
          const n = Number(arg);
          if (!Number.isFinite(n) || n < 0 || n > 2) {
            appendLog(`Invalid temperature "${arg}". Expected 0..2 or "auto".`, true);
            return;
          }
          setTemperature(String(n));
          appendLog(`temperature → ${n}`);
          return;
        }
        case "/max": {
          if (!arg) {
            appendLog(`max_tokens: ${maxTokens || "auto (omitted)"}`);
            return;
          }
          if (arg.toLowerCase() === "auto" || arg.toLowerCase() === "clear") {
            setMaxTokens("");
            appendLog("max_tokens cleared (omitted from request).");
            return;
          }
          const n = Number(arg);
          if (!Number.isFinite(n) || n <= 0) {
            appendLog(`Invalid max_tokens "${arg}". Expected positive integer or "auto".`, true);
            return;
          }
          setMaxTokens(String(Math.round(n)));
          appendLog(`max_tokens → ${Math.round(n)}`);
          return;
        }
        case "/stream": {
          if (!arg) {
            const next = !stream;
            setStream(next);
            appendLog(`SSE streaming → ${next ? "on" : "off"}`);
            return;
          }
          const next = arg.toLowerCase() === "on" || arg.toLowerCase() === "true" || arg === "1";
          const off = arg.toLowerCase() === "off" || arg.toLowerCase() === "false" || arg === "0";
          if (!next && !off) {
            appendLog(`Usage: /stream on | off`, true);
            return;
          }
          setStream(next);
          appendLog(`SSE streaming → ${next ? "on" : "off"}`);
          return;
        }
        case "/session": {
          if (!arg) {
            appendLog(`x-session-id: ${sessionId}`);
            return;
          }
          const nextSid = arg.toLowerCase() === "new" ? generateSessionId() : arg;
          setSessionId(nextSid);
          appendLog(`x-session-id → ${nextSid}`);
          return;
        }
        case "/headers": {
          if (!arg) {
            appendLog(extraHeadersRaw.trim() ? `Extra headers:\n${extraHeadersRaw}` : "No extra headers configured.");
            return;
          }
          if (arg.toLowerCase() === "clear" || arg.toLowerCase() === "none") {
            setExtraHeadersRaw("");
            appendLog("Extra headers cleared.");
            return;
          }
          const check = safeParseJsonObject(arg);
          if (!check.ok) {
            appendLog(`Invalid headers JSON: ${check.error}`, true);
            return;
          }
          setExtraHeadersRaw(JSON.stringify(check.value, null, 2));
          appendLog(`Extra headers updated (${Object.keys(check.value).length} keys).`);
          return;
        }
        case "/payload": {
          if (!arg) {
            appendLog(extraPayloadRaw.trim() ? `Extra payload:\n${extraPayloadRaw}` : "No extra payload fields configured.");
            return;
          }
          if (arg.toLowerCase() === "clear" || arg.toLowerCase() === "none") {
            setExtraPayloadRaw("");
            appendLog("Extra payload fields cleared.");
            return;
          }
          const check = safeParseJsonObject(arg);
          if (!check.ok) {
            appendLog(`Invalid payload JSON: ${check.error}`, true);
            return;
          }
          setExtraPayloadRaw(JSON.stringify(check.value, null, 2));
          appendLog(`Extra payload updated (${Object.keys(check.value).length} fields).`);
          return;
        }
        case "/raw": {
          if (!arg) {
            const next = !showRaw;
            setShowRaw(next);
            appendLog(`Raw HTTP inspector → ${next ? "on" : "off"}`);
            return;
          }
          const next = arg.toLowerCase() === "on" || arg.toLowerCase() === "true" || arg === "1";
          const off = arg.toLowerCase() === "off" || arg.toLowerCase() === "false" || arg === "0";
          if (!next && !off) {
            appendLog(`Usage: /raw on | off`, true);
            return;
          }
          setShowRaw(next);
          appendLog(`Raw HTTP inspector → ${next ? "on" : "off"}`);
          return;
        }
        case "/curl":
          appendLog(curlPreview);
          return;
        case "/stats": {
          const lines = [
            `Session: ${sessionId}`,
            `Requests: ${sessionStats.reqs} (${sessionStats.errors} failed)`,
            `Tokens: ${formatCompactNumber(sessionStats.promptTokens)} in · ${formatCompactNumber(sessionStats.cachedTokens)} cached · ${formatCompactNumber(sessionStats.completionTokens)} out`,
            `Avg speed: ${sessionStats.avgTps !== null ? formatTps(sessionStats.avgTps) : "—"}`,
            `Avg TTFT: ${sessionStats.avgTtft !== null ? formatMs(sessionStats.avgTtft) : "—"}`,
            `Last route: ${sessionStats.lastRoute || "—"}`,
          ];
          appendLog(lines.join("\n"));
          return;
        }
        case "/export": {
          const fmt = arg.toLowerCase() === "json" ? "json" : "md";
          exportTranscript(fmt);
          return;
        }
        case "/rerun": {
          if (!lastUserPrompt) {
            appendLog("No previous user prompt to rerun.", true);
            return;
          }
          void sendPrompt(lastUserPrompt);
          return;
        }
        default:
          appendLog(`Unknown command "${cmd}". Type /help to list available commands.`, true);
      }
    },
    [
      activeModelMeta,
      appendLog,
      curlPreview,
      effort,
      exportTranscript,
      extraHeadersRaw,
      extraPayloadRaw,
      lastUserPrompt,
      maxTokens,
      model,
      modelOptions,
      sendPrompt,
      sessionId,
      sessionStats,
      showRaw,
      stream,
      systemPrompt,
      temperature,
    ],
  );

  const pushHistory = useCallback((entry: string) => {
    const trimmed = entry.trim();
    if (!trimmed) return;
    setHistory((prev) => {
      if (prev[prev.length - 1] === trimmed) return prev;
      return [...prev.slice(-(MAX_HISTORY_ITEMS - 1)), trimmed];
    });
    setHistoryIdx(-1);
    draftRef.current = "";
  }, []);

  function handleSubmit(e?: React.FormEvent) {
    e?.preventDefault();
    const raw = input.trim();
    if (!raw) return;

    pushHistory(raw);
    setInput("");

    if (raw.startsWith("/")) {
      runSlashCommand(raw);
      return;
    }

    if (running) {
      appendLog("A request is already streaming. Press Esc or Ctrl+C to abort first.", true);
      return;
    }

    void sendPrompt(raw);
  }

  function handleComposerKeyDown(e: React.KeyboardEvent<HTMLTextAreaElement>) {
    // Ctrl+L clears terminal
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "l") {
      e.preventDefault();
      setMessages([]);
      setLastStatusCode(null);
      return;
    }

    // Ctrl+C aborts active stream if no text is selected
    if (e.ctrlKey && e.key.toLowerCase() === "c" && !e.shiftKey) {
      const sel = window.getSelection()?.toString() || "";
      if (!sel && running) {
        e.preventDefault();
        abortRef.current?.abort();
        return;
      }
    }

    // Escape closes autocomplete or aborts active stream
    if (e.key === "Escape") {
      if (autocompleteItems.length > 0 && input.startsWith("/")) {
        e.preventDefault();
        setInput("");
        return;
      }
      if (running) {
        e.preventDefault();
        abortRef.current?.abort();
      }
      return;
    }

    // Tab completes slash command / model spec
    if (e.key === "Tab" && autocompleteItems.length > 0) {
      e.preventDefault();
      const chosen = autocompleteItems[acIndex] ?? autocompleteItems[0];
      if (chosen) setInput(chosen.value);
      return;
    }

    // Up/Down inside slash autocomplete
    if (autocompleteItems.length > 0 && (e.key === "ArrowUp" || e.key === "ArrowDown")) {
      e.preventDefault();
      setAcIndex((prev) =>
        e.key === "ArrowDown"
          ? (prev + 1) % autocompleteItems.length
          : (prev - 1 + autocompleteItems.length) % autocompleteItems.length,
      );
      return;
    }

    // Shell history navigation (only on single line or at start/end boundary)
    const ta = e.currentTarget;
    if (e.key === "ArrowUp" && history.length > 0 && !e.shiftKey) {
      const beforeCursor = ta.value.slice(0, ta.selectionStart);
      if (!beforeCursor.includes("\n")) {
        e.preventDefault();
        if (historyIdx === -1) draftRef.current = input;
        const nextIdx = historyIdx === -1 ? history.length - 1 : Math.max(0, historyIdx - 1);
        setHistoryIdx(nextIdx);
        setInput(history[nextIdx] ?? "");
        return;
      }
    }
    if (e.key === "ArrowDown" && historyIdx !== -1 && !e.shiftKey) {
      const afterCursor = ta.value.slice(ta.selectionEnd);
      if (!afterCursor.includes("\n")) {
        e.preventDefault();
        const nextIdx = historyIdx + 1;
        if (nextIdx >= history.length) {
          setHistoryIdx(-1);
          setInput(draftRef.current);
        } else {
          setHistoryIdx(nextIdx);
          setInput(history[nextIdx] ?? "");
        }
        return;
      }
    }

    // IME-safe Enter-to-submit (Modern Web Guidance)
    if (e.key === "Enter" && !e.shiftKey && !e.ctrlKey && !e.metaKey) {
      e.preventDefault();
      if (e.nativeEvent.isComposing || e.keyCode === 229) {
        return;
      }
      e.currentTarget.form?.requestSubmit();
    }
  }

  const activeOverridesCount =
    (effort !== "auto" ? 1 : 0) +
    (temperature.trim() ? 1 : 0) +
    (maxTokens.trim() ? 1 : 0) +
    (extraHeadersRaw.trim() ? 1 : 0) +
    (extraPayloadRaw.trim() ? 1 : 0);

  return (
    <div className="flex flex-col gap-2.5">
      {/* Main Terminal Surface */}
      <section
        aria-label="Tesie CLI Playground"
        className="flex h-[calc(100vh-8.75rem)] min-h-[500px] flex-col overflow-hidden rounded-2xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] shadow-[var(--card-shadow)]"
      >
        {/* Terminal Top Toolbar */}
        <header className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)]/70 px-3 py-2">
          <div className="flex min-w-0 flex-1 flex-wrap items-center gap-2">
            {/* Shell identity & live status dot */}
            <div className="inline-flex items-center gap-1.5 pr-1 font-mono text-xs font-semibold text-[var(--text-primary)]">
              <span
                className={`h-2 w-2 rounded-full ${
                  running
                    ? "animate-pulse bg-[var(--warning)]"
                    : lastStatusCode !== null && lastStatusCode >= 400
                      ? "bg-[var(--danger)]"
                      : "bg-[var(--success)]"
                }`}
                aria-hidden="true"
              />
              <Terminal className="h-3.5 w-3.5 text-[var(--accent)]" aria-hidden="true" />
              <span className="hidden sm:inline">tesie</span>
            </div>

            {/* Searchable Model Picker */}
            <div ref={pickerRef} className="relative min-w-0">
              <button
                type="button"
                onClick={() => setModelPickerOpen((o) => !o)}
                aria-haspopup="listbox"
                aria-expanded={modelPickerOpen}
                className="inline-flex max-w-[260px] items-center gap-1.5 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-1 font-mono text-xs text-[var(--text-primary)] transition-colors hover:border-[var(--border-strong)] sm:max-w-[340px]"
              >
                <span className="truncate font-medium">{model}</span>
                {activeModelMeta?.displayName && activeModelMeta.displayName !== model && (
                  <span className="hidden truncate font-sans text-[11px] text-[var(--text-muted)] md:inline">
                    {activeModelMeta.displayName}
                  </span>
                )}
                <ChevronDown className="h-3 w-3 shrink-0 text-[var(--text-muted)]" />
              </button>

              {modelPickerOpen && (
                <div className="absolute left-0 top-[calc(100%+6px)] z-40 w-[330px] max-w-[calc(100vw-2rem)] overflow-hidden rounded-xl border border-[var(--border-strong)] bg-[var(--bg-surface)] shadow-[var(--shadow-float)]">
                  <div className="flex items-center gap-1.5 border-b border-[var(--border-subtle)] px-2.5 py-2">
                    <Search className="h-3.5 w-3.5 shrink-0 text-[var(--text-muted)]" />
                    <input
                      ref={pickerSearchRef}
                      type="text"
                      value={modelSearch}
                      onChange={(e) => setModelSearch(e.target.value)}
                      onKeyDown={(e) => {
                        if (e.key === "Escape") {
                          setModelPickerOpen(false);
                        } else if (e.key === "Enter" && modelSearch.trim()) {
                          if (e.nativeEvent.isComposing || e.keyCode === 229) return;
                          e.preventDefault();
                          const next = filteredPickerModels[0]?.spec ?? modelSearch.trim();
                          setModel(next);
                          setModelPickerOpen(false);
                          setModelSearch("");
                        }
                      }}
                      placeholder="Filter or enter custom spec…"
                      className="w-full bg-transparent font-mono text-xs text-[var(--text-primary)] outline-none placeholder:text-[var(--text-muted)]"
                    />
                    {modelSearch && (
                      <button
                        type="button"
                        onClick={() => setModelSearch("")}
                        aria-label="Clear model filter"
                        className="text-[var(--text-muted)] hover:text-[var(--text-primary)]"
                      >
                        <X className="h-3.5 w-3.5" />
                      </button>
                    )}
                  </div>
                  <div className="max-h-72 overflow-y-auto p-1" role="listbox">
                    {filteredPickerModels.map((item) => {
                      const active = item.spec === model;
                      return (
                        <button
                          key={`${item.ownedBy}-${item.id}`}
                          type="button"
                          role="option"
                          aria-selected={active}
                          onClick={() => {
                            setModel(item.spec);
                            setModelPickerOpen(false);
                            setModelSearch("");
                          }}
                          className={`flex w-full items-center justify-between gap-2 rounded-lg px-2.5 py-1.5 text-left transition-colors ${
                            active
                              ? "bg-[var(--accent-soft)] text-[var(--accent)]"
                              : "hover:bg-[var(--bg-elevated)]"
                          }`}
                        >
                          <div className="min-w-0 flex-1">
                            <div className="truncate text-xs font-medium text-[var(--text-primary)]">
                              {item.displayName}
                            </div>
                            <div className="truncate font-mono text-[10px] text-[var(--text-muted)]">
                              {item.spec}
                            </div>
                          </div>
                          <div className="flex shrink-0 items-center gap-1 font-mono text-[10px] text-[var(--text-muted)]">
                            {item.vision && <Eye className="h-3 w-3 text-[var(--accent)]" />}
                            {item.reasoning && <Brain className="h-3 w-3 text-[var(--warning)]" />}
                            {item.contextLength && (
                              <span>{formatCompactNumber(item.contextLength)}</span>
                            )}
                          </div>
                        </button>
                      );
                    })}
                    {modelSearch.trim() &&
                      !filteredPickerModels.some((m) => m.spec === modelSearch.trim()) && (
                        <button
                          type="button"
                          onClick={() => {
                            setModel(modelSearch.trim());
                            setModelPickerOpen(false);
                            setModelSearch("");
                          }}
                          className="mt-1 flex w-full items-center gap-2 rounded-lg border border-dashed border-[var(--border-strong)] px-2.5 py-1.5 text-left font-mono text-xs text-[var(--accent)] hover:bg-[var(--accent-soft)]"
                        >
                          Use custom: {modelSearch.trim()}
                        </button>
                      )}
                  </div>
                </div>
              )}
            </div>

            {/* Stream toggle */}
            <button
              type="button"
              onClick={() => setStream((s) => !s)}
              aria-pressed={stream}
              title="Toggle SSE streaming (/stream on|off)"
              className={`rounded-lg border px-2 py-1 font-mono text-[11px] font-medium transition-colors ${
                stream
                  ? "border-[color-mix(in_srgb,var(--accent)_40%,transparent)] bg-[var(--accent-soft)] text-[var(--accent)]"
                  : "border-[var(--border-subtle)] bg-[var(--bg-surface)] text-[var(--text-muted)] hover:text-[var(--text-primary)]"
              }`}
            >
              {stream ? "SSE:on" : "SSE:off"}
            </button>

            {/* Session ID chip + rotate */}
            <div className="hidden items-center overflow-hidden rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] font-mono text-[11px] text-[var(--text-muted)] lg:inline-flex">
              <span className="px-2 py-1" title="x-session-id sent on every request">
                sid:{sessionId}
              </span>
              <button
                type="button"
                onClick={() => {
                  const next = generateSessionId();
                  setSessionId(next);
                  appendLog(`Rotated x-session-id → ${next}`);
                }}
                aria-label="Generate new session ID"
                title="Rotate x-session-id (/session new)"
                className="border-l border-[var(--border-subtle)] px-1.5 py-1 hover:bg-[var(--bg-elevated)] hover:text-[var(--text-primary)]"
              >
                <RefreshCw className="h-3 w-3" />
              </button>
            </div>
          </div>

          {/* Right-side toolbar actions */}
          <div className="flex flex-wrap items-center gap-1.5">
            <button
              type="button"
              onClick={() => setShowRaw((r) => !r)}
              aria-pressed={showRaw}
              title="Toggle raw HTTP request/response inspector (/raw)"
              className={`inline-flex items-center gap-1 rounded-lg border px-2 py-1 font-mono text-[11px] font-medium transition-colors ${
                showRaw
                  ? "border-[color-mix(in_srgb,var(--accent)_40%,transparent)] bg-[var(--accent-soft)] text-[var(--accent)]"
                  : "border-[var(--border-subtle)] bg-[var(--bg-surface)] text-[var(--text-muted)] hover:text-[var(--text-primary)]"
              }`}
            >
              <Code2 className="h-3 w-3" />
              Raw
            </button>

            <button
              type="button"
              onClick={() => setConfigOpen((o) => !o)}
              aria-expanded={configOpen}
              title="Configure API key, system prompt, sampling, custom headers & JSON payload"
              className={`inline-flex items-center gap-1 rounded-lg border px-2 py-1 font-mono text-[11px] font-medium transition-colors ${
                configOpen || activeOverridesCount > 0
                  ? "border-[color-mix(in_srgb,var(--accent)_40%,transparent)] bg-[var(--accent-soft)] text-[var(--accent)]"
                  : "border-[var(--border-subtle)] bg-[var(--bg-surface)] text-[var(--text-muted)] hover:text-[var(--text-primary)]"
              }`}
            >
              <SlidersHorizontal className="h-3 w-3" />
              Flags{activeOverridesCount > 0 ? ` (${activeOverridesCount})` : ""}
            </button>

            <CopyButton text={curlPreview} label="Copy cURL command" />

            <button
              type="button"
              onClick={() => exportTranscript("md")}
              disabled={messages.length === 0}
              aria-label="Export transcript as Markdown"
              title="Export transcript as Markdown (/export md)"
              className="inline-flex min-h-[26px] min-w-[26px] items-center justify-center rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-1.5 py-1 text-[var(--text-muted)] transition-colors hover:border-[var(--border-strong)] hover:text-[var(--text-primary)] disabled:opacity-40"
            >
              <Download className="h-3 w-3" />
            </button>

            <Button
              variant="ghost"
              size="sm"
              onClick={() => {
                setMessages([]);
                setLastStatusCode(null);
              }}
              disabled={running || messages.length === 0}
              title="Clear terminal (Ctrl+L)"
            >
              <Trash2 className="h-3.5 w-3.5" />
              <span className="hidden sm:inline">Clear</span>
            </Button>
          </div>
        </header>

        {/* Live Telemetry Status Strip */}
        <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-1 border-b border-[var(--border-subtle)] bg-[var(--bg-canvas)]/70 px-3 py-1 font-mono text-[11px] text-[var(--text-muted)] tabular-nums">
          <div className="flex flex-wrap items-center gap-x-3 gap-y-0.5">
            <span>
              reqs <strong className="text-[var(--text-primary)]">{sessionStats.reqs}</strong>
              {sessionStats.errors > 0 && (
                <span className="text-[var(--danger)]"> ({sessionStats.errors} err)</span>
              )}
            </span>
            <span>
              <span className="text-[var(--token-in)]">{formatCompactNumber(sessionStats.promptTokens)}↑</span>
              {" · "}
              <span className="text-[var(--token-cache)]">{formatCompactNumber(sessionStats.cachedTokens)}c</span>
              {" · "}
              <span className="text-[var(--token-out)]">{formatCompactNumber(sessionStats.completionTokens)}↓</span>
            </span>
            <span>
              avg{" "}
              <span className="text-[var(--speed)]">
                {sessionStats.avgTps !== null ? formatTps(sessionStats.avgTps) : "—"}
              </span>
            </span>
            <span>
              TTFT {sessionStats.avgTtft !== null ? formatMs(sessionStats.avgTtft) : "—"}
            </span>
            {lastStatusCode !== null && (
              <span
                className={
                  lastStatusCode >= 400 ? "text-[var(--danger)]" : "text-[var(--success)]"
                }
              >
                HTTP {lastStatusCode}
              </span>
            )}
          </div>
          {sessionStats.lastRoute && (
            <span className="truncate text-[var(--accent)]" title={sessionStats.lastRoute}>
              {sessionStats.lastRoute}
            </span>
          )}
        </div>

        {/* Freebuff Safety Notice (only when fb/* selected) */}
        {freebuffSelected && (
          <div className="flex items-start gap-2 border-b border-[color-mix(in_srgb,var(--warning)_35%,transparent)] bg-[var(--warning-soft)] px-3 py-1.5 text-[11px] text-[var(--text-primary)]">
            <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0 text-[var(--warning)]" aria-hidden="true" />
            <span>
              Freebuff chat here stays minimal (no CLI <code className="font-mono">tools[]</code>). Avoid injecting custom <code className="font-mono">tools[]</code> via <code className="font-mono">/payload</code> on free-mode accounts to prevent client-warning strikes.
            </span>
          </div>
        )}

        {/* Collapsible Flags / Request Config Drawer */}
        {configOpen && (
          <div className="border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)]/55 px-3 py-3">
            <div className="grid grid-cols-1 gap-2.5 md:grid-cols-12">
              <div className="md:col-span-3">
                <label
                  htmlFor="pg-api-key"
                  className="mb-1 block font-mono text-[10px] font-medium uppercase tracking-wide text-[var(--text-muted)]"
                >
                  API key ({anyEnabledKeyExists ? "required" : "optional"})
                </label>
                <input
                  id="pg-api-key"
                  type="password"
                  placeholder={
                    anyEnabledKeyExists ? "Paste a client key" : "sk-tesie-..."
                  }
                  value={apiKey}
                  onChange={(e) => setApiKey(e.target.value)}
                  className={`${INPUT_CLASS} py-1 font-mono text-xs`}
                />
              </div>

              <div className="md:col-span-3">
                <label
                  htmlFor="pg-session-id"
                  className="mb-1 block font-mono text-[10px] font-medium uppercase tracking-wide text-[var(--text-muted)]"
                >
                  x-session-id
                </label>
                <input
                  id="pg-session-id"
                  type="text"
                  value={sessionId}
                  onChange={(e) => setSessionId(e.target.value)}
                  className={`${INPUT_CLASS} py-1 font-mono text-xs`}
                />
              </div>

              <div className="md:col-span-2">
                <label
                  htmlFor="pg-effort"
                  className="mb-1 block font-mono text-[10px] font-medium uppercase tracking-wide text-[var(--text-muted)]"
                >
                  reasoning_effort
                </label>
                <select
                  id="pg-effort"
                  value={effort}
                  onChange={(e) => setEffort(e.target.value as EffortLevel)}
                  className={`${INPUT_CLASS} py-1 font-mono text-xs`}
                >
                  {EFFORT_LEVELS.map((lvl) => (
                    <option key={lvl} value={lvl}>
                      {lvl}
                    </option>
                  ))}
                </select>
              </div>

              <div className="md:col-span-2">
                <label
                  htmlFor="pg-temp"
                  className="mb-1 block font-mono text-[10px] font-medium uppercase tracking-wide text-[var(--text-muted)]"
                >
                  temperature
                </label>
                <input
                  id="pg-temp"
                  type="number"
                  step="0.1"
                  min="0"
                  max="2"
                  placeholder="auto"
                  value={temperature}
                  onChange={(e) => setTemperature(e.target.value)}
                  className={`${INPUT_CLASS} py-1 font-mono text-xs`}
                />
              </div>

              <div className="md:col-span-2">
                <label
                  htmlFor="pg-max-tokens"
                  className="mb-1 block font-mono text-[10px] font-medium uppercase tracking-wide text-[var(--text-muted)]"
                >
                  max_tokens
                </label>
                <input
                  id="pg-max-tokens"
                  type="number"
                  min="1"
                  placeholder="auto"
                  value={maxTokens}
                  onChange={(e) => setMaxTokens(e.target.value)}
                  className={`${INPUT_CLASS} py-1 font-mono text-xs`}
                />
              </div>

              <div className="md:col-span-6">
                <label
                  htmlFor="pg-system-prompt"
                  className="mb-1 block font-mono text-[10px] font-medium uppercase tracking-wide text-[var(--text-muted)]"
                >
                  System prompt
                </label>
                <textarea
                  id="pg-system-prompt"
                  value={systemPrompt}
                  onChange={(e) => setSystemPrompt(e.target.value)}
                  placeholder="Optional system instructions"
                  className={`${INPUT_CLASS} pg-auto-textarea py-1.5 font-mono text-xs`}
                />
              </div>

              <div className="md:col-span-3">
                <label
                  htmlFor="pg-extra-headers"
                  className="mb-1 block font-mono text-[10px] font-medium uppercase tracking-wide text-[var(--text-muted)]"
                >
                  Extra headers (JSON)
                </label>
                <textarea
                  id="pg-extra-headers"
                  value={extraHeadersRaw}
                  onChange={(e) => setExtraHeadersRaw(e.target.value)}
                  placeholder='{"x-custom": "1"}'
                  className={`${INPUT_CLASS} pg-auto-textarea py-1.5 font-mono text-xs ${
                    !extraHeadersCheck.ok ? "border-[var(--danger)]" : ""
                  }`}
                />
                {!extraHeadersCheck.ok && (
                  <p className="mt-0.5 font-mono text-[10px] text-[var(--danger)]">
                    {extraHeadersCheck.error}
                  </p>
                )}
              </div>

              <div className="md:col-span-3">
                <label
                  htmlFor="pg-extra-payload"
                  className="mb-1 block font-mono text-[10px] font-medium uppercase tracking-wide text-[var(--text-muted)]"
                >
                  Extra JSON body
                </label>
                <textarea
                  id="pg-extra-payload"
                  value={extraPayloadRaw}
                  onChange={(e) => setExtraPayloadRaw(e.target.value)}
                  placeholder='{"top_p": 0.9}'
                  className={`${INPUT_CLASS} pg-auto-textarea py-1.5 font-mono text-xs ${
                    !extraPayloadCheck.ok ? "border-[var(--danger)]" : ""
                  }`}
                />
                {!extraPayloadCheck.ok && (
                  <p className="mt-0.5 font-mono text-[10px] text-[var(--danger)]">
                    {extraPayloadCheck.error}
                  </p>
                )}
              </div>
            </div>
          </div>
        )}

        {/* Scrollable Terminal Transcript */}
        <div className="relative min-h-0 flex-1 bg-[var(--bg-canvas)]/45">
          <div
            ref={scrollContainerRef}
            onScroll={handleTranscriptScroll}
            data-tesie-scroll-allow="true"
            className="h-full space-y-2.5 overflow-y-auto px-3 py-3 font-mono text-xs sm:px-4"
          >
            {messages.length === 0 ? (
              <div className="mx-auto max-w-3xl space-y-4 py-6">
                <div className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-4">
                  <div className="flex items-center gap-2 text-xs font-semibold text-[var(--text-primary)]">
                    <span className="text-[var(--accent)]">❯</span>
                    <span>Tesie CLI Workbench</span>
                    <span className="rounded bg-[var(--accent-soft)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--accent)]">
                      /v1/chat/completions
                    </span>
                  </div>
                  <p className="mt-1.5 font-sans text-xs leading-relaxed text-[var(--text-muted)]">
                    Send prompts directly or type slash commands to switch models, inspect raw HTTP headers/JSON, rotate sessions, copy cURL snippets, and measure TTFT / tok/s / cache hits.
                  </p>

                  <div className="mt-3 grid grid-cols-2 gap-1.5 text-[11px] sm:grid-cols-3">
                    {[
                      ["/help", "commands & keys"],
                      ["/models", "list catalog"],
                      ["/raw on", "HTTP inspector"],
                      ["/curl", "print curl cmd"],
                      ["/effort high", "reasoning level"],
                      ["/session new", "rotate session"],
                    ].map(([cmd, desc]) => (
                      <button
                        key={cmd}
                        type="button"
                        onClick={() => {
                          setInput(cmd);
                          composerRef.current?.focus();
                        }}
                        className="flex items-center justify-between gap-2 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)]/65 px-2.5 py-1.5 text-left transition-colors hover:border-[var(--border-strong)] hover:bg-[var(--bg-hover)]"
                      >
                        <span className="font-semibold text-[var(--accent)]">{cmd}</span>
                        <span className="hidden truncate font-sans text-[10px] text-[var(--text-muted)] sm:inline">
                          {desc}
                        </span>
                      </button>
                    ))}
                  </div>
                </div>

                {quickModels.length > 0 && (
                  <div className="space-y-1.5">
                    <div className="px-1 text-[10px] font-semibold uppercase tracking-wide text-[var(--text-muted)]">
                      Quick switch model
                    </div>
                    <div className="flex flex-wrap gap-1.5">
                      {quickModels.map((qm) => (
                        <button
                          key={qm.spec}
                          type="button"
                          onClick={() => {
                            setModel(qm.spec);
                            composerRef.current?.focus();
                          }}
                          className={`rounded-lg border px-2.5 py-1 text-[11px] transition-colors ${
                            model === qm.spec
                              ? "border-[color-mix(in_srgb,var(--accent)_45%,transparent)] bg-[var(--accent-soft)] font-medium text-[var(--accent)]"
                              : "border-[var(--border-subtle)] bg-[var(--bg-surface)] text-[var(--text-secondary)] hover:border-[var(--border-strong)]"
                          }`}
                        >
                          {qm.spec}
                        </button>
                      ))}
                    </div>
                  </div>
                )}
              </div>
            ) : (
              messages.map((m) => {
                if (m.role === "system_log") {
                  return (
                    <div
                      key={m.id}
                      className={`pg-copyable relative rounded-lg border px-3 py-2 ${
                        m.isErrorLog
                          ? "border-[color-mix(in_srgb,var(--danger)_35%,transparent)] bg-[var(--danger-soft)] text-[var(--danger)]"
                          : "border-[var(--border-subtle)] bg-[var(--bg-elevated)]/65 text-[var(--text-secondary)]"
                      }`}
                    >
                      <div className="mb-1 flex items-center justify-between gap-2 text-[10px] text-[var(--text-muted)]">
                        <span className="font-semibold uppercase tracking-wide">
                          {m.isErrorLog ? "stderr" : "sys"} · {formatClock(m.timestamp)}
                        </span>
                        <div className="pg-copy-actions">
                          <CopyButton text={m.content} label="Copy command output" compact />
                        </div>
                      </div>
                      <pre className="whitespace-pre-wrap break-words text-[11px] leading-relaxed">
                        {m.content}
                      </pre>
                    </div>
                  );
                }

                if (m.role === "user") {
                  return (
                    <div
                      key={m.id}
                      className="pg-copyable rounded-lg border border-[color-mix(in_srgb,var(--accent)_28%,transparent)] bg-[var(--accent-soft)]/40 px-3 py-2"
                    >
                      <div className="mb-1 flex items-center justify-between gap-2">
                        <div className="flex items-center gap-1.5 text-[10px] text-[var(--text-muted)]">
                          <span className="font-bold text-[var(--accent)]">❯</span>
                          <span className="font-semibold uppercase tracking-wide text-[var(--accent)]">
                            you
                          </span>
                          <span>· {formatClock(m.timestamp)}</span>
                          {m.model && <span className="hidden sm:inline">· {m.model}</span>}
                        </div>
                        <div className="pg-copy-actions flex items-center gap-1">
                          <button
                            type="button"
                            onClick={() => void sendPrompt(m.content)}
                            disabled={running}
                            aria-label="Re-run prompt"
                            title="Re-run prompt"
                            className="pg-copy-btn inline-flex items-center justify-center rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-1.5 py-0.5 text-[var(--text-muted)] transition-colors hover:border-[var(--border-strong)] hover:text-[var(--text-primary)] disabled:opacity-40"
                          >
                            <RotateCcw className="h-3 w-3" aria-hidden="true" />
                          </button>
                          <CopyButton text={m.content} label="Copy prompt" compact />
                        </div>
                      </div>
                      <div className="whitespace-pre-wrap break-words text-[12.5px] leading-relaxed text-[var(--text-primary)]">
                        {m.content}
                      </div>
                    </div>
                  );
                }

                const isRawOpen = showRaw || Boolean(expandedRaw[m.id]);
                const isLastStreaming = running && messages[messages.length - 1]?.id === m.id;

                return (
                  <div
                    key={m.id}
                    className="pg-copyable rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-2.5"
                  >
                    <div className="mb-1.5 flex flex-wrap items-center justify-between gap-2">
                      <div className="flex flex-wrap items-center gap-1.5 text-[10px] text-[var(--text-muted)]">
                        <span className="font-semibold uppercase tracking-wide text-[var(--text-secondary)]">
                          {m.resolvedModel || m.model || "assistant"}
                        </span>
                        <span>· {formatClock(m.timestamp)}</span>
                        {m.debug?.statusCode !== undefined && (
                          <span
                            className={`rounded px-1 py-0.2 font-semibold ${
                              m.debug.statusCode >= 400
                                ? "bg-[var(--danger-soft)] text-[var(--danger)]"
                                : "bg-[var(--success-soft)] text-[var(--success)]"
                            }`}
                          >
                            {m.debug.statusCode}
                          </span>
                        )}
                      </div>

                      <div className="flex flex-wrap items-center gap-2 text-[11px] text-[var(--text-muted)] tabular-nums">
                        {m.comboUsed && (
                          <span className="text-[var(--accent)]">
                            {m.comboUsed}
                            {m.resolvedModel ? ` → ${m.resolvedModel}` : ""}
                          </span>
                        )}
                        {m.proxyUsed && (
                          <span>
                            {m.proxyUsed}
                            {m.egressIp ? ` (${m.egressIp})` : ""}
                          </span>
                        )}
                        {m.tokensPerSec !== undefined && m.tokensPerSec !== null && (
                          <span className="font-semibold text-[var(--speed)]">
                            {formatTps(m.tokensPerSec)}
                          </span>
                        )}
                        {m.ttftMs !== undefined && m.ttftMs !== null && (
                          <span>TTFT {formatMs(m.ttftMs)}</span>
                        )}
                        {m.promptTokens !== undefined && (
                          <span>
                            <span className="text-[var(--token-in)]">
                              {formatCompactNumber(m.promptTokens)}↑
                            </span>
                            {m.cachedTokens && m.cachedTokens > 0 ? (
                              <>
                                {" · "}
                                <span className="text-[var(--token-cache)]">
                                  {formatCompactNumber(m.cachedTokens)}c
                                </span>
                              </>
                            ) : null}
                            {m.completionTokens && m.completionTokens > 0 ? (
                              <>
                                {" · "}
                                <span className="text-[var(--token-out)]">
                                  {formatCompactNumber(m.completionTokens)}↓
                                </span>
                              </>
                            ) : null}
                          </span>
                        )}
                        {m.latencyMs !== undefined && <span>{formatMs(m.latencyMs)}</span>}

                        <div className="pg-copy-actions flex items-center gap-1">
                          {m.debug && (
                            <button
                              type="button"
                              onClick={() =>
                                setExpandedRaw((prev) => ({ ...prev, [m.id]: !prev[m.id] }))
                              }
                              aria-label="Toggle raw HTTP details"
                              title="Toggle raw HTTP details"
                              className="pg-copy-btn inline-flex items-center justify-center rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-1.5 py-0.5 text-[var(--text-muted)] transition-colors hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]"
                            >
                              <Code2 className="h-3 w-3" aria-hidden="true" />
                            </button>
                          )}
                          <CopyButton
                            text={m.error || m.content}
                            label="Copy assistant response"
                            compact
                          />
                        </div>
                      </div>
                    </div>

                    {m.reasoning && (
                      <div className="mb-2 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)]/65 px-2.5 py-1.5">
                        <button
                          type="button"
                          onClick={() =>
                            setExpandedReasoning((prev) => ({ ...prev, [m.id]: !prev[m.id] }))
                          }
                          className="flex items-center gap-1 text-[11px] font-medium text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
                        >
                          {expandedReasoning[m.id] ? (
                            <ChevronDown className="h-3.5 w-3.5" />
                          ) : (
                            <ChevronRight className="h-3.5 w-3.5" />
                          )}
                          Reasoning trace ({m.reasoning.length} chars)
                        </button>
                        {expandedReasoning[m.id] && (
                          <pre className="mt-2 whitespace-pre-wrap break-words text-[11px] leading-relaxed text-[var(--text-muted)]">
                            {m.reasoning}
                          </pre>
                        )}
                      </div>
                    )}

                    {m.error ? (
                      <div className="rounded-lg bg-[var(--danger-soft)] px-2.5 py-2 text-xs text-[var(--danger)]">
                        {m.error}
                      </div>
                    ) : (
                      <div className="whitespace-pre-wrap break-words font-sans text-[13px] leading-relaxed text-[var(--text-primary)]">
                        {m.content}
                        {isLastStreaming && (
                          <span
                            className="ml-0.5 inline-block h-[1em] w-[0.55em] translate-y-[2px] animate-pulse bg-[var(--accent)] align-baseline"
                            aria-hidden="true"
                          />
                        )}
                      </div>
                    )}

                    {isRawOpen && m.debug && (
                      <details
                        open={showRaw || Boolean(expandedRaw[m.id])}
                        className="mt-2.5 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2.5 py-2 text-[10.5px] text-[var(--text-muted)]"
                      >
                        <summary className="cursor-pointer font-semibold uppercase tracking-wide text-[var(--text-secondary)]">
                          HTTP Debug Inspector
                        </summary>
                        <div className="mt-2 space-y-2">
                          {m.debug.requestHeaders && (
                            <div>
                              <div className="font-semibold text-[var(--text-secondary)]">
                                Request Headers
                              </div>
                              <pre className="mt-0.5 max-h-40 overflow-auto whitespace-pre-wrap break-all">
                                {JSON.stringify(m.debug.requestHeaders, null, 2)}
                              </pre>
                            </div>
                          )}
                          {m.debug.requestBody && (
                            <div>
                              <div className="font-semibold text-[var(--text-secondary)]">
                                Request Body
                              </div>
                              <pre className="mt-0.5 max-h-48 overflow-auto whitespace-pre-wrap break-all">
                                {JSON.stringify(m.debug.requestBody, null, 2)}
                              </pre>
                            </div>
                          )}
                          {m.debug.responseHeaders && (
                            <div>
                              <div className="font-semibold text-[var(--text-secondary)]">
                                Response Headers
                              </div>
                              <pre className="mt-0.5 max-h-40 overflow-auto whitespace-pre-wrap break-all">
                                {JSON.stringify(m.debug.responseHeaders, null, 2)}
                              </pre>
                            </div>
                          )}
                          {m.debug.rawErrorBody && (
                            <div>
                              <div className="font-semibold text-[var(--danger)]">
                                Error Body
                              </div>
                              <pre className="mt-0.5 max-h-40 overflow-auto whitespace-pre-wrap break-all text-[var(--danger)]">
                                {m.debug.rawErrorBody}
                              </pre>
                            </div>
                          )}
                        </div>
                      </details>
                    )}
                  </div>
                );
              })
            )}
          </div>

          {showJumpBottom && (
            <button
              type="button"
              onClick={() => scrollToBottom(true)}
              className="absolute bottom-3 right-4 inline-flex items-center gap-1 rounded-full border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2.5 py-1 font-mono text-[11px] font-medium text-[var(--text-primary)] shadow-[var(--shadow-float)] hover:bg-[var(--bg-elevated)]"
            >
              <ArrowDown className="h-3 w-3" />
              Latest
            </button>
          )}
        </div>

        {/* Interactive Prompt Composer */}
        <div className="relative border-t border-[var(--border-subtle)] bg-[var(--bg-elevated)]/55 px-3 py-2.5">
          {/* Slash Command / Model Autocomplete Palette */}
          {autocompleteItems.length > 0 && (
            <div
              role="listbox"
              aria-label="Command suggestions"
              className="absolute bottom-[calc(100%+4px)] left-3 right-3 z-30 max-h-60 overflow-y-auto rounded-xl border border-[var(--border-strong)] bg-[var(--bg-surface)] p-1 shadow-[var(--shadow-float)]"
            >
              {autocompleteItems.map((item, idx) => (
                <button
                  key={`${item.label}-${idx}`}
                  type="button"
                  role="option"
                  aria-selected={idx === acIndex}
                  onMouseDown={(e) => {
                    e.preventDefault();
                    setInput(item.value);
                    composerRef.current?.focus();
                  }}
                  className={`flex w-full items-center justify-between gap-3 rounded-lg px-2.5 py-1.5 text-left font-mono text-xs ${
                    idx === acIndex
                      ? "bg-[var(--accent-soft)] text-[var(--accent)]"
                      : "text-[var(--text-primary)] hover:bg-[var(--bg-elevated)]"
                  }`}
                >
                  <span className="truncate font-semibold">{item.label}</span>
                  <span className="truncate font-sans text-[11px] text-[var(--text-muted)]">
                    {item.hint}
                  </span>
                </button>
              ))}
            </div>
          )}

          <form onSubmit={handleSubmit} className="flex items-end gap-2">
            <div className="flex min-w-0 flex-1 items-start gap-2 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-1.5 transition-colors focus-within:border-[var(--accent)]">
              <span
                className="mt-1.5 shrink-0 select-none font-mono text-xs font-bold text-[var(--accent)]"
                aria-hidden="true"
              >
                ❯
              </span>
              <label htmlFor="pg-cli-input" className="sr-only">
                Command or prompt for {model}
              </label>
              <textarea
                id="pg-cli-input"
                ref={composerRef}
                rows={1}
                placeholder={`Prompt ${model} or type /help…`}
                value={input}
                onChange={(e) => {
                  setInput(e.target.value);
                  if (historyIdx !== -1) setHistoryIdx(-1);
                }}
                onKeyDown={handleComposerKeyDown}
                className="pg-auto-textarea bg-transparent py-1 font-mono text-[12.5px] leading-relaxed text-[var(--text-primary)] outline-none placeholder:text-[var(--text-muted)]"
              />
            </div>

            {running ? (
              <Button
                type="button"
                variant="danger"
                size="md"
                onClick={() => abortRef.current?.abort()}
                title="Abort stream (Esc or Ctrl+C)"
              >
                <Square className="h-3.5 w-3.5" />
                Stop
              </Button>
            ) : (
              <Button
                type="submit"
                variant="primary"
                size="md"
                disabled={!input.trim()}
                title="Send prompt or run slash command (Enter)"
              >
                <Send className="h-3.5 w-3.5" />
                Run
              </Button>
            )}
          </form>

          <div className="mt-1.5 flex flex-wrap items-center justify-between gap-2 px-1 font-mono text-[10px] text-[var(--text-muted)]">
            <div className="flex flex-wrap items-center gap-x-3 gap-y-0.5">
              <span>Enter send</span>
              <span>Shift+Enter newline</span>
              <span>↑/↓ history</span>
              <span>Tab complete</span>
              <span>Ctrl+L clear</span>
              {running && <span className="text-[var(--warning)]">Esc / Ctrl+C abort</span>}
            </div>
            <div className="hidden items-center gap-2 sm:flex">
              {effort !== "auto" && <span>effort:{effort}</span>}
              {temperature.trim() && <span>temp:{temperature}</span>}
              {maxTokens.trim() && <span>max:{maxTokens}</span>}
              <span>{history.length} in history</span>
            </div>
          </div>
        </div>
      </section>
    </div>
  );
});

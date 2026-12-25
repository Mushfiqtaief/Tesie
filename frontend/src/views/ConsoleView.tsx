import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  ArrowDownToLine,
  Check,
  Copy,
  Download,
  Pause,
  Play,
  RefreshCw,
  Search,
  Terminal,
  Trash2,
  X,
} from "lucide-react";
import { api } from "../api";
import { Button, EmptyState, INPUT_CLASS, SegmentedControl, StatusPill } from "../components/UiPrimitives";
import type { SystemLogEntry, SystemLogSummary } from "../types";
import { formatNumber } from "../utils/format";

const MAX_CONSOLE_LINES = 5000;
const POLL_INTERVAL_MS = 1200;

const SOURCE_OPTIONS: Array<{ value: string; label: string }> = [
  { value: "", label: "All sources" },
  { value: "warp", label: "WARP" },
  { value: "proxy", label: "Proxy Pool" },
  { value: "tesie_core", label: "TesieCore" },
  { value: "provider", label: "Providers" },
  { value: "gateway", label: "Gateway" },
  { value: "action", label: "Actions" },
  { value: "updater", label: "Updater" },
  { value: "system", label: "System" },
];

const LEVELS = ["error", "warn", "info", "debug"] as const;

function clockOf(timestamp: number): string {
  const d = new Date(timestamp);
  if (Number.isNaN(d.getTime())) return "--:--:--.---";
  const hh = String(d.getHours()).padStart(2, "0");
  const mm = String(d.getMinutes()).padStart(2, "0");
  const ss = String(d.getSeconds()).padStart(2, "0");
  const ms = String(d.getMilliseconds()).padStart(3, "0");
  return `${hh}:${mm}:${ss}.${ms}`;
}

function isoOf(timestamp: number): string {
  const d = new Date(timestamp);
  if (Number.isNaN(d.getTime())) return "";
  return d.toISOString();
}

function levelClass(level: string): string {
  switch (level.toLowerCase()) {
    case "error":
      return "text-[#ff7b72]";
    case "warn":
      return "text-[#e3b341]";
    case "debug":
      return "text-[#7d8590]";
    default:
      return "text-[#79c0ff]";
  }
}

function sourceClass(source: string): string {
  switch (source) {
    case "warp":
      return "text-[#d2a8ff]";
    case "tesie_core":
      return "text-[#7ee787]";
    case "proxy":
      return "text-[#76e3ea]";
    case "provider":
      return "text-[#ffa657]";
    case "gateway":
      return "text-[#79c0ff]";
    case "action":
      return "text-[#e3b341]";
    case "updater":
      return "text-[#d2a8ff]";
    default:
      return "text-[#9aa7b8]";
  }
}

function sourceLabel(source: string): string {
  switch (source) {
    case "tesie_core":
      return "Core";
    case "proxy":
      return "Proxy";
    case "warp":
      return "WARP";
    case "provider":
      return "Provider";
    case "updater":
      return "Updater";
    case "gateway":
      return "Gateway";
    case "action":
      return "Action";
    default:
      return "System";
  }
}

function formatFields(entry: SystemLogEntry): string {
  if (!entry.fields) return "";
  return Object.entries(entry.fields)
    .map(([k, v]) => `${k}=${typeof v === "string" ? v : JSON.stringify(v)}`)
    .join(" ");
}

function formatLine(entry: SystemLogEntry): string {
  const fields = formatFields(entry);
  return `${isoOf(entry.timestamp)} ${entry.level.toUpperCase().padEnd(5)} [${entry.source}] ${entry.message}${fields ? ` ${fields}` : ""}`;
}

export const ConsoleView = memo(function ConsoleView({
  onNotify,
}: {
  onNotify: (msg: string, isErr?: boolean) => void;
}) {
  const [entries, setEntries] = useState<SystemLogEntry[]>([]);
  const [summary, setSummary] = useState<SystemLogSummary | null>(null);
  const [paused, setPaused] = useState(false);
  const [autoScroll, setAutoScroll] = useState(true);
  const [levelFilter, setLevelFilter] = useState("");
  const [sourceFilter, setSourceFilter] = useState("");
  const [search, setSearch] = useState("");
  const [loading, setLoading] = useState(true);
  const [fetching, setFetching] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [copiedKey, setCopiedKey] = useState<string | null>(null);

  const lastIdRef = useRef(0);
  const fetchingRef = useRef(false);
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const endRef = useRef<HTMLDivElement | null>(null);

  const pull = useCallback(async (reset = false) => {
    if (fetchingRef.current) return;
    fetchingRef.current = true;
    setFetching(true);
    try {
      const res = await api.getSystemLogs({
        limit: reset ? 2000 : 500,
        after_id: reset ? undefined : lastIdRef.current || undefined,
      });
      const logs = res.logs || [];
      if (reset || lastIdRef.current === 0) {
        const ordered = [...logs].reverse();
        lastIdRef.current = ordered.length > 0 ? ordered[ordered.length - 1].id : lastIdRef.current;
        setEntries(ordered.slice(-MAX_CONSOLE_LINES));
      } else if (logs.length > 0) {
        lastIdRef.current = Math.max(lastIdRef.current, logs[logs.length - 1].id);
        setEntries((prev) => {
          const merged = prev.concat(logs);
          return merged.length > MAX_CONSOLE_LINES ? merged.slice(merged.length - MAX_CONSOLE_LINES) : merged;
        });
      }
      setSummary(res.summary || null);
      setLoadError(null);
    } catch (err) {
      setLoadError(err instanceof Error ? err.message : "Failed to load console logs");
    } finally {
      fetchingRef.current = false;
      setFetching(false);
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void pull(true);
  }, [pull]);

  useEffect(() => {
    if (paused) return;
    const id = window.setInterval(() => {
      if (!document.hidden) void pull(false);
    }, POLL_INTERVAL_MS);
    return () => window.clearInterval(id);
  }, [paused, pull]);

  const filtered = useMemo(() => {
    const needle = search.trim().toLowerCase();
    return entries.filter((entry) => {
      if (levelFilter && entry.level !== levelFilter) return false;
      if (sourceFilter && entry.source !== sourceFilter) return false;
      if (!needle) return true;
      if (entry.message.toLowerCase().includes(needle)) return true;
      if (entry.target.toLowerCase().includes(needle)) return true;
      if (entry.source.toLowerCase().includes(needle)) return true;
      const fields = formatFields(entry).toLowerCase();
      return fields.includes(needle);
    });
  }, [entries, levelFilter, sourceFilter, search]);

  useEffect(() => {
    if (!autoScroll || paused || loading) return;
    if (scrollRef.current) {
      scrollRef.current.scrollTop = scrollRef.current.scrollHeight;
    }
  }, [filtered.length, autoScroll, paused, loading]);

  const counts = useMemo(() => {
    let errors = 0;
    let warns = 0;
    let warp = 0;
    for (const entry of filtered) {
      if (entry.level === "error") errors += 1;
      else if (entry.level === "warn") warns += 1;
      if (entry.source === "warp") warp += 1;
    }
    return { errors, warns, warp };
  }, [filtered]);

  const hasFilters = Boolean(levelFilter || sourceFilter || search.trim());

  function copyText(key: string, text: string, msg: string) {
    void navigator.clipboard.writeText(text);
    setCopiedKey(key);
    onNotify(msg);
    window.setTimeout(() => {
      setCopiedKey((cur) => (cur === key ? null : cur));
    }, 1500);
  }

  function handleDownload() {
    const body = filtered.map(formatLine).join("\n");
    const blob = new Blob([body + "\n"], { type: "text/plain;charset=utf-8" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = `tesie-console-${new Date().toISOString().slice(0, 19).replace(/[:T]/g, "-")}.log`;
    document.body.appendChild(a);
    a.click();
    a.remove();
    URL.revokeObjectURL(url);
  }

  async function handleClear() {
    if (!window.confirm("Clear the in-memory gateway console buffer?")) return;
    try {
      const res = await api.clearSystemLogs();
      onNotify(`Cleared ${res.deleted} console log entries`);
      setEntries([]);
      setSummary(null);
    } catch (err) {
      onNotify(err instanceof Error ? err.message : "Failed to clear console logs", true);
    }
  }

  function jumpToBottom() {
    setAutoScroll(true);
    setPaused(false);
    if (scrollRef.current) {
      scrollRef.current.scrollTop = scrollRef.current.scrollHeight;
    }
  }

  if (loading) {
    return (
      <div className="tr-surface-card rounded-2xl p-6">
        <div className="animate-pulse space-y-2 font-mono text-xs text-[var(--text-muted)]">
          <div>Connecting to gateway console…</div>
        </div>
      </div>
    );
  }

  return (
    <div className="space-y-4">
      <section className="tr-surface-card rounded-2xl px-5 py-4">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="min-w-0">
            <div className="flex items-center gap-2 text-sm font-semibold text-[var(--text-primary)]">
              <Terminal className="h-4 w-4 text-[var(--accent)]" />
              Gateway Console
            </div>
            <div className="mt-0.5 text-[11px] text-[var(--text-muted)]">
              Live gateway, WARP registration, proxy sweep, relay and TesieCore output
            </div>
          </div>
          <div className="flex flex-wrap items-center gap-4 font-mono text-[11px] tabular-nums">
            <span className="text-[var(--text-muted)]">
              shown <span className="text-[var(--text-primary)]">{formatNumber(filtered.length)}</span>
            </span>
            <span className="text-[var(--text-muted)]">
              buffer <span className="text-[var(--text-primary)]">{formatNumber(summary?.total ?? entries.length)}</span>
            </span>
            <span className="text-[var(--text-muted)]">
              warn <span className={counts.warns > 0 ? "text-[var(--warning)]" : "text-[var(--text-primary)]"}>{formatNumber(counts.warns)}</span>
            </span>
            <span className="text-[var(--text-muted)]">
              error <span className={counts.errors > 0 ? "text-[var(--danger)]" : "text-[var(--text-primary)]"}>{formatNumber(counts.errors)}</span>
            </span>
            <span className="text-[var(--text-muted)]">
              warp <span className="text-[#d2a8ff]">{formatNumber(counts.warp)}</span>
            </span>
          </div>
        </div>
      </section>

      <section className="tr-surface-card min-w-0 overflow-hidden rounded-2xl">
        <div className="flex flex-wrap items-center justify-between gap-3 px-4 pt-4 pb-3">
          <div className="flex flex-wrap items-center gap-2">
            <Button
              size="sm"
              variant={paused ? "secondary" : "primary"}
              onClick={() => setPaused((v) => !v)}
              title="Toggle live tailing"
            >
              {paused ? <Play className="h-3.5 w-3.5" /> : <Pause className="h-3.5 w-3.5" />}
              {paused ? "Paused" : "Live"}
            </Button>
            <Button
              size="sm"
              variant={autoScroll ? "primary" : "secondary"}
              onClick={() => setAutoScroll((v) => !v)}
              title="Follow newest lines automatically"
            >
              <ArrowDownToLine className="h-3.5 w-3.5" />
              Follow
            </Button>
            <Button size="sm" variant="secondary" disabled={fetching} onClick={() => void pull(false)}>
              <RefreshCw className={`h-3.5 w-3.5 ${fetching ? "animate-spin" : ""}`} />
              Refresh
            </Button>
          </div>
          <div className="flex flex-wrap items-center gap-2">
            <Button
              size="sm"
              variant="secondary"
              disabled={filtered.length === 0}
              onClick={() =>
                copyText(
                  "all-console",
                  filtered.map(formatLine).join("\n"),
                  `Copied ${filtered.length} console ${filtered.length === 1 ? "line" : "lines"}`,
                )
              }
            >
              {copiedKey === "all-console" ? (
                <Check className="h-3.5 w-3.5 text-[var(--success)]" />
              ) : (
                <Copy className="h-3.5 w-3.5" />
              )}
              Copy
            </Button>
            <Button size="sm" variant="secondary" disabled={filtered.length === 0} onClick={handleDownload}>
              <Download className="h-3.5 w-3.5" />
              Download
            </Button>
            <Button
              size="sm"
              variant="ghost"
              className="text-[var(--danger)] hover:bg-[var(--danger-soft)] hover:text-[var(--danger)]"
              onClick={() => void handleClear()}
            >
              <Trash2 className="h-3.5 w-3.5" />
              Clear
            </Button>
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-2.5 px-4 pb-3">
          <div className="relative min-w-[220px] flex-1">
            <Search
              className="pointer-events-none absolute top-1/2 left-3 h-3.5 w-3.5 -translate-y-1/2 text-[var(--text-muted)]"
              aria-hidden="true"
            />
            <input
              type="text"
              placeholder="grep message, target, source, or field…"
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              className={`${INPUT_CLASS} pl-8 ${search ? "pr-8" : ""}`}
            />
            {search && (
              <button
                type="button"
                aria-label="Clear search"
                onClick={() => setSearch("")}
                className="absolute top-1/2 right-2 -translate-y-1/2 rounded p-1 text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            )}
          </div>

          <select
            aria-label="Filter console by level"
            value={levelFilter}
            onChange={(e) => setLevelFilter(e.target.value)}
            className={`${INPUT_CLASS} w-auto`}
          >
            <option value="">All levels</option>
            {LEVELS.map((lvl) => (
              <option key={lvl} value={lvl}>
                {lvl.toUpperCase()}
              </option>
            ))}
          </select>

          <select
            aria-label="Filter console by source"
            value={sourceFilter}
            onChange={(e) => setSourceFilter(e.target.value)}
            className={`${INPUT_CLASS} w-auto`}
          >
            {SOURCE_OPTIONS.map((opt) => (
              <option key={opt.value} value={opt.value}>
                {opt.label}
              </option>
            ))}
          </select>

          {hasFilters && (
            <button
              type="button"
              onClick={() => {
                setLevelFilter("");
                setSourceFilter("");
                setSearch("");
              }}
              className="rounded-full bg-[var(--bg-elevated)] px-3 py-1.5 text-xs font-medium text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            >
              Reset filters
            </button>
          )}
        </div>

        {loadError && (
          <div className="mx-4 mb-3 rounded-lg border border-[color-mix(in_srgb,var(--danger)_35%,transparent)] bg-[var(--danger-soft)] px-3 py-2 text-xs text-[var(--danger)]">
            {loadError}
          </div>
        )}

        <div className="relative">
          {filtered.length === 0 ? (
            <div className="bg-[#0b0f14] px-4 py-10">
              <EmptyState
                icon={<Terminal className="h-5 w-5" />}
                title={hasFilters ? "No console lines match those filters" : "Console is quiet"}
                description={
                  hasFilters
                    ? "Widen the level, source, or search filter to see more gateway output."
                    : "Gateway startup, WARP endpoint registration, proxy sweeps, relay errors, and TesieCore logs stream here in real time."
                }
              />
            </div>
          ) : (
            <>
              <div
                ref={scrollRef}
                className="max-h-[calc(100vh-360px)] min-h-[360px] overflow-y-auto bg-[#0b0f14] py-2 font-mono text-[11.5px] leading-[1.55]"
              >
                {filtered.map((entry) => {
                  const fields = formatFields(entry);
                  const rowKey = `console-${entry.id}`;
                  return (
                    <div
                      key={entry.id}
                      onClick={() => copyText(rowKey, formatLine(entry), "Copied console line")}
                      title={JSON.stringify(entry, null, 2)}
                      className="group flex cursor-pointer gap-2.5 px-4 py-[1.5px] hover:bg-white/[0.04]"
                    >
                      <span className="shrink-0 text-[#6e7681] tabular-nums">{clockOf(entry.timestamp)}</span>
                      <span className={`w-[42px] shrink-0 font-semibold ${levelClass(entry.level)}`}>
                        {entry.level.toUpperCase()}
                      </span>
                      <span className={`w-[64px] shrink-0 truncate ${sourceClass(entry.source)}`}>
                        {sourceLabel(entry.source)}
                      </span>
                      <span className="min-w-0 flex-1 break-words text-[#d6e2f0]">
                        {entry.message}
                        {fields && <span className="ml-2 text-[#8b98a9]">{fields}</span>}
                      </span>
                      <span className="hidden shrink-0 text-[#6e7681] group-hover:inline">
                        {copiedKey === rowKey ? (
                          <Check className="h-3 w-3 text-[#7ee787]" />
                        ) : (
                          <Copy className="h-3 w-3" />
                        )}
                      </span>
                    </div>
                  );
                })}
                <div ref={endRef} />
              </div>
              {(!autoScroll || paused) && (
                <button
                  type="button"
                  onClick={jumpToBottom}
                  className="absolute right-4 bottom-4 inline-flex items-center gap-1.5 rounded-full border border-white/10 bg-[#161b22] px-3 py-1.5 font-mono text-[11px] text-[#d6e2f0] shadow-lg hover:bg-[#1f2630]"
                >
                  <ArrowDownToLine className="h-3 w-3" />
                  Jump to latest
                </button>
              )}
            </>
          )}
        </div>

        <div className="flex flex-wrap items-center justify-between gap-2 border-t border-[var(--border-subtle)] px-4 py-2.5 text-[11px] text-[var(--text-muted)]">
          <div className="flex flex-wrap items-center gap-2">
            <StatusPill tone={paused ? "neutral" : "accent"}>{paused ? "PAUSED" : "LIVE"}</StatusPill>
            <span>Tail poll every {POLL_INTERVAL_MS / 1000}s · click any line to copy</span>
          </div>
          <SegmentedControl
            size="xs"
            ariaLabel="Quick console level filter"
            value={levelFilter}
            onChange={setLevelFilter}
            options={[
              { value: "", label: "All" },
              { value: "error", label: "Errors" },
              { value: "warn", label: "Warns" },
              { value: "info", label: "Info" },
            ]}
          />
        </div>
      </section>
    </div>
  );
});

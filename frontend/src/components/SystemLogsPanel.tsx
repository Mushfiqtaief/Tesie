import { memo, useCallback, useEffect, useRef, useState } from "react";
import {
  Check,
  ChevronDown,
  ChevronRight,
  Copy,
  Pause,
  Play,
  RefreshCw,
  Search,
  Terminal,
  Trash2,
  X,
} from "lucide-react";
import { api } from "../api";
import { TableSkeleton } from "./Skeleton";
import {
  Button,
  EmptyState,
  INPUT_CLASS,
  SegmentedControl,
  StatusPill,
  SwitchPanel,
} from "./UiPrimitives";
import type { SystemLogEntry, SystemLogSummary } from "../types";
import { formatNumber } from "../utils/format";

const SOURCE_PILLS: Array<{ value: string; label: string }> = [
  { value: "", label: "All" },
  { value: "tesie_core", label: "TesieCore" },
  { value: "action", label: "Actions" },
  { value: "proxy", label: "Proxy Pool" },
  { value: "warp", label: "WARP" },
  { value: "provider", label: "Providers" },
  { value: "updater", label: "Updater" },
  { value: "system", label: "System" },
];

function formatPreciseClock(ts: number): string {
  const d = new Date(ts);
  if (Number.isNaN(d.getTime())) return "—";
  const hh = String(d.getHours()).padStart(2, "0");
  const mm = String(d.getMinutes()).padStart(2, "0");
  const ss = String(d.getSeconds()).padStart(2, "0");
  const ms = String(d.getMilliseconds()).padStart(3, "0");
  return `${hh}:${mm}:${ss}.${ms}`;
}

function levelTone(level: string): "danger" | "warning" | "accent" | "neutral" {
  switch (level.toLowerCase()) {
    case "error":
      return "danger";
    case "warn":
      return "warning";
    case "info":
      return "accent";
    default:
      return "neutral";
  }
}

function sourceLabel(source: string): string {
  switch (source) {
    case "tesie_core":
      return "TesieCore";
    case "action":
      return "Action";
    case "proxy":
      return "Proxy Pool";
    case "warp":
      return "WARP";
    case "provider":
      return "Provider";
    case "updater":
      return "Updater";
    case "gateway":
      return "Gateway";
    default:
      return "System";
  }
}

function triggerLabel(trigger: string): string {
  switch (trigger) {
    case "manual":
      return "Manual";
    case "auto":
      return "Auto";
    case "core":
      return "Core";
    default:
      return "System";
  }
}

function formatFieldValue(val: unknown): string {
  if (val === null || val === undefined) return "null";
  if (typeof val === "string") return val;
  if (typeof val === "number" || typeof val === "boolean") return String(val);
  return JSON.stringify(val);
}

export const SystemLogsPanel = memo(function SystemLogsPanel({
  onNotify,
  onSummaryChange,
}: {
  onNotify: (msg: string, isErr?: boolean) => void;
  onSummaryChange?: (summary: SystemLogSummary) => void;
}) {
  const [logs, setLogs] = useState<SystemLogEntry[]>([]);
  const [summary, setSummary] = useState<SystemLogSummary>({
    total: 0,
    error: 0,
    warn: 0,
    info: 0,
    tesie_core: 0,
    manual: 0,
    auto: 0,
  });
  const [initialLoading, setInitialLoading] = useState(true);
  const [fetching, setFetching] = useState(false);

  const [sourceFilter, setSourceFilter] = useState("");
  const [levelFilter, setLevelFilter] = useState("");
  const [triggerFilter, setTriggerFilter] = useState("");
  const [search, setSearch] = useState("");
  const [debouncedSearch, setDebouncedSearch] = useState("");
  const [limit, setLimit] = useState(200);
  const [livePoll, setLivePoll] = useState(true);
  const [expandedIds, setExpandedIds] = useState<Set<number>>(new Set());
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const lastLogSigRef = useRef("");

  useEffect(() => {
    const id = window.setTimeout(() => setDebouncedSearch(search), search ? 220 : 0);
    return () => window.clearTimeout(id);
  }, [search]);

  const loadSystemLogs = useCallback(
    async (silent = false) => {
      if (!silent) setFetching(true);
      try {
        const res = await api.getSystemLogs({
          limit,
          source: sourceFilter || undefined,
          level: levelFilter || undefined,
          trigger: triggerFilter || undefined,
          q: debouncedSearch.trim() || undefined,
        });
        const items = res.logs || [];
        const s = res.summary;
        const firstId = items[0]?.id ?? "";
        const lastId = items[items.length - 1]?.id ?? "";
        const sig = `${limit}|${sourceFilter}|${levelFilter}|${triggerFilter}|${debouncedSearch}|${s?.total ?? 0}:${s?.error ?? 0}:${s?.warn ?? 0}:${s?.info ?? 0}:${s?.tesie_core ?? 0}:${items.length}:${firstId}:${lastId}`;
        if (!silent || sig !== lastLogSigRef.current) {
          lastLogSigRef.current = sig;
          setLogs(items);
          if (s) {
            setSummary(s);
            onSummaryChange?.(s);
          }
        }
      } catch (err) {
        if (!silent) {
          onNotify(err instanceof Error ? err.message : "Failed to load system logs", true);
        }
      } finally {
        if (!silent) setFetching(false);
        setInitialLoading(false);
      }
    },
    [debouncedSearch, levelFilter, limit, onNotify, onSummaryChange, sourceFilter, triggerFilter],
  );

  useEffect(() => {
    void loadSystemLogs(false);
  }, [loadSystemLogs]);

  useEffect(() => {
    if (!livePoll) return;
    const id = window.setInterval(() => {
      if (!document.hidden) void loadSystemLogs(true);
    }, 3000);
    return () => window.clearInterval(id);
  }, [livePoll, loadSystemLogs]);

  function copyText(key: string, text: string, msg: string) {
    void navigator.clipboard.writeText(text);
    setCopiedId(key);
    onNotify(msg);
    window.setTimeout(() => {
      setCopiedId((cur) => (cur === key ? null : cur));
    }, 1500);
  }

  async function handleClear() {
    if (!window.confirm("Clear all captured runtime system and TesieCore logs from memory?")) {
      return;
    }
    try {
      const res = await api.clearSystemLogs();
      onNotify(`Cleared ${res.deleted} system log entries`);
      setExpandedIds(new Set());
      await loadSystemLogs(false);
    } catch (err) {
      onNotify(err instanceof Error ? err.message : "Failed to clear system logs", true);
    }
  }

  function toggleExpand(id: number) {
    setExpandedIds((prev) => {
      const next = new Set(prev);
      if (next.has(id)) {
        next.delete(id);
      } else {
        next.add(id);
      }
      return next;
    });
  }

  const hasFilters = Boolean(sourceFilter || levelFilter || triggerFilter || search.trim());

  if (initialLoading) {
    return <TableSkeleton rows={8} />;
  }

  return (
    <div className="space-y-4">
      {/* Compact Telemetry Strip */}
      <section className="tr-surface-card rounded-2xl px-5 py-4">
        <div className="grid grid-cols-2 gap-4 lg:grid-cols-4">
          <div className="min-w-0">
            <div className="text-xs text-[var(--text-muted)]">Captured events</div>
            <div className="mt-1 font-mono text-xl font-semibold text-[var(--text-primary)] tabular-nums">
              {formatNumber(summary.total)}
            </div>
            <div className="mt-0.5 text-[11px] text-[var(--text-muted)] tabular-nums">
              {formatNumber(summary.manual)} manual · {formatNumber(summary.auto)} automated
            </div>
          </div>

          <div className="min-w-0">
            <div className="text-xs text-[var(--text-muted)]">TesieCore (Mihomo)</div>
            <div className="mt-1 font-mono text-xl font-semibold text-[var(--accent)] tabular-nums">
              {formatNumber(summary.tesie_core)}
            </div>
            <div className="mt-0.5 text-[11px] text-[var(--text-muted)]">
              Stdout &amp; stderr engine events
            </div>
          </div>

          <div className="min-w-0">
            <div className="text-xs text-[var(--text-muted)]">Warnings</div>
            <div
              className={`mt-1 font-mono text-xl font-semibold tabular-nums ${
                summary.warn > 0 ? "text-[var(--warning)]" : "text-[var(--text-primary)]"
              }`}
            >
              {formatNumber(summary.warn)}
            </div>
            <div className="mt-0.5 text-[11px] text-[var(--text-muted)]">
              Retries, fallbacks &amp; 4xx actions
            </div>
          </div>

          <div className="min-w-0">
            <div className="text-xs text-[var(--text-muted)]">Errors</div>
            <div
              className={`mt-1 font-mono text-xl font-semibold tabular-nums ${
                summary.error > 0 ? "text-[var(--danger)]" : "text-[var(--success)]"
              }`}
            >
              {formatNumber(summary.error)}
            </div>
            <div className="mt-0.5 text-[11px] text-[var(--text-muted)]">
              Runtime failures &amp; core errors
            </div>
          </div>
        </div>
      </section>

      {/* Main Log Stream Card */}
      <section className="tr-surface-card min-w-0 overflow-hidden rounded-2xl">
        {/* Source Pills + Actions */}
        <div className="flex flex-wrap items-center justify-between gap-3 px-4 pt-4 pb-3">
          <SegmentedControl
            size="sm"
            wrap
            ariaLabel="Log source filter"
            value={sourceFilter}
            onChange={setSourceFilter}
            options={SOURCE_PILLS}
          />

          <div className="flex flex-wrap items-center gap-2">
            <Button
              size="sm"
              variant={livePoll ? "primary" : "secondary"}
              onClick={() => setLivePoll((v) => !v)}
              title="Toggle 3s auto-refresh"
            >
              {livePoll ? <Pause className="h-3.5 w-3.5" /> : <Play className="h-3.5 w-3.5" />}
              {livePoll ? "Live" : "Paused"}
            </Button>
            <Button
              size="sm"
              variant="secondary"
              disabled={fetching}
              onClick={() => void loadSystemLogs(false)}
            >
              <RefreshCw className={`h-3.5 w-3.5 ${fetching ? "animate-spin" : ""}`} />
              Refresh
            </Button>
            <Button
              size="sm"
              variant="secondary"
              disabled={logs.length === 0}
              onClick={() =>
                copyText(
                  "all-sys",
                  JSON.stringify(logs, null, 2),
                  `Copied ${logs.length} system log ${logs.length === 1 ? "entry" : "entries"} (JSON)`,
                )
              }
            >
              {copiedId === "all-sys" ? (
                <Check className="h-3.5 w-3.5 text-[var(--success)]" />
              ) : (
                <Copy className="h-3.5 w-3.5" />
              )}
              Copy JSON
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

        {/* Search + Level/Trigger/Limit Filters */}
        <div className="flex flex-wrap items-center gap-2.5 px-4 pb-3">
          <div className="relative min-w-[220px] flex-1">
            <Search
              className="pointer-events-none absolute top-1/2 left-3 h-3.5 w-3.5 -translate-y-1/2 text-[var(--text-muted)]"
              aria-hidden="true"
            />
            <input
              type="text"
              placeholder="Search message, target, URL, error, or field…"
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
            aria-label="Filter by log level"
            value={levelFilter}
            onChange={(e) => setLevelFilter(e.target.value)}
            className={`${INPUT_CLASS} w-auto`}
          >
            <option value="">All levels</option>
            <option value="error">Error</option>
            <option value="warn">Warn</option>
            <option value="info">Info</option>
            <option value="debug">Debug</option>
          </select>

          <select
            aria-label="Filter by trigger type"
            value={triggerFilter}
            onChange={(e) => setTriggerFilter(e.target.value)}
            className={`${INPUT_CLASS} w-auto`}
          >
            <option value="">All triggers</option>
            <option value="manual">Manual actions</option>
            <option value="auto">Automated jobs</option>
            <option value="core">TesieCore</option>
            <option value="system">System lifecycle</option>
          </select>

          <select
            aria-label="Rows to load"
            value={limit}
            onChange={(e) => setLimit(Number(e.target.value))}
            className={`${INPUT_CLASS} w-auto`}
          >
            <option value={100}>100 rows</option>
            <option value={200}>200 rows</option>
            <option value={500}>500 rows</option>
            <option value={1000}>1000 rows</option>
          </select>

          {hasFilters && (
            <button
              type="button"
              onClick={() => {
                setSourceFilter("");
                setLevelFilter("");
                setTriggerFilter("");
                setSearch("");
                setDebouncedSearch("");
              }}
              className="rounded-full bg-[var(--bg-elevated)] px-3 py-1.5 text-xs font-medium text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            >
              Reset filters
            </button>
          )}
        </div>

        {/* Entries */}
        <SwitchPanel transitionKey={sourceFilter}>
        {logs.length === 0 ? (
          <div className="px-4 pb-6">
            <EmptyState
              icon={<Terminal className="h-5 w-5" />}
              title={hasFilters ? "No system logs match those filters" : "No system logs captured yet"}
              description={
                hasFilters
                  ? "Widen your source, level, trigger, or search filter."
                  : "TesieCore events, manual dashboard actions, background proxy sweeps, and runtime warnings will appear here automatically."
              }
            />
          </div>
        ) : (
          <div className="space-y-1.5 px-4 pb-4">
            {logs.map((entry) => {
              const expanded = expandedIds.has(entry.id);
              const fieldPairs = entry.fields ? Object.entries(entry.fields) : [];
              const rowKey = `sys-${entry.id}`;
              return (
                <div
                  key={entry.id}
                  className="rounded-xl bg-[var(--bg-elevated)]/65 transition-colors hover:bg-[var(--bg-elevated)]"
                >
                  <div className="flex items-start gap-2.5 px-3.5 py-2.5">
                    <button
                      type="button"
                      onClick={() => toggleExpand(entry.id)}
                      aria-expanded={expanded}
                      aria-label={expanded ? "Collapse log details" : "Expand log details"}
                      className="mt-0.5 rounded p-0.5 text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                    >
                      {expanded ? (
                        <ChevronDown className="h-3.5 w-3.5" />
                      ) : (
                        <ChevronRight className="h-3.5 w-3.5" />
                      )}
                    </button>

                    <span className="mt-0.5 shrink-0 font-mono text-[11px] text-[var(--text-muted)] tabular-nums">
                      {formatPreciseClock(entry.timestamp)}
                    </span>

                    <div className="mt-0.5 flex shrink-0 items-center gap-1.5">
                      <StatusPill tone={levelTone(entry.level)}>
                        {entry.level.toUpperCase()}
                      </StatusPill>
                      <span className="rounded-full bg-[var(--bg-surface)] px-2 py-0.5 text-[10.5px] font-medium text-[var(--text-secondary)]">
                        {sourceLabel(entry.source)}
                      </span>
                      <span className="hidden rounded-full bg-[var(--bg-surface)] px-2 py-0.5 font-mono text-[10px] text-[var(--text-muted)] sm:inline-flex">
                        {triggerLabel(entry.trigger)}
                      </span>
                    </div>

                    <div
                      className="min-w-0 flex-1 cursor-pointer"
                      onClick={() => toggleExpand(entry.id)}
                    >
                      <div className="break-words text-xs font-medium text-[var(--text-primary)]">
                        {entry.message}
                      </div>
                      {fieldPairs.length > 0 && (
                        <div className="mt-1 flex flex-wrap gap-1.5">
                          {fieldPairs.slice(0, 6).map(([k, v]) => (
                            <span
                              key={k}
                              className="inline-flex max-w-full items-center gap-1 rounded-md bg-[var(--bg-canvas)]/70 px-1.5 py-0.5 font-mono text-[10.5px] text-[var(--text-secondary)]"
                            >
                              <span className="text-[var(--text-muted)]">{k}=</span>
                              <span className="truncate max-w-[260px]">{formatFieldValue(v)}</span>
                            </span>
                          ))}
                        </div>
                      )}
                    </div>

                    <button
                      type="button"
                      title="Copy log entry as JSON"
                      onClick={() =>
                        copyText(rowKey, JSON.stringify(entry, null, 2), "Copied log entry JSON")
                      }
                      className="shrink-0 rounded-lg p-1.5 text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                    >
                      {copiedId === rowKey ? (
                        <Check className="h-3.5 w-3.5 text-[var(--success)]" />
                      ) : (
                        <Copy className="h-3.5 w-3.5" />
                      )}
                    </button>
                  </div>

                  {expanded && (
                    <div className="mx-3.5 mb-3 rounded-lg bg-[var(--bg-canvas)]/80 p-3 font-mono text-[11px] text-[var(--text-secondary)]">
                      <div className="mb-1.5 flex flex-wrap items-center gap-x-4 gap-y-1 text-[10.5px] text-[var(--text-muted)]">
                        <span>target: {entry.target || "—"}</span>
                        <span>trigger: {entry.trigger}</span>
                        <span>at: {new Date(entry.timestamp).toISOString()}</span>
                      </div>
                      <pre className="overflow-x-auto whitespace-pre-wrap break-all">
                        {JSON.stringify(entry, null, 2)}
                      </pre>
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        )}
        </SwitchPanel>
      </section>
    </div>
  );
});

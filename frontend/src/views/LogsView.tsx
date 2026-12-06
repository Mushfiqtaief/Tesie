import { memo, useCallback, useEffect, useId, useMemo, useRef, useState } from "react";
import {
  Activity,
  AlertTriangle,
  ArrowDown,
  ArrowUp,
  Check,
  CheckCircle2,
  ChevronDown,
  ChevronUp,
  Copy,
  Download,
  FileJson,
  RefreshCw,
  Repeat,
  RotateCcw,
  Search,
  Sparkles,
  Terminal,
  Trash2,
  X,
} from "lucide-react";
import { api } from "../api";
import { SystemLogsPanel } from "../components/SystemLogsPanel";
import {
  LogDiagnosticContent,
  buildDiagnosticReport,
  extractLegMeta,
  parseAttemptLegs,
} from "../components/LogDiagnosticContent";
import { ProviderIcon } from "../components/ProviderIcon";
import { TableSkeleton } from "../components/Skeleton";
import {
  Button,
  EmptyState,
  INPUT_CLASS,
  SegmentedControl,
  SlideOverDrawer,
  SwitchPanel,
} from "../components/UiPrimitives";
import type { ProxyBrief, SystemLogSummary, UsageLogRecord } from "../types";
import {
  formatClockTime,
  formatCompactNumber,
  formatCooldownReason,
  formatMs,
  formatNumber,
  formatTps,
  getProviderLogo,
  providerDisplayName,
  statusColorStyle,
} from "../utils/format";

type SortField = "time" | "status" | "model" | "tokens" | "speed" | "latency";

const MODEL_COLLATOR = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" });

function csvEscape(value: string | number | null | undefined): string {
  const s = value === null || value === undefined ? "" : String(value);
  if (/[",\n\r]/.test(s)) {
    return `"${s.replace(/"/g, '""')}"`;
  }
  return s;
}

function formatPctRate(ok: number, total: number): string {
  if (total <= 0) return "—";
  const pct = (ok / total) * 100;
  return pct >= 99.95 ? "100%" : `${pct.toFixed(1)}%`;
}

export const LogsView = memo(function LogsView({
  proxies,
  refreshSignal,
  onNotify,
}: {
  proxies: ProxyBrief[];
  refreshSignal: number;
  onNotify: (msg: string, isErr?: boolean) => void;
}) {
  const captionId = useId();
  const searchInputRef = useRef<HTMLInputElement | null>(null);

  const [activeLogTab, setActiveLogTab] = useState<"routing" | "system">("routing");
  const [systemSummary, setSystemSummary] = useState<SystemLogSummary | null>(null);

  const [logs, setLogs] = useState<UsageLogRecord[]>([]);
  const [initialLoading, setInitialLoading] = useState(true);
  const [fetching, setFetching] = useState(false);

  const [statusFilter, setStatusFilter] = useState("");
  const [proxyFilter, setProxyFilter] = useState("");
  const [modelFilter, setModelFilter] = useState("");
  const [search, setSearch] = useState("");
  const [debouncedSearch, setDebouncedSearch] = useState("");
  const [limit, setLimit] = useState(100);

  const [sortField, setSortField] = useState<SortField>("time");
  const [sortAsc, setSortAsc] = useState(false);
  const [sortAnnouncement, setSortAnnouncement] = useState("");

  const [selected, setSelected] = useState<UsageLogRecord | null>(null);
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  const [isDesktopXl, setIsDesktopXl] = useState(() =>
    typeof window !== "undefined" ? window.matchMedia("(min-width: 1280px)").matches : false,
  );

  useEffect(() => {
    if (typeof window === "undefined") return;
    const mql = window.matchMedia("(min-width: 1280px)");
    const onChange = (e: MediaQueryListEvent) => setIsDesktopXl(e.matches);
    setIsDesktopXl(mql.matches);
    mql.addEventListener("change", onChange);
    return () => mql.removeEventListener("change", onChange);
  }, []);

  useEffect(() => {
    const id = window.setTimeout(() => setDebouncedSearch(search), search ? 250 : 0);
    return () => window.clearTimeout(id);
  }, [search]);

  const loadLogs = useCallback(async () => {
    setFetching(true);
    try {
      const data = await api.getLogs({
        limit,
        status: statusFilter || undefined,
        proxy: proxyFilter || undefined,
        model: modelFilter || undefined,
        q: debouncedSearch.trim() || undefined,
      });
      setLogs(data);
      setSelected((cur) => (cur ? data.find((row) => row.id === cur.id) ?? null : null));
    } catch (err) {
      onNotify(err instanceof Error ? err.message : "Failed to load logs", true);
    } finally {
      setFetching(false);
      setInitialLoading(false);
    }
  }, [debouncedSearch, limit, modelFilter, onNotify, proxyFilter, statusFilter]);

  useEffect(() => {
    void loadLogs();
  }, [loadLogs, refreshSignal]);

  function copyWithFeedback(key: string, text: string, toastMsg?: string) {
    void navigator.clipboard.writeText(text);
    setCopiedKey(key);
    if (toastMsg) {
      onNotify(toastMsg);
    }
    setTimeout(() => {
      setCopiedKey((cur) => (cur === key ? null : cur));
    }, 1600);
  }

  function resetAllFilters() {
    setStatusFilter("");
    setProxyFilter("");
    setModelFilter("");
    setSearch("");
    setDebouncedSearch("");
  }

  const hasActiveFilters = Boolean(
    statusFilter || proxyFilter || modelFilter || search.trim(),
  );

  const distinctModels = useMemo(
    () => Array.from(new Set(logs.map((l) => l.model))).sort((a, b) => MODEL_COLLATOR.compare(a, b)),
    [logs],
  );

  const summaryStats = useMemo(() => {
    let ok = 0;
    let retried = 0;
    let promptSum = 0;
    let cachedSum = 0;
    let completionSum = 0;
    let speedSum = 0;
    let speedCount = 0;
    let ttftSum = 0;
    let ttftCount = 0;
    const latencies: number[] = [];

    for (const l of logs) {
      const isOk = l.status_code >= 200 && l.status_code < 300;
      if (isOk) ok += 1;
      if ((l.attempt_count ?? 1) > 1) retried += 1;
      promptSum += l.prompt_tokens;
      cachedSum += l.cached_tokens;
      completionSum += l.completion_tokens;
      if (isOk) {
        if (l.tokens_per_sec && l.tokens_per_sec > 0) {
          speedSum += l.tokens_per_sec;
          speedCount += 1;
        }
        if (l.ttft_ms && l.ttft_ms > 0) {
          ttftSum += l.ttft_ms;
          ttftCount += 1;
        }
        if (l.latency_ms > 0) {
          latencies.push(l.latency_ms);
        }
      }
    }

    latencies.sort((a, b) => a - b);
    const p50Latency =
      latencies.length > 0 ? latencies[Math.floor((latencies.length - 1) * 0.5)] : 0;
    const grossContext = promptSum + cachedSum;
    const cacheHitPct = grossContext > 0 ? Math.round((cachedSum / grossContext) * 100) : 0;

    return {
      total: logs.length,
      ok,
      err: logs.length - ok,
      retried,
      successPct: logs.length > 0 ? (ok / logs.length) * 100 : null,
      promptSum,
      cachedSum,
      completionSum,
      cacheHitPct,
      avgSpeed: speedCount > 0 ? speedSum / speedCount : 0,
      avgTtft: ttftCount > 0 ? ttftSum / ttftCount : 0,
      p50Latency,
    };
  }, [logs]);

  const parsedLogRows = useMemo(
    () =>
      logs.map((log) => {
        const legs = parseAttemptLegs(log.attempt_trace);
        return {
          log,
          st: statusColorStyle(log.status_code),
          ok: log.status_code >= 200 && log.status_code < 300,
          attempts: log.attempt_count ?? 1,
          legMeta: extractLegMeta(legs),
          rowCopyId: `row-${log.id}`,
          cleanErr: formatCooldownReason(log.error_detail) || log.error_kind || "",
        };
      }),
    [logs],
  );

  const sortedRows = useMemo(() => {
    const dir = sortAsc ? 1 : -1;
    return [...parsedLogRows].sort((a, b) => {
      switch (sortField) {
        case "time":
          return (a.log.created_at - b.log.created_at) * dir;
        case "status":
          return (a.log.status_code - b.log.status_code) * dir;
        case "model":
          return MODEL_COLLATOR.compare(a.log.model, b.log.model) * dir;
        case "tokens": {
          const aTok = a.log.prompt_tokens + a.log.completion_tokens;
          const bTok = b.log.prompt_tokens + b.log.completion_tokens;
          return (aTok - bTok) * dir;
        }
        case "speed":
          return ((a.log.tokens_per_sec ?? 0) - (b.log.tokens_per_sec ?? 0)) * dir;
        case "latency":
          return (a.log.latency_ms - b.log.latency_ms) * dir;
      }
    });
  }, [parsedLogRows, sortAsc, sortField]);

  function toggleSort(field: SortField, label: string) {
    const nextAsc = sortField === field ? !sortAsc : field === "model";
    setSortField(field);
    setSortAsc(nextAsc);
    setSortAnnouncement(
      `Sorted by ${label}, ${nextAsc ? "ascending" : "descending"}, ${sortedRows.length} rows`,
    );
  }

  function handleCopyFilteredLogs() {
    if (sortedRows.length === 0) return;
    const payload = JSON.stringify(
      sortedRows.map((r) => buildDiagnosticReport(r.log)),
      null,
      2,
    );
    copyWithFeedback(
      "batch-json",
      payload,
      `Copied ${sortedRows.length} log ${sortedRows.length === 1 ? "entry" : "entries"} (JSON)`,
    );
  }

  function handleExportCsv() {
    if (sortedRows.length === 0) return;
    const headers = [
      "id",
      "timestamp",
      "status_code",
      "provider",
      "model",
      "proxy_name",
      "egress_ip",
      "attempts",
      "prompt_tokens",
      "cached_tokens",
      "completion_tokens",
      "total_tokens",
      "tokens_per_sec",
      "ttft_ms",
      "latency_ms",
      "error_kind",
      "error_summary",
    ];
    const lines = [headers.join(",")];
    for (const { log, cleanErr } of sortedRows) {
      lines.push(
        [
          log.id,
          new Date(log.created_at).toISOString(),
          log.status_code,
          log.provider_id,
          log.model,
          log.proxy_name,
          log.egress_ip ?? "",
          log.attempt_count ?? 1,
          log.prompt_tokens,
          log.cached_tokens,
          log.completion_tokens,
          log.total_tokens,
          (log.tokens_per_sec ?? 0).toFixed(2),
          log.ttft_ms ?? "",
          log.latency_ms,
          log.error_kind ?? "",
          cleanErr,
        ]
          .map(csvEscape)
          .join(","),
      );
    }
    const blob = new Blob([lines.join("\r\n")], { type: "text/csv;charset=utf-8;" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = `tesie-logs-${new Date().toISOString().slice(0, 19).replace(/[:T]/g, "-")}.csv`;
    document.body.appendChild(a);
    a.click();
    a.remove();
    URL.revokeObjectURL(url);
    onNotify(`Exported ${sortedRows.length} log rows as CSV`);
  }

  async function handleClear() {
    if (!window.confirm("Delete all stored request logs from SQLite?")) return;
    try {
      const res = await api.clearLogs();
      onNotify(`Cleared ${res.deleted} log entries`);
      setSelected(null);
      await loadLogs();
    } catch (err) {
      onNotify(err instanceof Error ? err.message : "Failed to clear logs", true);
    }
  }

  const selectedIndex = useMemo(
    () => (selected ? sortedRows.findIndex((r) => r.log.id === selected.id) : -1),
    [selected, sortedRows],
  );

  const stepSelected = useCallback(
    (delta: -1 | 1) => {
      if (sortedRows.length === 0) return;
      if (selectedIndex === -1) {
        setSelected(sortedRows[delta > 0 ? 0 : sortedRows.length - 1].log);
        return;
      }
      const nextIdx = Math.max(0, Math.min(sortedRows.length - 1, selectedIndex + delta));
      setSelected(sortedRows[nextIdx].log);
    },
    [selectedIndex, sortedRows],
  );

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      const target = e.target as HTMLElement | null;
      const inField =
        !!target &&
        (target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.tagName === "SELECT" ||
          target.isContentEditable);

      if (e.key === "/" && !e.ctrlKey && !e.metaKey && !e.altKey && !inField) {
        e.preventDefault();
        searchInputRef.current?.focus();
        return;
      }

      if (e.key === "Escape") {
        if (target === searchInputRef.current && search) {
          setSearch("");
          return;
        }
        if (selected && isDesktopXl) {
          setSelected(null);
          return;
        }
      }

      if (!inField && (e.key === "ArrowDown" || e.key === "ArrowUp") && sortedRows.length > 0) {
        e.preventDefault();
        stepSelected(e.key === "ArrowDown" ? 1 : -1);
      }
    };

    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [isDesktopXl, search, selected, sortedRows.length, stepSelected]);

  function renderSortHeader(
    field: SortField,
    label: string,
    align: "left" | "right" = "left",
    extraClass = "",
  ) {
    const active = sortField === field;
    const ariaSort = active ? (sortAsc ? "ascending" : "descending") : undefined;
    return (
      <th
        scope="col"
        aria-sort={ariaSort}
        className={`bg-[var(--bg-elevated)] p-0 first:rounded-l-lg last:rounded-r-lg ${extraClass}`}
      >
        <button
          type="button"
          aria-description="Sortable"
          onClick={() => toggleSort(field, label)}
          className={`flex min-h-[32px] w-full items-center gap-1 px-3 py-2 text-[11px] font-medium whitespace-nowrap transition-colors hover:text-[var(--text-primary)] focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-[var(--accent)] ${
            align === "right" ? "justify-end text-right" : "justify-start text-left"
          } ${active ? "text-[var(--text-primary)]" : "text-[var(--text-muted)]"}`}
        >
          <span>{label}</span>
          {active &&
            (sortAsc ? (
              <ArrowUp className="h-3 w-3 shrink-0" aria-hidden="true" />
            ) : (
              <ArrowDown className="h-3 w-3 shrink-0" aria-hidden="true" />
            ))}
        </button>
      </th>
    );
  }

  const statusPills = [
    { value: "", label: "All" },
    { value: "2xx", label: "2xx OK" },
    { value: "429", label: "429" },
    { value: "error", label: "Errors" },
  ];

  const successColorClass =
    summaryStats.successPct === null
      ? "text-[var(--text-primary)]"
      : summaryStats.successPct >= 98
        ? "text-[var(--success)]"
        : summaryStats.successPct >= 90
          ? "text-[var(--warning)]"
          : "text-[var(--danger)]";

  if (initialLoading && activeLogTab === "routing") {
    return <TableSkeleton rows={8} />;
  }

  const systemAlertCount = (systemSummary?.error ?? 0) + (systemSummary?.warn ?? 0);

  return (
    <div className="space-y-4">
      {/* Unified Logs View Switcher */}
      <div className="flex flex-wrap items-center justify-between gap-3">
        <SegmentedControl<"routing" | "system">
          surface="surface"
          size="sm"
          ariaLabel="Log stream category"
          value={activeLogTab}
          onChange={setActiveLogTab}
          options={[
            {
              value: "routing",
              label: "AI Routing",
              icon: <Activity className="h-3.5 w-3.5" />,
            },
            {
              value: "system",
              label: "System & Core",
              icon: <Terminal className="h-3.5 w-3.5" />,
              badge:
                systemAlertCount > 0 ? (
                  <span
                    className={`rounded-full px-1.5 py-0.5 font-mono text-[10px] leading-none tabular-nums ${
                      (systemSummary?.error ?? 0) > 0
                        ? "bg-[var(--danger-soft)] text-[var(--danger)]"
                        : "bg-[var(--warning-soft)] text-[var(--warning)]"
                    }`}
                  >
                    {systemAlertCount}
                  </span>
                ) : undefined,
            },
          ]}
        />
      </div>

      <SwitchPanel transitionKey={activeLogTab}>
      {activeLogTab === "system" ? (
        <SystemLogsPanel onNotify={onNotify} onSummaryChange={setSystemSummary} />
      ) : (
        <>
      {/* Compact Operational Telemetry Strip */}
      <section className="tr-surface-card rounded-2xl px-5 py-4">
        <div className="grid grid-cols-2 gap-4 lg:grid-cols-4">
          <div className="min-w-0">
            <div className="text-xs text-[var(--text-muted)]">Visible requests</div>
            <div className="mt-1 font-mono text-xl font-semibold text-[var(--text-primary)] tabular-nums">
              {formatNumber(summaryStats.total)}
            </div>
            <div className="mt-0.5 text-[11px] text-[var(--text-muted)] tabular-nums">
              <span className="text-[var(--success)]">{summaryStats.ok} OK</span>
              {" · "}
              <span className={summaryStats.err > 0 ? "text-[var(--danger)]" : undefined}>
                {summaryStats.err} failed / 429
              </span>
            </div>
          </div>

          <div className="min-w-0">
            <div className="text-xs text-[var(--text-muted)]">Success rate</div>
            <div className={`mt-1 font-mono text-xl font-semibold tabular-nums ${successColorClass}`}>
              {formatPctRate(summaryStats.ok, summaryStats.total)}
            </div>
            <div className="mt-0.5 text-[11px] text-[var(--text-muted)] tabular-nums">
              {summaryStats.retried > 0
                ? `${summaryStats.retried} retried via failover`
                : "Single-hop delivery"}
            </div>
          </div>

          <div className="min-w-0">
            <div className="text-xs text-[var(--text-muted)]">Median latency &amp; speed</div>
            <div className="mt-1 flex flex-wrap items-baseline gap-2 font-mono tabular-nums">
              <span className="text-xl font-semibold text-[var(--text-primary)]">
                {summaryStats.p50Latency > 0 ? formatMs(summaryStats.p50Latency) : "—"}
              </span>
              <span className="text-xs font-semibold text-[var(--speed)]">
                {summaryStats.avgSpeed > 0 ? formatTps(summaryStats.avgSpeed) : "—"}
              </span>
            </div>
            <div className="mt-0.5 text-[11px] text-[var(--text-muted)] tabular-nums">
              Avg TTFT {summaryStats.avgTtft > 0 ? formatMs(summaryStats.avgTtft) : "—"}
            </div>
          </div>

          <div className="min-w-0">
            <div className="text-xs text-[var(--text-muted)]">Token volume</div>
            <div className="mt-1 flex flex-wrap items-baseline gap-2 font-mono text-lg font-semibold tabular-nums">
              <span className="text-[var(--token-in)]">
                &uarr;{formatCompactNumber(summaryStats.promptSum)}
              </span>
              <span className="text-[var(--token-out)]">
                &darr;{formatCompactNumber(summaryStats.completionSum)}
              </span>
            </div>
            <div className="mt-0.5 text-[11px] text-[var(--text-muted)] tabular-nums">
              <span className="text-[var(--token-cache)]">
                {formatCompactNumber(summaryStats.cachedSum)} cached
              </span>
              {summaryStats.promptSum + summaryStats.cachedSum > 0 && (
                <span> ({summaryStats.cacheHitPct}% hit)</span>
              )}
            </div>
          </div>
        </div>
      </section>

      {/* Master-Detail Workbench */}
      <div
        className={
          selected && isDesktopXl
            ? "grid grid-cols-1 gap-4 xl:grid-cols-[minmax(0,1fr)_430px] xl:items-start"
            : ""
        }
      >
        {/* Main Table Surface */}
        <section className="tr-surface-card min-w-0 overflow-hidden rounded-2xl">
          {/* Row 1: 1-Click Status Pills & Actions */}
          <div className="flex flex-wrap items-center justify-between gap-3 px-4 pt-4 pb-3">
            <SegmentedControl
              size="sm"
              ariaLabel="Quick status filter"
              value={statusFilter}
              onChange={setStatusFilter}
              options={statusPills}
            />

            <div className="flex flex-wrap items-center gap-1.5">
              <Button
                variant="secondary"
                size="sm"
                onClick={handleExportCsv}
                disabled={sortedRows.length === 0}
                title="Download visible logs as CSV"
              >
                <Download className="h-3.5 w-3.5" />
                Export CSV
              </Button>
              <Button
                variant="secondary"
                size="sm"
                onClick={handleCopyFilteredLogs}
                disabled={sortedRows.length === 0}
                title="Copy all visible logs as structured diagnostic JSON"
              >
                {copiedKey === "batch-json" ? (
                  <Check className="h-3.5 w-3.5 text-[var(--success)]" />
                ) : (
                  <FileJson className="h-3.5 w-3.5 text-[var(--accent)]" />
                )}
                {copiedKey === "batch-json" ? "Copied" : "Copy JSON"}
              </Button>
              <Button
                variant="secondary"
                size="sm"
                onClick={() => void loadLogs()}
                disabled={fetching}
              >
                <RefreshCw className={`h-3.5 w-3.5 ${fetching ? "animate-spin" : ""}`} />
                Refresh
              </Button>
              <Button variant="ghost" size="sm" onClick={() => void handleClear()}>
                <Trash2 className="h-3.5 w-3.5 text-[var(--danger)]" />
                Clear
              </Button>
            </div>
          </div>

          {/* Row 2: Inset Search & Granular Filters */}
          <div className="mx-4 mb-3 grid grid-cols-1 gap-2 rounded-xl bg-[var(--bg-elevated)]/65 px-3 py-2.5 sm:grid-cols-2 lg:grid-cols-12">
            <div className="relative sm:col-span-2 lg:col-span-4">
              <Search className="pointer-events-none absolute top-2 left-2.5 h-3.5 w-3.5 text-[var(--text-muted)]" />
              <input
                ref={searchInputRef}
                type="text"
                aria-label="Search logs"
                placeholder="Search request ID, session, model, IP, or error…"
                value={search}
                onChange={(e) => setSearch(e.target.value)}
                className={`${INPUT_CLASS} py-1 pr-11 pl-8`}
              />
              {search ? (
                <button
                  type="button"
                  onClick={() => setSearch("")}
                  aria-label="Clear search"
                  className="absolute top-1.5 right-2 rounded p-0.5 text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                >
                  <X className="h-3.5 w-3.5" />
                </button>
              ) : (
                <kbd
                  aria-hidden="true"
                  className="pointer-events-none absolute top-1.5 right-2 rounded bg-[var(--bg-surface)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--text-muted)]"
                >
                  /
                </kbd>
              )}
            </div>

            <div className="lg:col-span-3">
              <select
                aria-label="Filter by model"
                value={modelFilter}
                onChange={(e) => setModelFilter(e.target.value)}
                className={`${INPUT_CLASS} py-1`}
              >
                <option value="">All Models</option>
                {distinctModels.map((m) => (
                  <option key={m} value={m}>
                    {m}
                  </option>
                ))}
              </select>
            </div>

            <div className="lg:col-span-2">
              <select
                aria-label="Filter by proxy"
                value={proxyFilter}
                onChange={(e) => setProxyFilter(e.target.value)}
                className={`${INPUT_CLASS} py-1`}
              >
                <option value="">All Proxies</option>
                {proxies.map((p) => (
                  <option key={p.id} value={p.name}>
                    {p.name}
                  </option>
                ))}
              </select>
            </div>

            <div className="lg:col-span-2">
              <select
                aria-label="Filter by status code"
                value={statusFilter}
                onChange={(e) => setStatusFilter(e.target.value)}
                className={`${INPUT_CLASS} py-1`}
              >
                <option value="">All Statuses</option>
                <option value="2xx">2xx Success</option>
                <option value="429">429 Rate Limited</option>
                <option value="502">502 Dial / EOF</option>
                <option value="403">403 Forbidden</option>
                <option value="error">All Errors (!2xx)</option>
              </select>
            </div>

            <div className="flex items-center gap-1.5 lg:col-span-1">
              <select
                aria-label="Row limit"
                value={limit}
                onChange={(e) => setLimit(Number(e.target.value))}
                className={`${INPUT_CLASS} py-1`}
              >
                <option value={50}>50</option>
                <option value={100}>100</option>
                <option value={250}>250</option>
                <option value={500}>500</option>
              </select>
            </div>
          </div>

          {hasActiveFilters && (
            <div className="mx-4 mb-2.5 flex items-center justify-between text-[11px] text-[var(--text-muted)]">
              <span>
                Showing <span className="font-mono font-medium text-[var(--text-primary)]">{sortedRows.length}</span>{" "}
                filtered {sortedRows.length === 1 ? "request" : "requests"}
              </span>
              <button
                type="button"
                onClick={resetAllFilters}
                className="inline-flex items-center gap-1 font-medium text-[var(--accent)] hover:underline"
              >
                <RotateCcw className="h-3 w-3" />
                Reset filters
              </button>
            </div>
          )}

          {/* Accessible Single Live Sort Status */}
          <div role="status" className="sr-only">
            {sortAnnouncement}
          </div>

          {/* Table or Empty State */}
          {sortedRows.length === 0 ? (
            <div className="p-5">
              {hasActiveFilters ? (
                <EmptyState
                  icon={<Search className="h-5 w-5" />}
                  title="No matching requests"
                  description="No recorded requests match your current search or filter criteria."
                  action={
                    <Button variant="secondary" size="sm" onClick={resetAllFilters}>
                      <RotateCcw className="h-3.5 w-3.5" />
                      Reset filters
                    </Button>
                  }
                />
              ) : (
                <EmptyState
                  icon={<Sparkles className="h-5 w-5" />}
                  title="No requests logged yet"
                  description="Send requests via /v1/chat/completions or Playground to inspect latency, token usage, and upstream failover chains."
                />
              )}
            </div>
          ) : (
            <div
              tabIndex={0}
              role="region"
              aria-labelledby={captionId}
              className="smooth-scroll max-h-[calc(100vh-310px)] min-h-[360px] overflow-auto px-4 pb-4 focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-[var(--accent)]"
            >
              <table className="w-full min-w-[780px] border-separate border-spacing-0 text-left text-xs">
                <caption id={captionId} className="sr-only">
                  Gateway request telemetry logs
                </caption>
                <thead className="sticky top-0 z-10 bg-[var(--bg-surface)]">
                  <tr>
                    {renderSortHeader("time", "Time", "left", "w-[82px]")}
                    {renderSortHeader("status", "Status", "left", "w-[136px]")}
                    {renderSortHeader("model", "Model & route", "left")}
                    {renderSortHeader("tokens", "Tokens", "right", "w-[138px]")}
                    {renderSortHeader("speed", "Speed", "right", "w-[96px]")}
                    {renderSortHeader("latency", "Latency", "right", "w-[104px]")}
                    <th
                      scope="col"
                      className="w-[48px] bg-[var(--bg-elevated)] py-2 pl-2 pr-3 text-right text-[11px] font-medium text-[var(--text-muted)] last:rounded-r-lg"
                    >
                      Copy
                    </th>
                  </tr>
                </thead>
                <tbody className="tabular-nums">
                  {sortedRows.map(
                    ({ log, st, ok, attempts, legMeta, rowCopyId, cleanErr }, idx) => {
                      const isSelected = selected?.id === log.id;
                      const rowBg = isSelected
                        ? "bg-[var(--accent-soft)]/50"
                        : idx % 2 === 1
                          ? "bg-[var(--bg-elevated)]/45 hover:bg-[var(--bg-hover)]/70"
                          : "hover:bg-[var(--bg-hover)]/70";
                      const secondaryRoute = [
                        providerDisplayName(log.provider_id),
                        log.proxy_name,
                        log.egress_ip,
                        legMeta.accountEmail,
                      ]
                        .filter(Boolean)
                        .join(" · ");

                      return (
                        <tr
                          key={log.id}
                          onClick={() => setSelected(log)}
                          aria-selected={isSelected}
                          className={`cv-row cursor-pointer transition-colors duration-150 [transition-timing-function:var(--ease-out)] ${rowBg}`}
                        >
                          <td
                            className="py-2.5 pl-3 pr-2 font-mono text-[11.5px] whitespace-nowrap text-[var(--text-muted)] first:rounded-l-lg"
                            title={new Date(log.created_at).toLocaleString()}
                          >
                            {formatClockTime(log.created_at)}
                          </td>

                          <td className="py-2.5 px-3">
                            <div className="flex flex-wrap items-center gap-1">
                              <span
                                className="inline-flex items-center gap-1 rounded-full px-2 py-0.5 font-mono text-[11px] font-semibold"
                                style={{
                                  backgroundColor: st.bg,
                                  color: st.fg,
                                }}
                              >
                                {ok ? (
                                  <CheckCircle2 className="h-2.5 w-2.5" aria-hidden="true" />
                                ) : (
                                  <AlertTriangle className="h-2.5 w-2.5" aria-hidden="true" />
                                )}
                                {log.status_code}
                              </span>
                              {attempts > 1 && (
                                <span
                                  className="inline-flex items-center gap-0.5 rounded-full bg-[var(--warning-soft)] px-1.5 py-0.5 font-mono text-[10px] font-medium text-[var(--warning)]"
                                  title={`${attempts} upstream attempts (failover)`}
                                >
                                  <Repeat className="h-2.5 w-2.5" aria-hidden="true" />
                                  &times;{attempts}
                                </span>
                              )}
                            </div>
                            {!ok && cleanErr && (
                              <div
                                className="mt-0.5 max-w-[125px] truncate text-[10.5px] text-[var(--danger)]"
                                title={log.error_detail || cleanErr}
                              >
                                {cleanErr}
                              </div>
                            )}
                          </td>

                          <td className="py-2.5 px-3">
                            <div className="flex min-w-0 items-center gap-2.5">
                              <ProviderIcon
                                src={getProviderLogo(log.provider_id)}
                                name={providerDisplayName(log.provider_id)}
                                size={20}
                              />
                              <div className="min-w-0">
                                <div className="flex items-center gap-1.5">
                                  <span
                                    className="max-w-[230px] truncate font-mono font-medium text-[var(--text-primary)]"
                                    title={log.model}
                                  >
                                    {log.model}
                                  </span>
                                  {legMeta.reasoningLevel && (
                                    <span className="shrink-0 rounded bg-[var(--accent-soft)] px-1.5 py-0.2 font-mono text-[10px] font-medium text-[var(--accent)]">
                                      {legMeta.reasoningLevel}
                                    </span>
                                  )}
                                </div>
                                <div
                                  className="max-w-[300px] truncate text-[11px] text-[var(--text-muted)]"
                                  title={secondaryRoute}
                                >
                                  {secondaryRoute}
                                </div>
                              </div>
                            </div>
                          </td>

                          <td
                            className="py-2.5 px-3 text-right font-mono whitespace-nowrap"
                            title={`Uncached In: ${log.prompt_tokens} · Cached Read: ${log.cached_tokens} · Output: ${log.completion_tokens}`}
                          >
                            <div className="inline-flex items-center justify-end gap-1.5 text-[11.5px]">
                              <span className="text-[var(--token-in)]">
                                &uarr;{formatCompactNumber(log.prompt_tokens)}
                              </span>
                              <span className="text-[var(--token-out)]">
                                &darr;{formatCompactNumber(log.completion_tokens)}
                              </span>
                            </div>
                            {log.cached_tokens > 0 && (
                              <div className="text-[10.5px] text-[var(--token-cache)]">
                                {formatCompactNumber(log.cached_tokens)} cached
                              </div>
                            )}
                          </td>

                          <td className="py-2.5 px-3 text-right font-mono font-semibold whitespace-nowrap text-[var(--speed)]">
                            {formatTps(log.tokens_per_sec)}
                          </td>

                          <td className="py-2.5 px-3 text-right font-mono whitespace-nowrap">
                            <div className="text-[var(--text-primary)]">
                              {formatMs(log.latency_ms)}
                            </div>
                            {log.ttft_ms !== null && log.ttft_ms > 0 && (
                              <div className="text-[10.5px] text-[var(--text-muted)]">
                                TTFT {formatMs(log.ttft_ms)}
                              </div>
                            )}
                          </td>

                          <td className="py-2.5 pl-2 pr-3 text-right last:rounded-r-lg">
                            <button
                              type="button"
                              onClick={(e) => {
                                e.stopPropagation();
                                copyWithFeedback(
                                  rowCopyId,
                                  JSON.stringify(buildDiagnosticReport(log), null, 2),
                                  `Copied log #${log.id} diagnostic JSON`,
                                );
                              }}
                              className="inline-flex items-center justify-center rounded-md p-1.5 text-[var(--text-muted)] transition-colors hover:bg-[var(--bg-elevated)] hover:text-[var(--text-primary)]"
                              title={`Copy log #${log.id} diagnostic JSON`}
                              aria-label={`Copy log #${log.id} JSON`}
                            >
                              {copiedKey === rowCopyId ? (
                                <Check className="h-3.5 w-3.5 text-[var(--success)]" />
                              ) : (
                                <Copy className="h-3.5 w-3.5" />
                              )}
                            </button>
                          </td>
                        </tr>
                      );
                    },
                  )}
                </tbody>
              </table>
            </div>
          )}
        </section>

        {/* Docked Split-Pane Inspector on Desktop (xl+) */}
        {selected && isDesktopXl && (
          <aside
            aria-label={`Request #${selected.id} inspector`}
            className="tr-surface-card sticky top-4 flex max-h-[calc(100vh-7rem)] flex-col overflow-hidden rounded-2xl"
          >
            <header className="flex shrink-0 items-start justify-between gap-2 px-4 pt-4 pb-3">
              <div className="min-w-0">
                <h2 className="text-sm font-semibold text-[var(--text-primary)]">
                  Request #{selected.id}
                </h2>
                <p className="mt-0.5 truncate font-mono text-[11px] text-[var(--text-muted)]">
                  {selected.request_id}
                </p>
              </div>
              <div className="flex shrink-0 items-center gap-1">
                <button
                  type="button"
                  disabled={selectedIndex <= 0}
                  onClick={() => stepSelected(-1)}
                  title="Previous request (ArrowUp)"
                  aria-label="Previous request"
                  className="rounded-md p-1.5 text-[var(--text-muted)] transition-colors hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] disabled:opacity-35"
                >
                  <ChevronUp className="h-4 w-4" />
                </button>
                <button
                  type="button"
                  disabled={selectedIndex === -1 || selectedIndex >= sortedRows.length - 1}
                  onClick={() => stepSelected(1)}
                  title="Next request (ArrowDown)"
                  aria-label="Next request"
                  className="rounded-md p-1.5 text-[var(--text-muted)] transition-colors hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] disabled:opacity-35"
                >
                  <ChevronDown className="h-4 w-4" />
                </button>
                <button
                  type="button"
                  onClick={() => setSelected(null)}
                  title="Close inspector (Esc)"
                  aria-label="Close inspector"
                  className="rounded-md p-1.5 text-[var(--text-muted)] transition-colors hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                >
                  <X className="h-4 w-4" />
                </button>
              </div>
            </header>

            <div className="smooth-scroll min-h-0 flex-1 overflow-y-auto px-4 pb-4">
              <LogDiagnosticContent log={selected} onNotify={onNotify} />
            </div>
          </aside>
        )}
      </div>

      {/* Responsive Slide-Over Inspector on Smaller Screens (< xl) */}
      <SlideOverDrawer
        open={!!selected && !isDesktopXl}
        title={selected ? `Request #${selected.id}` : ""}
        subtitle={selected?.request_id}
        onClose={() => setSelected(null)}
      >
        {selected && <LogDiagnosticContent log={selected} onNotify={onNotify} />}
      </SlideOverDrawer>
        </>
      )}
      </SwitchPanel>
    </div>
  );
});

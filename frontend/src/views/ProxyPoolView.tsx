import { memo, useCallback, useDeferredValue, useEffect, useMemo, useRef, useState } from "react";
import { useLiveClock } from "../hooks/useLiveClock";
import {
  Activity,
  AlertTriangle,
  Check,
  CheckSquare,
  Clock,
  Eye,
  EyeOff,
  Hash,
  LayoutGrid,
  List,
  MoreVertical,
  Pencil,
  Plus,
  RefreshCw,
  Search,
  SlidersHorizontal,
  Square,
  Trash2,
  Upload,
  X,
  Zap,
} from "lucide-react";
import { TableSkeleton } from "../components/Skeleton";
import {
  Button,
  Card,
  EmptyState,
  INPUT_CLASS,
  Modal,
  SegmentedControl,
  StatusPill,
  SwitchPanel,
} from "../components/UiPrimitives";
import type {
  CreateProxyPayload,
  ProxiesListResponse,
  ProxyWithQuota,
  UpdateProxyPayload,
} from "../types";
import { api } from "../api";
import { formatTimeAgo, maskProxyUrl } from "../utils/format";

function buildProxyPageSignature(res: ProxiesListResponse): string {
  const s = res.summary;
  const rowsSig = res.proxies
    .map(
      (p) =>
        `${p.id}:${p.name}:${p.proxy_type}:${p.alive ? 1 : 0}:${p.latency_ms ?? ""}:${p.enabled ? 1 : 0}:${p.ip ?? ""}:${p.egress_ip ?? ""}:${p.quota_status ?? ""}:${p.cooldown_until ?? ""}:${p.requests_in_window}:${p.tokens_in_window}:${p.total_requests}`,
    )
    .join("|");
  return `${res.total}|${res.offset}|${res.test_interval_sec}|${res.test_url ?? ""}|${res.last_auto_test_at ?? ""}|${s.total}:${s.healthy}:${s.timeout}:${s.cooling}:${s.avg_delay_ms ?? ""}|${rowsSig}`;
}

type ProxyFilter = "all" | "healthy" | "timeout";

const DEFAULT_PROXY_TEST_URL = "https://www.gstatic.com/generate_204";

const PROXY_TEST_URL_PRESETS: Array<{ label: string; url: string }> = [
  { label: "Google 204", url: "https://www.gstatic.com/generate_204" },
  { label: "Cloudflare 204", url: "https://cp.cloudflare.com/generate_204" },
  { label: "OpenAI", url: "https://api.openai.com/v1/models" },
  { label: "Anthropic", url: "https://api.anthropic.com/v1/messages" },
  { label: "OpenCode", url: "https://opencode.ai/zen/v1/models" },
];

function formatTestUrlHost(raw?: string | null): string {
  const clean = (raw || DEFAULT_PROXY_TEST_URL).trim();
  try {
    const u = new URL(clean);
    return u.host + (u.pathname !== "/" ? u.pathname : "");
  } catch {
    return clean;
  }
}

function parseNodeIndex(name: string): number | null {
  const m = name.trim().match(/^node\s*[-_#]?\s*(\d+)$/i);
  if (!m) return null;
  const n = Number(m[1]);
  return Number.isFinite(n) ? n : null;
}

function formatProxyTypeLabel(rawType: string): string {
  const clean = (rawType || "socks5").trim().toLowerCase();
  return clean === "shadowsocks" ? "SS" : clean.toUpperCase();
}

function formatProxyCardType(rawType: string, isDirect?: boolean): string {
  if (isDirect) return "Direct";
  const clean = (rawType || "socks5").trim().toLowerCase();
  switch (clean) {
    case "socks5":
      return "Socks5";
    case "socks4":
      return "Socks4";
    case "http":
      return "Http";
    case "https":
      return "Https";
    case "ss":
    case "shadowsocks":
      return "SS";
    default:
      return clean.charAt(0).toUpperCase() + clean.slice(1);
  }
}

function LatencyCell({
  alive,
  latencyMs,
}: {
  alive: boolean;
  latencyMs: number | null;
}) {
  if (!alive) {
    return (
      <StatusPill tone="danger" dot>
        Timeout
      </StatusPill>
    );
  }
  if (latencyMs === null || latencyMs <= 0) {
    return <span className="font-mono text-xs text-[var(--text-muted)]">Pending…</span>;
  }

  let colorClass = "text-[var(--success)]";
  if (latencyMs >= 450) {
    colorClass = "text-[var(--danger)]";
  } else if (latencyMs >= 180) {
    colorClass = "text-[var(--warning)]";
  }

  return (
    <span className={`font-mono text-xs font-semibold tabular-nums ${colorClass}`}>
      {latencyMs}ms
    </span>
  );
}

const AutoTestCountdown = memo(function AutoTestCountdown({
  lastAutoTestAt,
  testIntervalSec,
}: {
  lastAutoTestAt: number | null;
  testIntervalSec: number;
}) {
  const nowMs = useLiveClock(1000, lastAutoTestAt !== null && testIntervalSec > 0);
  const nextAutoTestInSec =
    lastAutoTestAt !== null
      ? Math.max(0, Math.ceil((lastAutoTestAt + testIntervalSec * 1000 - nowMs) / 1000))
      : null;
  return <>{nextAutoTestInSec !== null ? ` (${nextAutoTestInSec}s)` : ""}</>;
});

export const ProxyPoolView = memo(function ProxyPoolView({
  testIntervalSec: testIntervalSecProp,
  lastAutoTestAt: lastAutoTestAtProp,
  loading,
  nowMs: nowMsProp,
  testingAll,
  onCreateProxy,
  onUpdateProxy,
  onImportProxies,
  onDeleteProxy,
  onBatchDeleteProxies,
  onNormalizeProxyNames,
  onTestAll,
  onTestOne,
  onUpdateTestInterval,
  onUpdateTestConfig,
  onOpenProviders,
}: {
  testIntervalSec: number;
  lastAutoTestAt: number | null;
  loading: boolean;
  nowMs?: number;
  testingAll: boolean;
  onCreateProxy: (payload: CreateProxyPayload) => Promise<void>;
  onUpdateProxy: (id: string, payload: UpdateProxyPayload) => Promise<void>;
  onImportProxies: (urlsText: string) => Promise<void>;
  onDeleteProxy: (id: string, name: string) => Promise<void>;
  onBatchDeleteProxies: (ids: string[]) => Promise<void>;
  onNormalizeProxyNames?: () => Promise<void>;
  onTestAll: () => Promise<void>;
  onTestOne: (id: string) => Promise<void>;
  onUpdateTestInterval: (seconds: number) => Promise<void>;
  onUpdateTestConfig?: (payload: {
    test_interval_sec?: number;
    test_url?: string;
  }) => Promise<{ test_interval_sec: number; test_url?: string; last_auto_test_at: number | null }>;
  onOpenProviders: () => void;
}) {
  const internalNowMs = useLiveClock(15_000, nowMsProp === undefined);
  const nowMs = nowMsProp ?? internalNowMs;

  const [addOpen, setAddOpen] = useState(false);
  const [importOpen, setImportOpen] = useState(false);
  const [editingProxy, setEditingProxy] = useState<ProxyWithQuota | null>(null);
  const [revealUrls, setRevealUrls] = useState(false);
  const [testingId, setTestingId] = useState<string | null>(null);
  const [testError, setTestError] = useState<string | null>(null);
  const [search, setSearch] = useState("");
  const deferredSearch = useDeferredValue(search);
  const [filter, setFilter] = useState<ProxyFilter>("all");
  const [viewMode, setViewMode] = useState<"list" | "card">(() => {
    try {
      const saved = localStorage.getItem("tesie_proxies_view");
      if (saved === "card") return "card";
    } catch {
      // ignore
    }
    return "list";
  });
  const [moreMenuOpen, setMoreMenuOpen] = useState(false);
  const [testSettingsOpen, setTestSettingsOpen] = useState(false);
  const moreMenuRef = useRef<HTMLDivElement | null>(null);
  const PAGE_SIZE = 100;
  const [page, setPage] = useState(0);

  // The pool table is paged server-side: with a 12k-node pool the full
  // quota-joined list was a multi-megabyte poll, which is what timed out.
  const [pageData, setPageData] = useState<ProxiesListResponse | null>(null);
  const [pageError, setPageError] = useState<string | null>(null);
  const [rowsLoading, setRowsLoading] = useState(true);
  const [reloadToken, setReloadToken] = useState(0);
  const lastPageSigRef = useRef("");
  const reloadRows = useCallback(() => setReloadToken((n) => n + 1), []);

  useEffect(() => {
    let cancelled = false;
    lastPageSigRef.current = "";
    const load = async (silent: boolean) => {
      if (!silent) setRowsLoading(true);
      try {
        const res = await api.getProxiesWithMeta({
          limit: PAGE_SIZE,
          offset: page * PAGE_SIZE,
          q: deferredSearch.trim() || undefined,
          status: filter,
        });
        if (!cancelled) {
          const nextSig = buildProxyPageSignature(res);
          if (!silent || nextSig !== lastPageSigRef.current) {
            lastPageSigRef.current = nextSig;
            setPageData(res);
          }
          setPageError(null);
        }
      } catch (err) {
        if (!cancelled) {
          setPageError(err instanceof Error ? err.message : "Failed to load proxies");
        }
      } finally {
        if (!cancelled) setRowsLoading(false);
      }
    };
    void load(false);
    const id = window.setInterval(() => {
      if (!document.hidden) void load(true);
    }, 5000);
    return () => {
      cancelled = true;
      window.clearInterval(id);
    };
  }, [page, deferredSearch, filter, reloadToken]);

  const pageProxies = pageData?.proxies ?? [];
  const summary = pageData?.summary;
  const totalFiltered = pageData?.total ?? 0;
  // The polled page response carries the live test cadence, so the view does
  // not need the full pool list just to render the countdown.
  const testIntervalSec = pageData?.test_interval_sec ?? testIntervalSecProp;
  const serverTestUrl = pageData?.test_url || DEFAULT_PROXY_TEST_URL;
  const lastAutoTestAt = pageData?.last_auto_test_at ?? lastAutoTestAtProp;

  // Multi-select batch deletion state
  const [selectedIds, setSelectedIds] = useState<Set<string>>(new Set());
  const [batchDeleting, setBatchDeleting] = useState(false);
  const [normalizing, setNormalizing] = useState(false);

  // Configurable TesieCore auto-test interval (default 15s) & test URL
  const [intervalInput, setIntervalInput] = useState(String(testIntervalSec || 15));
  const [testUrlInput, setTestUrlInput] = useState(serverTestUrl);
  const [testSettingsError, setTestSettingsError] = useState<string | null>(null);
  const [savingInterval, setSavingInterval] = useState(false);

  useEffect(() => {
    if (!testSettingsOpen) {
      setIntervalInput(String(testIntervalSec || 15));
    }
  }, [testIntervalSec, testSettingsOpen]);

  useEffect(() => {
    if (!testSettingsOpen) {
      setTestUrlInput(serverTestUrl);
    }
  }, [serverTestUrl, testSettingsOpen]);

  useEffect(() => {
    if (!moreMenuOpen) return;
    const handlePointerDown = (e: MouseEvent) => {
      if (moreMenuRef.current && !moreMenuRef.current.contains(e.target as Node)) {
        setMoreMenuOpen(false);
      }
    };
    const handleKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setMoreMenuOpen(false);
    };
    window.addEventListener("mousedown", handlePointerDown);
    window.addEventListener("keydown", handleKey);
    return () => {
      window.removeEventListener("mousedown", handlePointerDown);
      window.removeEventListener("keydown", handleKey);
    };
  }, [moreMenuOpen]);

  function handleChangeViewMode(next: "list" | "card") {
    setViewMode(next);
    try {
      localStorage.setItem("tesie_proxies_view", next);
    } catch {
      // ignore
    }
  }

  // Selection is page-scoped: only the rows the user can actually see are kept.
  useEffect(() => {
    const validIds = new Set(pageProxies.filter((p) => !p.is_direct).map((p) => p.id));
    setSelectedIds((prev) => {
      const next = new Set<string>();
      for (const id of prev) {
        if (validIds.has(id)) next.add(id);
      }
      return next.size === prev.size ? prev : next;
    });
  }, [pageProxies]);

  const nextDefaultNodeName = useMemo(
    () => `NODE - ${pageData?.next_node_index ?? 1}`,
    [pageData?.next_node_index],
  );

  // Add proxy modal form (structured fields + raw URL/JSON option)
  const [addInputMode, setAddInputMode] = useState<"fields" | "url" | "json">("fields");
  const [addName, setAddName] = useState("");
  const [addType, setAddType] = useState("socks5");
  const [addHost, setAddHost] = useState("");
  const [addPort, setAddPort] = useState("1080");
  const [addUsername, setAddUsername] = useState("");
  const [addPassword, setAddPassword] = useState("");
  const [showAddPassword, setShowAddPassword] = useState(false);
  const [proxyUrl, setProxyUrl] = useState("");
  const [rawJson, setRawJson] = useState("");
  const [submitting, setSubmitting] = useState(false);

  // Edit proxy modal form
  const [editName, setEditName] = useState("");
  const [editType, setEditType] = useState("socks5");
  const [editHost, setEditHost] = useState("");
  const [editPort, setEditPort] = useState("");
  const [editUsername, setEditUsername] = useState("");
  const [editPassword, setEditPassword] = useState("");
  const [showEditPassword, setShowEditPassword] = useState(false);
  const [savingEdit, setSavingEdit] = useState(false);

  // Bulk import form
  const [bulkText, setBulkText] = useState("");

  // Whole-pool aggregates come from the server, so the header stays correct
  // even though only one page of rows is loaded.
  const healthyCount = summary?.healthy ?? 0;
  const timeoutCount = summary?.timeout ?? 0;
  const distinctIps = summary?.distinct_ips ?? 0;
  const avgDelay = summary?.avg_delay_ms ?? null;

  const pageCount = Math.max(1, Math.ceil(totalFiltered / PAGE_SIZE));
  const currentPage = Math.min(page, pageCount - 1);
  const visible = pageProxies;

  // Any filter/search change can shrink the result set under the current page.
  useEffect(() => {
    setPage(0);
  }, [deferredSearch, filter]);
  const allVisibleSelected = useMemo(
    () => visible.length > 0 && visible.every((p) => selectedIds.has(p.id)),
    [selectedIds, visible],
  );

  if ((loading || rowsLoading) && pageProxies.length === 0) {
    return <TableSkeleton rows={8} />;
  }

  function openAddModal() {
    setAddName(nextDefaultNodeName);
    setAddType("socks5");
    setAddHost("");
    setAddPort("1080");
    setAddUsername("");
    setAddPassword("");
    setShowAddPassword(false);
    setProxyUrl("");
    setRawJson("");
    setAddInputMode("fields");
    setAddOpen(true);
  }

  function openEditModal(p: ProxyWithQuota) {
    setEditingProxy(p);
    setEditName(p.name);
    setEditType(
      ["socks5", "socks4", "http", "https", "ss"].includes(p.proxy_type.toLowerCase())
        ? p.proxy_type.toLowerCase()
        : "socks5",
    );
    setEditHost(p.host || p.ip || "");
    setEditPort(p.port ? String(p.port) : "1080");
    setEditUsername(p.username || "");
    setEditPassword(p.password || "");
    setShowEditPassword(false);
  }

  async function handleAddSubmit(e: React.FormEvent) {
    e.preventDefault();
    setSubmitting(true);
    try {
      const cleanName = addName.trim() || nextDefaultNodeName;
      if (addInputMode === "fields") {
        await onCreateProxy({
          name: cleanName,
          proxy_type: addType,
          host: addHost.trim(),
          port: Number(addPort) || 1080,
          username: addUsername.trim() || undefined,
          password: addPassword || undefined,
          enabled: true,
        });
      } else if (addInputMode === "url") {
        await onCreateProxy({
          name: cleanName,
          proxy_url: proxyUrl.trim(),
          enabled: true,
        });
      } else {
        await onCreateProxy({
          name: cleanName,
          raw_outbound_json: rawJson.trim(),
          enabled: true,
        });
      }
      setAddOpen(false);
      reloadRows();
    } finally {
      setSubmitting(false);
    }
  }

  async function handleEditSubmit(e: React.FormEvent) {
    e.preventDefault();
    if (!editingProxy) return;
    setSavingEdit(true);
    try {
      await onUpdateProxy(editingProxy.id, {
        name: editName.trim() || editingProxy.name,
        proxy_type: editType,
        host: editHost.trim(),
        port: Number(editPort) || 1080,
        username: editUsername.trim() ? editUsername.trim() : null,
        password: editPassword ? editPassword : null,
      });
      setEditingProxy(null);
      reloadRows();
    } finally {
      setSavingEdit(false);
    }
  }

  async function handleImportSubmit(e: React.FormEvent) {
    e.preventDefault();
    if (!bulkText.trim()) return;
    setSubmitting(true);
    try {
      await onImportProxies(bulkText);
      setBulkText("");
      setImportOpen(false);
      reloadRows();
    } finally {
      setSubmitting(false);
    }
  }

  async function handleTestSingle(id: string) {
    setTestingId(id);
    setTestError(null);
    try {
      await onTestOne(id);
      reloadRows();
    } catch (err) {
      setTestError(err instanceof Error ? err.message : "Proxy delay test failed");
    } finally {
      setTestingId(null);
    }
  }

  function openTestSettingsModal() {
    setIntervalInput(String(testIntervalSec || 15));
    setTestUrlInput(serverTestUrl);
    setTestSettingsError(null);
    setMoreMenuOpen(false);
    setTestSettingsOpen(true);
  }

  async function savePoolTestSettings(runTestAfter = false) {
    const parsedInterval = Number(intervalInput);
    const clampedInterval = Number.isFinite(parsedInterval)
      ? Math.max(5, Math.min(3600, Math.round(parsedInterval)))
      : testIntervalSec || 15;
    const cleanUrl = testUrlInput.trim() || DEFAULT_PROXY_TEST_URL;

    if (!/^https?:\/\/[^/\s]+/i.test(cleanUrl)) {
      setTestSettingsError("Proxy test URL must start with http:// or https:// and include a host.");
      return;
    }

    setTestSettingsError(null);
    setIntervalInput(String(clampedInterval));
    setTestUrlInput(cleanUrl);
    setSavingInterval(true);
    try {
      if (onUpdateTestConfig) {
        const updated = await onUpdateTestConfig({
          test_interval_sec: clampedInterval,
          test_url: cleanUrl,
        });
        setPageData((prev) =>
          prev
            ? {
                ...prev,
                test_interval_sec: updated.test_interval_sec,
                test_url: updated.test_url ?? cleanUrl,
                last_auto_test_at: updated.last_auto_test_at ?? prev.last_auto_test_at,
              }
            : prev,
        );
      } else {
        await onUpdateTestInterval(clampedInterval);
      }
      reloadRows();
      setTestSettingsOpen(false);
      if (runTestAfter) {
        void onTestAll();
      }
    } catch (err) {
      setTestSettingsError(err instanceof Error ? err.message : "Failed to save test settings");
    } finally {
      setSavingInterval(false);
    }
  }

  function toggleRow(id: string) {
    setSelectedIds((prev) => {
      const next = new Set(prev);
      if (next.has(id)) {
        next.delete(id);
      } else {
        next.add(id);
      }
      return next;
    });
  }

  function toggleSelectVisible() {
    setSelectedIds((prev) => {
      const next = new Set(prev);
      if (allVisibleSelected) {
        for (const p of visible) next.delete(p.id);
      } else {
        for (const p of visible) next.add(p.id);
      }
      return next;
    });
  }

  function selectAllFiltered() {
    setSelectedIds((prev) => {
      const next = new Set(prev);
      for (const p of visible) next.add(p.id);
      return next;
    });
  }

  async function handleBatchDelete() {
    const ids = Array.from(selectedIds);
    if (ids.length === 0) return;
    if (
      !window.confirm(
        `Delete ${ids.length} selected prox${ids.length === 1 ? "y" : "ies"} from the global pool?`,
      )
    ) {
      return;
    }
    setBatchDeleting(true);
    try {
      await onBatchDeleteProxies(ids);
      setSelectedIds(new Set());
      reloadRows();
    } finally {
      setBatchDeleting(false);
    }
  }

  async function handleNormalizeNames() {
    if (!onNormalizeProxyNames) return;
    setNormalizing(true);
    try {
      await onNormalizeProxyNames();
      reloadRows();
    } finally {
      setNormalizing(false);
    }
  }

  return (
    <div className="space-y-4">
      {pageError && (
        <div className="flex items-start justify-between gap-3 rounded-xl border border-[color-mix(in_srgb,var(--danger)_40%,transparent)] bg-[var(--danger-soft)] px-4 py-3 text-xs text-[var(--danger)]">
          <div className="flex min-w-0 items-start gap-2">
            <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" />
            <div className="min-w-0">
              <div className="font-semibold">Failed to load proxy pool</div>
              <div className="mt-0.5 break-words">{pageError}</div>
            </div>
          </div>
          <button
            type="button"
            onClick={reloadRows}
            className="rounded p-1 hover:bg-[var(--bg-surface)]/40"
            aria-label="Retry"
          >
            <RefreshCw className="h-3.5 w-3.5" />
          </button>
        </div>
      )}
      {testError && (
        <div className="flex items-start justify-between gap-3 rounded-xl border border-[color-mix(in_srgb,var(--danger)_40%,transparent)] bg-[var(--danger-soft)] px-4 py-3 text-xs text-[var(--danger)]">
          <div className="flex min-w-0 items-start gap-2">
            <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" />
            <div className="min-w-0">
              <div className="font-semibold">Proxy Delay Test Error</div>
              <div className="mt-0.5 break-words">{testError}</div>
            </div>
          </div>
          <button
            type="button"
            onClick={() => setTestError(null)}
            className="rounded p-1 hover:bg-[var(--bg-surface)]/40"
            aria-label="Dismiss error"
          >
            <X className="h-3.5 w-3.5" />
          </button>
        </div>
      )}

      {/* Separate Backgroundless Pool Header & Icon-Only Expressive Pill Controls */}
      <div className="flex flex-wrap items-center justify-between gap-3 px-0.5 py-0.5">
        <div className="flex flex-wrap items-center gap-2 text-xs text-[var(--text-muted)] tabular-nums">
          <span className="text-sm font-semibold text-[var(--text-primary)]">
            TesieCore Pool
          </span>
          <span>&middot;</span>
          <span>
            <span className="font-mono font-semibold text-[var(--success)]">
              {healthyCount}
            </span>{" "}
            healthy
          </span>
          {timeoutCount > 0 && (
            <>
              <span>&middot;</span>
              <span>
                <span className="font-mono font-semibold text-[var(--danger)]">
                  {timeoutCount}
                </span>{" "}
                timeout
              </span>
            </>
          )}
          <span>&middot;</span>
          <span className="font-mono">{distinctIps} IPs</span>
          {avgDelay !== null && (
            <>
              <span>&middot;</span>
              <span className="font-mono">{avgDelay}ms avg</span>
            </>
          )}
          <span>&middot;</span>
          <button
            type="button"
            onClick={onOpenProviders}
            className="font-medium text-[var(--text-secondary)] hover:text-[var(--accent)] hover:underline"
          >
            Provider routing
          </button>
        </div>

        <div className="flex flex-wrap items-center gap-2">
          {/* Joined icon-only pill capsule (daily actions only) */}
          <div className="inline-flex h-10 items-center gap-0.5 rounded-full bg-[var(--bg-surface)] px-1.5 shadow-[var(--card-shadow)]">
            <button
              type="button"
              disabled={testingAll || (summary?.total ?? 0) === 0}
              onClick={() => void onTestAll()}
              aria-label="Test all proxies"
              title={testingAll ? "Testing all proxies…" : `Test all proxies (${formatTestUrlHost(serverTestUrl)})`}
              className="flex h-8 w-8 items-center justify-center rounded-full text-[var(--text-primary)]/90 transition-colors hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] active:scale-[0.94] disabled:opacity-40"
            >
              {testingAll ? (
                <RefreshCw className="h-4 w-4 animate-spin text-[var(--accent)]" />
              ) : (
                <Zap className="h-4 w-4" />
              )}
            </button>

            <button
              type="button"
              onClick={() => setImportOpen(true)}
              aria-label="Import proxies"
              title="Batch import proxy URLs"
              className="flex h-8 w-8 items-center justify-center rounded-full text-[var(--text-primary)]/90 transition-colors hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] active:scale-[0.94]"
            >
              <Upload className="h-4 w-4" />
            </button>

            <button
              type="button"
              onClick={openAddModal}
              aria-label="Add proxy"
              title="Add proxy node"
              className="flex h-8 w-8 items-center justify-center rounded-full text-[var(--text-primary)]/90 transition-colors hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] active:scale-[0.94]"
            >
              <Plus className="h-4 w-4" />
            </button>
          </div>

          {/* Circular 3-dot menu for settings & secondary tools */}
          <div ref={moreMenuRef} className="relative">
            <button
              type="button"
              onClick={() => setMoreMenuOpen((open) => !open)}
              aria-expanded={moreMenuOpen}
              aria-label="Pool settings and actions"
              title="Pool settings and actions"
              className="flex h-10 w-10 items-center justify-center rounded-full bg-[var(--bg-surface)] text-[var(--text-primary)]/90 shadow-[var(--card-shadow)] transition-colors hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] active:scale-[0.94]"
            >
              <MoreVertical className="h-4 w-4" />
            </button>

            {moreMenuOpen && (
              <div className="absolute right-0 z-30 mt-2 w-64 rounded-2xl bg-[var(--bg-surface)] p-1.5 shadow-[var(--shadow-float)] ring-1 ring-[var(--border-subtle)]/80">
                <button
                  type="button"
                  onClick={openTestSettingsModal}
                  className="flex w-full items-start gap-2.5 rounded-xl px-3 py-2 text-left transition-colors hover:bg-[var(--bg-hover)]"
                >
                  <SlidersHorizontal className="mt-0.5 h-3.5 w-3.5 shrink-0 text-[var(--accent)]" />
                  <div className="min-w-0 flex-1">
                    <div className="text-xs font-medium text-[var(--text-primary)]">
                      Pool test settings…
                    </div>
                    <div className="mt-0.5 truncate font-mono text-[10.5px] text-[var(--text-muted)]">
                      {testIntervalSec}s &middot; {formatTestUrlHost(serverTestUrl)}
                    </div>
                  </div>
                </button>

                <div className="my-1 h-px bg-[var(--border-subtle)]/60" />

                {onNormalizeProxyNames && (summary?.total ?? 0) > 0 && (
                  <button
                    type="button"
                    disabled={normalizing}
                    onClick={() => {
                      setMoreMenuOpen(false);
                      void handleNormalizeNames();
                    }}
                    className="flex w-full items-center gap-2.5 rounded-xl px-3 py-2 text-left text-xs font-medium text-[var(--text-secondary)] transition-colors hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] disabled:opacity-45"
                  >
                    <Hash className="h-3.5 w-3.5" />
                    <span>{normalizing ? "Re-numbering…" : "Re-number nodes (NODE - 1…)"}</span>
                  </button>
                )}

                <button
                  type="button"
                  onClick={() => {
                    setRevealUrls((r) => !r);
                    setMoreMenuOpen(false);
                  }}
                  className="flex w-full items-center gap-2.5 rounded-xl px-3 py-2 text-left text-xs font-medium text-[var(--text-secondary)] transition-colors hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                >
                  {revealUrls ? <EyeOff className="h-3.5 w-3.5" /> : <Eye className="h-3.5 w-3.5" />}
                  <span>{revealUrls ? "Hide URLs" : "Show URLs"}</span>
                </button>
                <button
                  type="button"
                  onClick={() => {
                    handleChangeViewMode(viewMode === "list" ? "card" : "list");
                    setMoreMenuOpen(false);
                  }}
                  className="flex w-full items-center gap-2.5 rounded-xl px-3 py-2 text-left text-xs font-medium text-[var(--text-secondary)] transition-colors hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                >
                  {viewMode === "list" ? (
                    <LayoutGrid className="h-3.5 w-3.5" />
                  ) : (
                    <List className="h-3.5 w-3.5" />
                  )}
                  <span>{viewMode === "list" ? "Switch to Card view" : "Switch to List view"}</span>
                </button>
                {visible.length > 0 && (
                  <button
                    type="button"
                    onClick={() => {
                      toggleSelectVisible();
                      setMoreMenuOpen(false);
                    }}
                    className="flex w-full items-center gap-2.5 rounded-xl px-3 py-2 text-left text-xs font-medium text-[var(--text-secondary)] transition-colors hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                  >
                    <CheckSquare className="h-3.5 w-3.5" />
                    <span>
                      {allVisibleSelected
                        ? "Clear page selection"
                        : `Select page (${visible.length})`}
                    </span>
                  </button>
                )}
                <button
                  type="button"
                  onClick={() => {
                    setMoreMenuOpen(false);
                    onOpenProviders();
                  }}
                  className="flex w-full items-center gap-2.5 rounded-xl px-3 py-2 text-left text-xs font-medium text-[var(--text-secondary)] transition-colors hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                >
                  <Activity className="h-3.5 w-3.5" />
                  <span>Provider routing</span>
                </button>
              </div>
            )}
          </div>
        </div>
      </div>

      {/* Main Proxy Pool List / Cards Surface */}
      <Card noPadding className="overflow-hidden">
        {/* Sub-Toolbar: Search, Filter, Details & Card/List Toggle */}
        <div className="mx-4 mt-4 mb-2.5 flex flex-wrap items-center justify-between gap-2.5 rounded-xl bg-[var(--bg-elevated)]/65 px-3 py-2">
          <div className="relative w-64 sm:w-80">
            <Search className="pointer-events-none absolute top-2 left-2.5 h-3.5 w-3.5 text-[var(--text-muted)]" />
            <input
              type="text"
              placeholder="Search NODE - 1, IP, port, or type…"
              value={search}
              onChange={(e) => {
                setSearch(e.target.value);
                setPage(0);
              }}
              className={`${INPUT_CLASS} py-1 pl-8`}
            />
          </div>

          <div className="flex flex-wrap items-center gap-2">
            <SegmentedControl<ProxyFilter>
              surface="surface"
              size="xs"
              ariaLabel="Proxy health filter"
              value={filter}
              onChange={(next) => {
                setFilter(next);
                setPage(0);
              }}
              options={[
                { value: "all", label: `All (${summary?.total ?? 0})` },
                { value: "healthy", label: `Healthy (${healthyCount})` },
                { value: "timeout", label: `Timeout (${timeoutCount})` },
              ]}
            />

            <button
              type="button"
              onClick={() => setRevealUrls((r) => !r)}
              title={revealUrls ? "Hide credentials & URLs" : "Show endpoint URLs"}
              className="inline-flex items-center gap-1.5 rounded-full bg-[var(--bg-surface)] px-3 py-1 text-xs font-medium text-[var(--text-secondary)] transition-colors hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            >
              {revealUrls ? (
                <>
                  <EyeOff className="h-3.5 w-3.5" />
                  Hide URLs
                </>
              ) : (
                <>
                  <Eye className="h-3.5 w-3.5" />
                  Show URLs
                </>
              )}
            </button>

            <SegmentedControl<"list" | "card">
              surface="surface"
              size="xs"
              ariaLabel="Proxy pool view layout"
              value={viewMode}
              onChange={handleChangeViewMode}
              options={[
                {
                  value: "list",
                  label: "List",
                  icon: <List className="h-3.5 w-3.5" />,
                  title: "List view (Compact table rows)",
                },
                {
                  value: "card",
                  label: "Cards",
                  icon: <LayoutGrid className="h-3.5 w-3.5" />,
                  title: "Card view (Compact node cards)",
                },
              ]}
            />
          </div>
        </div>

        {/* Contextual Batch Selection Action Strip */}
        {selectedIds.size > 0 && (
          <div className="mx-4 mb-2.5 flex flex-wrap items-center justify-between gap-3 rounded-xl bg-[var(--accent-soft)]/35 px-4 py-2">
            <div className="flex flex-wrap items-center gap-2.5 text-xs">
              <StatusPill tone="accent" dot>
                {selectedIds.size} selected
              </StatusPill>
              {selectedIds.size < visible.length && (
                <button
                  type="button"
                  onClick={selectAllFiltered}
                  className="inline-flex items-center gap-1 font-medium text-[var(--accent)] hover:underline"
                >
                  <CheckSquare className="h-3.5 w-3.5" />
                  Select all {visible.length} on this page
                </button>
              )}
              <button
                type="button"
                onClick={() => setSelectedIds(new Set())}
                className="inline-flex items-center gap-1 text-[var(--text-muted)] hover:text-[var(--text-primary)]"
              >
                <Square className="h-3.5 w-3.5" />
                Clear selection
              </button>
            </div>

            <Button
              variant="danger"
              size="sm"
              disabled={batchDeleting}
              onClick={() => void handleBatchDelete()}
            >
              <Trash2 className="h-3.5 w-3.5" />
              {batchDeleting ? "Deleting…" : `Delete selected (${selectedIds.size})`}
            </Button>
          </div>
        )}

        <SwitchPanel transitionKey={`${filter}-${viewMode}`}>
        {visible.length === 0 ? (
          <div className="p-6">
            <EmptyState
              title="No matching proxies"
              description="Add a proxy node or batch-import URLs — Tesie names them NODE - 1, NODE - 2… automatically."
              action={
                <Button variant="primary" size="sm" onClick={openAddModal}>
                  <Plus className="h-3.5 w-3.5" />
                  Add proxy
                </Button>
              }
            />
          </div>
        ) : (
          <div className="px-4 pb-4">
            {viewMode === "list" ? (
              <div className="overflow-x-auto">
                <table className="w-full text-left text-xs">
                  <thead>
                    <tr className="rounded-lg bg-[var(--bg-elevated)]/90 text-[11px] font-medium text-[var(--text-muted)]">
                      <th className="w-9 py-2.5 pl-3 pr-1 first:rounded-l-lg">
                        <input
                          type="checkbox"
                          checked={allVisibleSelected}
                          onChange={toggleSelectVisible}
                          aria-label="Select visible proxies"
                          className="h-3.5 w-3.5 rounded accent-[var(--accent)]"
                        />
                      </th>
                      <th className="py-2.5 px-2">Name</th>
                      <th className="py-2.5 px-3">Type</th>
                      <th className="py-2.5 px-3">Endpoint / Egress IP</th>
                      <th className="py-2.5 px-3 text-right">Latency</th>
                      <th className="py-2.5 pl-3 pr-3 text-right last:rounded-r-lg">Actions</th>
                    </tr>
                  </thead>
                  <tbody className="tabular-nums">
                    {visible.map((p, idx) => {
                      const typeLabel = formatProxyTypeLabel(p.proxy_type);
                      const isTesting = testingId === p.id;
                      const checked = selectedIds.has(p.id);
                      const hostPort = p.host
                        ? `${p.host}${p.port ? `:${p.port}` : ""}`
                        : p.ip || "—";

                      return (
                        <tr
                          key={p.id}
                          className={`cv-row group tr-row-interactive ${
                            checked
                              ? "bg-[var(--accent-soft)]/30"
                              : `hover:bg-[var(--bg-hover)]/70 ${idx % 2 === 1 ? "bg-[var(--bg-elevated)]/45" : ""}`
                          }`}
                        >
                          <td className="py-2.5 pl-3 pr-1 first:rounded-l-lg">
                            <input
                              type="checkbox"
                              checked={checked}
                              onChange={() => toggleRow(p.id)}
                              aria-label={`Select ${p.name}`}
                              className="h-3.5 w-3.5 rounded accent-[var(--accent)]"
                            />
                          </td>

                          <td className="py-2.5 px-2">
                            <div className="flex items-center gap-2.5">
                              <span
                                className={`h-1.5 w-1.5 shrink-0 rounded-full ${
                                  p.alive ? "bg-[var(--success)]" : "bg-[var(--danger)]"
                                }`}
                                title={
                                  p.alive
                                    ? "Healthy in TesieCore"
                                    : "Failed TesieCore check — bypassed until healthy"
                                }
                              />
                              <div className="min-w-0">
                                <div className="flex items-center gap-1.5">
                                  <span className="font-mono font-semibold text-[var(--text-primary)]">
                                    {p.name}
                                  </span>
                                  {p.username && (
                                    <span className="font-mono text-[10px] text-[var(--text-muted)]">
                                      · auth
                                    </span>
                                  )}
                                </div>
                                {revealUrls && (
                                  <div className="mt-0.5 max-w-md truncate font-mono text-[11px] text-[var(--text-muted)]">
                                    {maskProxyUrl(p.proxy_url)}
                                  </div>
                                )}
                              </div>
                            </div>
                          </td>

                          <td className="py-2.5 px-3 font-mono text-[11px] whitespace-nowrap text-[var(--text-secondary)]">
                            {typeLabel}
                          </td>

                          <td className="py-2.5 px-3 font-mono whitespace-nowrap">
                            <div className="text-[var(--text-primary)]">{hostPort}</div>
                            {p.egress_ip && p.egress_ip !== p.host && (
                              <div className="text-[10px] text-[var(--text-muted)]">
                                Exit {p.egress_ip}
                              </div>
                            )}
                          </td>

                          <td className="py-2.5 px-3 text-right whitespace-nowrap">
                            <div>
                              <LatencyCell alive={p.alive} latencyMs={p.latency_ms} />
                            </div>
                            {p.last_probed_at && (
                              <div className="text-[10px] text-[var(--text-muted)]">
                                {formatTimeAgo(p.last_probed_at, nowMs)}
                              </div>
                            )}
                          </td>

                          <td className="py-2.5 pl-3 pr-3 text-right whitespace-nowrap last:rounded-r-lg">
                            <div className="inline-flex items-center gap-0.5">
                              <button
                                type="button"
                                disabled={isTesting}
                                onClick={() => void handleTestSingle(p.id)}
                                className="inline-flex items-center gap-1 rounded-md px-2 py-1 text-[11px] font-medium text-[var(--text-secondary)] transition-colors hover:bg-[var(--bg-elevated)] hover:text-[var(--text-primary)] disabled:opacity-50"
                                title="Run TesieCore latency test on this proxy"
                              >
                                <Activity
                                  className={`h-3 w-3 ${isTesting ? "animate-pulse text-[var(--accent)]" : ""}`}
                                />
                                Test
                              </button>
                              <button
                                type="button"
                                onClick={() => openEditModal(p)}
                                className="inline-flex items-center gap-1 rounded-md px-2 py-1 text-[11px] font-medium text-[var(--text-secondary)] transition-colors hover:bg-[var(--bg-elevated)] hover:text-[var(--text-primary)]"
                                title="Edit proxy name, IP, port, type & credentials"
                              >
                                <Pencil className="h-3 w-3" />
                                Edit
                              </button>
                              <button
                                type="button"
                                onClick={() => void onDeleteProxy(p.id, p.name)}
                                className="rounded-md p-1.5 text-[var(--text-muted)] transition-colors hover:bg-[var(--danger-soft)] hover:text-[var(--danger)]"
                                title="Delete proxy from pool"
                                aria-label={`Delete ${p.name}`}
                              >
                                <Trash2 className="h-3.5 w-3.5" />
                              </button>
                            </div>
                          </td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              </div>
            ) : (
              <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2 md:grid-cols-3 lg:grid-cols-4 xl:grid-cols-5 2xl:grid-cols-6">
                {visible.map((p) => {
                  const typeLabel = formatProxyCardType(p.proxy_type, p.is_direct);
                  const isTesting = testingId === p.id;
                  const checked = selectedIds.has(p.id);
                  const hostPort = p.host
                    ? `${p.host}${p.port ? `:${p.port}` : ""}`
                    : p.ip || "—";

                  const latencyText = !p.alive
                    ? "Failed"
                    : p.latency_ms !== null && p.latency_ms > 0
                      ? `${p.latency_ms} ms`
                      : "Pending";
                  const latencyColor = !p.alive
                    ? "text-[var(--danger)]"
                    : p.latency_ms === null || p.latency_ms <= 0
                      ? "text-[var(--text-muted)]"
                      : p.latency_ms >= 450
                        ? "text-[var(--danger)]"
                        : p.latency_ms >= 180
                          ? "text-[var(--warning)]"
                          : "text-[var(--success)]";

                  return (
                    <div
                      key={p.id}
                      title={`${p.name} · ${hostPort}${p.egress_ip ? ` · Exit ${p.egress_ip}` : ""}`}
                      className={`cv-row group relative flex flex-col justify-between gap-3 rounded-xl px-3.5 py-3 transition-colors duration-150 ${
                        checked
                          ? "bg-[var(--accent-soft)]/30 ring-1 ring-[var(--accent)]/60"
                          : "bg-[var(--bg-elevated)]/75 hover:bg-[var(--bg-hover)]/85"
                      }`}
                    >
                      <div className="flex items-start justify-between gap-2">
                        <button
                          type="button"
                          onClick={() => toggleRow(p.id)}
                          aria-label={`Select ${p.name}`}
                          className="flex min-w-0 flex-1 items-center gap-2 text-left focus:outline-none"
                        >
                          <span className="truncate text-[13px] font-medium text-[var(--text-primary)]">
                            {p.name}
                          </span>
                        </button>

                        <div className="flex shrink-0 items-center gap-0.5">
                          <div className="hidden items-center gap-0.5 group-hover:flex group-focus-within:flex">
                            <button
                              type="button"
                              disabled={isTesting}
                              onClick={() => void handleTestSingle(p.id)}
                              className="rounded-full p-1 text-[var(--text-muted)] transition-colors hover:bg-[var(--bg-surface)] hover:text-[var(--text-primary)] disabled:opacity-50"
                              title="Test proxy latency"
                              aria-label={`Test ${p.name}`}
                            >
                              <Zap
                                className={`h-3 w-3 ${isTesting ? "animate-pulse text-[var(--accent)]" : ""}`}
                              />
                            </button>
                            <button
                              type="button"
                              onClick={() => openEditModal(p)}
                              className="rounded-full p-1 text-[var(--text-muted)] transition-colors hover:bg-[var(--bg-surface)] hover:text-[var(--text-primary)]"
                              title="Edit proxy"
                              aria-label={`Edit ${p.name}`}
                            >
                              <Pencil className="h-3 w-3" />
                            </button>
                            <button
                              type="button"
                              onClick={() => void onDeleteProxy(p.id, p.name)}
                              className="rounded-full p-1 text-[var(--text-muted)] transition-colors hover:bg-[var(--danger-soft)] hover:text-[var(--danger)]"
                              title="Delete proxy"
                              aria-label={`Delete ${p.name}`}
                            >
                              <Trash2 className="h-3 w-3" />
                            </button>
                          </div>

                          <button
                            type="button"
                            onClick={() => toggleRow(p.id)}
                            aria-label={`Toggle select ${p.name}`}
                            className={`flex h-4.5 w-4.5 items-center justify-center rounded-full transition-opacity ${
                              checked
                                ? "bg-[var(--text-secondary)] text-[var(--bg-canvas)] opacity-100"
                                : "opacity-0 group-hover:opacity-70 hover:!opacity-100 bg-[var(--bg-surface)] text-[var(--text-muted)]"
                            }`}
                          >
                            <Check className="h-3 w-3" />
                          </button>
                        </div>
                      </div>

                      {revealUrls && (
                        <div className="-mt-1 truncate font-mono text-[10.5px] text-[var(--text-muted)]">
                          {p.proxy_url ? maskProxyUrl(p.proxy_url) : hostPort}
                        </div>
                      )}

                      <div className="flex items-center justify-between gap-2 text-xs tabular-nums">
                        <span className="truncate text-[11.5px] text-[var(--text-muted)]">
                          {typeLabel}
                        </span>
                        <span className={`font-mono text-[11.5px] font-medium ${latencyColor}`}>
                          {latencyText}
                        </span>
                      </div>
                    </div>
                  );
                })}
              </div>
            )}

            {pageCount > 1 && (
              <div className="mt-3 flex items-center justify-between gap-3 pt-2 text-center">
                <span className="text-[11px] text-[var(--text-muted)]">
                  {currentPage * PAGE_SIZE + 1}–
                  {Math.min((currentPage + 1) * PAGE_SIZE, totalFiltered)} of{" "}
                  {totalFiltered}
                </span>
                <div className="flex items-center gap-2">
                  <Button
                    variant="secondary"
                    size="sm"
                    disabled={currentPage === 0}
                    onClick={() => setPage(currentPage - 1)}
                  >
                    Previous
                  </Button>
                  <Button
                    variant="secondary"
                    size="sm"
                    disabled={currentPage >= pageCount - 1}
                    onClick={() => setPage(currentPage + 1)}
                  >
                    Next
                  </Button>
                </div>
              </div>
            )}
          </div>
        )}
        </SwitchPanel>
      </Card>

      {/* Add Proxy Modal */}
      <Modal
        open={addOpen}
        onClose={() => setAddOpen(false)}
        title="Add Proxy Node"
        subtitle="Add a SOCKS4, SOCKS5, HTTP, HTTPS, or Shadowsocks node to the TesieCore global pool"
      >
        <form onSubmit={handleAddSubmit} className="space-y-4">
          <div className="inline-flex rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)] p-0.5 text-xs">
            {(
              [
                { id: "fields", label: "Host & Port" },
                { id: "url", label: "Proxy URL" },
                { id: "json", label: "Outbound JSON" },
              ] as const
            ).map((tab) => (
              <button
                key={tab.id}
                type="button"
                onClick={() => setAddInputMode(tab.id)}
                className={`rounded-md px-3 py-1 font-medium transition-colors ${
                  addInputMode === tab.id
                    ? "bg-[var(--bg-surface)] text-[var(--text-primary)] shadow-xs"
                    : "text-[var(--text-muted)] hover:text-[var(--text-primary)]"
                }`}
              >
                {tab.label}
              </button>
            ))}
          </div>

          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
            <div>
              <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
                Node name
              </label>
              <input
                type="text"
                placeholder={nextDefaultNodeName}
                value={addName}
                onChange={(e) => setAddName(e.target.value)}
                className={`${INPUT_CLASS} font-mono`}
              />
            </div>

            {addInputMode === "fields" && (
              <div>
                <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
                  Protocol type
                </label>
                <select
                  value={addType}
                  onChange={(e) => setAddType(e.target.value)}
                  className={`${INPUT_CLASS} font-mono`}
                >
                  <option value="socks5">SOCKS5</option>
                  <option value="socks4">SOCKS4</option>
                  <option value="http">HTTP</option>
                  <option value="https">HTTPS</option>
                  <option value="ss">Shadowsocks (SS)</option>
                </select>
              </div>
            )}
          </div>

          {addInputMode === "fields" ? (
            <>
              <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
                <div className="sm:col-span-2">
                  <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
                    IP address or hostname
                  </label>
                  <input
                    required
                    type="text"
                    placeholder="198.51.100.12"
                    value={addHost}
                    onChange={(e) => setAddHost(e.target.value)}
                    className={`${INPUT_CLASS} font-mono`}
                  />
                </div>
                <div>
                  <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
                    Port
                  </label>
                  <input
                    required
                    type="number"
                    min={1}
                    max={65535}
                    placeholder="1080"
                    value={addPort}
                    onChange={(e) => setAddPort(e.target.value)}
                    className={`${INPUT_CLASS} font-mono`}
                  />
                </div>
              </div>

              <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                <div>
                  <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
                    {addType === "ss" ? "Cipher (optional)" : "Username (optional)"}
                  </label>
                  <input
                    type="text"
                    placeholder={addType === "ss" ? "aes-256-gcm" : "Leave blank if none"}
                    value={addUsername}
                    onChange={(e) => setAddUsername(e.target.value)}
                    className={`${INPUT_CLASS} font-mono`}
                  />
                </div>
                <div>
                  <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
                    Password (optional)
                  </label>
                  <div className="relative">
                    <input
                      type={showAddPassword ? "text" : "password"}
                      placeholder="Leave blank if none"
                      value={addPassword}
                      onChange={(e) => setAddPassword(e.target.value)}
                      className={`${INPUT_CLASS} pr-9 font-mono`}
                    />
                    <button
                      type="button"
                      onClick={() => setShowAddPassword((s) => !s)}
                      className="absolute top-2 right-2 text-[var(--text-muted)] hover:text-[var(--text-primary)]"
                      aria-label="Toggle password visibility"
                    >
                      {showAddPassword ? (
                        <EyeOff className="h-4 w-4" />
                      ) : (
                        <Eye className="h-4 w-4" />
                      )}
                    </button>
                  </div>
                </div>
              </div>
            </>
          ) : addInputMode === "url" ? (
            <div>
              <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
                Proxy URL
              </label>
              <input
                required
                type="text"
                placeholder="socks5://user:pass@198.51.100.12:1080"
                value={proxyUrl}
                onChange={(e) => setProxyUrl(e.target.value)}
                className={`${INPUT_CLASS} font-mono`}
              />
            </div>
          ) : (
            <div>
              <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
                TesieCore outbound JSON
              </label>
              <textarea
                required
                rows={4}
                placeholder='{"type":"socks5","server":"198.51.100.12","port":1080}'
                value={rawJson}
                onChange={(e) => setRawJson(e.target.value)}
                className={`${INPUT_CLASS} font-mono text-xs`}
              />
            </div>
          )}

          <div className="flex justify-end gap-2 pt-2">
            <Button type="button" variant="secondary" onClick={() => setAddOpen(false)}>
              Cancel
            </Button>
            <Button type="submit" variant="primary" disabled={submitting}>
              {submitting ? "Adding…" : "Add to pool"}
            </Button>
          </div>
        </form>
      </Modal>

      {/* Edit Proxy Modal */}
      <Modal
        open={editingProxy !== null}
        onClose={() => setEditingProxy(null)}
        title={`Edit ${editingProxy?.name ?? "Proxy"}`}
        subtitle="Update proxy name, protocol type, IP/hostname, port, or credentials"
      >
        <form onSubmit={handleEditSubmit} className="space-y-4">
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
            <div>
              <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
                Node name
              </label>
              <input
                required
                type="text"
                value={editName}
                onChange={(e) => setEditName(e.target.value)}
                className={`${INPUT_CLASS} font-mono`}
              />
            </div>
            <div>
              <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
                Protocol type
              </label>
              <select
                value={editType}
                onChange={(e) => setEditType(e.target.value)}
                className={`${INPUT_CLASS} font-mono`}
              >
                <option value="socks5">SOCKS5</option>
                <option value="socks4">SOCKS4</option>
                <option value="http">HTTP</option>
                <option value="https">HTTPS</option>
                <option value="ss">Shadowsocks (SS)</option>
              </select>
            </div>
          </div>

          <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
            <div className="sm:col-span-2">
              <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
                IP address or hostname
              </label>
              <input
                required
                type="text"
                value={editHost}
                onChange={(e) => setEditHost(e.target.value)}
                className={`${INPUT_CLASS} font-mono`}
              />
            </div>
            <div>
              <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
                Port
              </label>
              <input
                required
                type="number"
                min={1}
                max={65535}
                value={editPort}
                onChange={(e) => setEditPort(e.target.value)}
                className={`${INPUT_CLASS} font-mono`}
              />
            </div>
          </div>

          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
            <div>
              <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
                {editType === "ss" ? "Cipher (optional)" : "Username (optional)"}
              </label>
              <input
                type="text"
                placeholder="None"
                value={editUsername}
                onChange={(e) => setEditUsername(e.target.value)}
                className={`${INPUT_CLASS} font-mono`}
              />
            </div>
            <div>
              <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
                Password (optional)
              </label>
              <div className="relative">
                <input
                  type={showEditPassword ? "text" : "password"}
                  placeholder="None"
                  value={editPassword}
                  onChange={(e) => setEditPassword(e.target.value)}
                  className={`${INPUT_CLASS} pr-9 font-mono`}
                />
                <button
                  type="button"
                  onClick={() => setShowEditPassword((s) => !s)}
                  className="absolute top-2 right-2 text-[var(--text-muted)] hover:text-[var(--text-primary)]"
                  aria-label="Toggle password visibility"
                >
                  {showEditPassword ? (
                    <EyeOff className="h-4 w-4" />
                  ) : (
                    <Eye className="h-4 w-4" />
                  )}
                </button>
              </div>
            </div>
          </div>

          <div className="flex justify-end gap-2 pt-2">
            <Button type="button" variant="secondary" onClick={() => setEditingProxy(null)}>
              Cancel
            </Button>
            <Button type="submit" variant="primary" disabled={savingEdit}>
              {savingEdit ? "Saving…" : "Save changes"}
            </Button>
          </div>
        </form>
      </Modal>

      {/* Batch Import Modal */}
      <Modal
        open={importOpen}
        onClose={() => setImportOpen(false)}
        title="Batch Import Proxies"
        subtitle={`Paste one proxy URL per line — nodes will be named sequentially starting at ${nextDefaultNodeName}`}
      >
        <form onSubmit={handleImportSubmit} className="space-y-4">
          <textarea
            required
            rows={8}
            placeholder={
              "socks4://103.17.37.196:33801\nsocks5://user:pass@203.0.113.10:1080\nhttp://user:pass@203.0.113.11:8080"
            }
            value={bulkText}
            onChange={(e) => setBulkText(e.target.value)}
            className={`${INPUT_CLASS} font-mono text-xs`}
          />
          <p className="text-[11px] text-[var(--text-muted)]">
            Every imported proxy is automatically named{" "}
            <span className="font-mono font-semibold text-[var(--text-secondary)]">
              {nextDefaultNodeName}, NODE - {(parseNodeIndex(nextDefaultNodeName) ?? 1) + 1}…
            </span>{" "}
            so pool names remain clean and consistent.
          </p>
          <div className="flex justify-end gap-2 pt-1">
            <Button type="button" variant="secondary" onClick={() => setImportOpen(false)}>
              Cancel
            </Button>
            <Button type="submit" variant="primary" disabled={submitting}>
              {submitting ? "Importing…" : "Import proxies"}
            </Button>
          </div>
        </form>
      </Modal>

      {/* Pool Test Settings Modal (Auto-Test Interval + Target Probe URL) */}
      <Modal
        open={testSettingsOpen}
        onClose={() => setTestSettingsOpen(false)}
        title="Pool Test Settings"
        subtitle="Configure how often TesieCore auto-tests proxies and which URL latency probes hit"
      >
        <form
          onSubmit={(e) => {
            e.preventDefault();
            void savePoolTestSettings(false);
          }}
          className="space-y-4"
        >
          {testSettingsError && (
            <div className="rounded-xl bg-[var(--danger-soft)] px-3.5 py-2 text-xs text-[var(--danger)]">
              {testSettingsError}
            </div>
          )}

          <div>
            <div className="mb-1 flex items-center justify-between gap-2">
              <label
                htmlFor="pool-test-interval-input"
                className="flex items-center gap-1.5 text-xs font-medium text-[var(--text-secondary)]"
              >
                <Clock className="h-3.5 w-3.5 text-[var(--text-muted)]" />
                Auto-test interval (seconds)
              </label>
              <span className="font-mono text-[11px] text-[var(--text-muted)] tabular-nums">
                Next run
                <AutoTestCountdown
                  lastAutoTestAt={lastAutoTestAt}
                  testIntervalSec={testIntervalSec}
                />
              </span>
            </div>
            <div className="flex flex-wrap items-center gap-2">
              <input
                id="pool-test-interval-input"
                type="number"
                min={5}
                max={3600}
                required
                value={intervalInput}
                onChange={(e) => setIntervalInput(e.target.value)}
                className={`${INPUT_CLASS} w-28 font-mono tabular-nums`}
              />
              <div className="flex flex-wrap gap-1.5">
                {[15, 30, 60, 120, 300].map((sec) => {
                  const active = Number(intervalInput) === sec;
                  return (
                    <button
                      key={sec}
                      type="button"
                      onClick={() => setIntervalInput(String(sec))}
                      className={`rounded-full px-2.5 py-1 font-mono text-[11px] font-medium transition-colors ${
                        active
                          ? "bg-[var(--text-primary)] text-[var(--bg-canvas)]"
                          : "bg-[var(--bg-elevated)] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                      }`}
                    >
                      {sec}s
                    </button>
                  );
                })}
              </div>
            </div>
            <p className="mt-1 text-[11px] text-[var(--text-muted)]">
              Range: 5 to 3600 seconds between automatic TesieCore delay sweeps.
            </p>
          </div>

          <div>
            <label
              htmlFor="pool-test-url-input"
              className="mb-1 block text-xs font-medium text-[var(--text-secondary)]"
            >
              Proxy test URL
            </label>
            <input
              id="pool-test-url-input"
              type="text"
              inputMode="url"
              spellCheck={false}
              placeholder={DEFAULT_PROXY_TEST_URL}
              value={testUrlInput}
              onChange={(e) => setTestUrlInput(e.target.value)}
              className={`${INPUT_CLASS} font-mono text-xs`}
            />
            <div className="mt-2 flex flex-wrap gap-1.5">
              {PROXY_TEST_URL_PRESETS.map((preset) => {
                const active = testUrlInput.trim() === preset.url;
                return (
                  <button
                    key={preset.url}
                    type="button"
                    onClick={() => setTestUrlInput(preset.url)}
                    className={`rounded-full px-2.5 py-1 text-[11px] font-medium transition-colors ${
                      active
                        ? "bg-[var(--accent)] text-[var(--accent-fg)]"
                        : "bg-[var(--bg-elevated)] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                    }`}
                  >
                    {preset.label}
                  </button>
                );
              })}
            </div>
            <p className="mt-1.5 text-[11px] text-[var(--text-muted)]">
              TesieCore sends HTTP/HTTPS delay checks to this URL through each proxy to measure
              latency and mark nodes healthy or timed out.
            </p>
          </div>

          <div className="flex flex-wrap justify-end gap-2 pt-1">
            <Button
              type="button"
              variant="secondary"
              disabled={savingInterval}
              onClick={() => setTestSettingsOpen(false)}
            >
              Cancel
            </Button>
            <Button type="submit" variant="secondary" disabled={savingInterval}>
              {savingInterval ? "Saving…" : "Save"}
            </Button>
            <Button
              type="button"
              variant="primary"
              disabled={savingInterval || testingAll}
              onClick={() => void savePoolTestSettings(true)}
            >
              <Zap className="h-3.5 w-3.5" />
              Save &amp; Test All
            </Button>
          </div>
        </form>
      </Modal>
    </div>
  );
});

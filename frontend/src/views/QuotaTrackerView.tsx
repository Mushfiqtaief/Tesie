import { memo, useDeferredValue, useEffect, useMemo, useRef, useState } from "react";
import { useLiveClock } from "../hooks/useLiveClock";
import {
  AlertCircle,
  Check,
  ChevronDown,
  ChevronUp,
  Copy,
  Download,
  Globe,
  LayoutGrid,
  List,
  Loader2,
  Plus,
  RefreshCw,
  RotateCcw,
  Search,
  SlidersHorizontal,
  UserCheck,
} from "lucide-react";
import { ProviderIcon } from "../components/ProviderIcon";
import { ProbeSettingsBar } from "../components/ProbeSettingsBar";
import { QuotaPageSkeleton } from "../components/Skeleton";
import { ModelCapabilityBadges } from "../components/ModelCapabilityBadges";
import { AntigravityPoolsGauges } from "../components/AntigravityPoolsGauges";
import { CodexPoolsGauges } from "../components/CodexPoolsGauges";
import { FreebuffPoolsGauges } from "../components/FreebuffPoolsGauges";
import { FreecodePoolsGauges } from "../components/FreecodePoolsGauges";
import { getModelCapabilities, getModelChipClasses } from "../utils/modelCapabilities";
import {
  Button,
  EmptyState,
  INPUT_CLASS,
  LiveCountdown,
  MeterBar,
  Modal,
  SegmentedControl,
  SlideOverDrawer,
  SwitchPanel,
} from "../components/UiPrimitives";
import type {
  AntigravityAccountView,
  CodexAccountView,
  FreebuffAccountView,
  FreecodeAccountView,
  IpQuotaWithProxies,
  ProviderCatalogItem,
  ProviderQuotaSummary,
  ProxyBrief,
  QuotaProbeStatus,
  UpdateIpQuotaLimitsPayload,
  UpdateProviderConfigPayload,
} from "../types";
import {
  formatCompactNumber,
  formatCooldownReason,
  formatCountdown,
  formatTimeAgo,
  getProviderLogo,
  proxyExportUrl,
  proxyModeLabel,
  routingStrategyLabel,
} from "../utils/format";

type IpPoolFilter = "all" | "active" | "cooling";
type AgAccountFilter = "all" | "cooling" | "ready" | "disabled";
type CodexAccountFilter = "all" | "cooling" | "ready" | "disabled";
type QuotaViewMode = "table" | "list";
type ExportScope = "ready" | "working" | "all";

/** Everything the quota view needs to know about a per-IP provider. */
type IpPoolSpec = {
  id: string;
  name: string;
  description: string;
  unitLabel: string;
  /** Quota rows are namespaced per provider (`<id>:<ip>`) instead of shared with OpenCode. */
  scoped: boolean;
  /** Per-IP allowance copy shown on the command bar and quota cards. */
  windowLabel: string;
  /** Cooldown recovery verb: anonymous pools are reset outright, OpenCode IPs are re-verified. */
  resetAction: "reset" | "verify";
  resetHint: string;
};

const IP_POOL_SPECS: IpPoolSpec[] = [
  {
    id: "opencode",
    name: "OpenCode Free",
    description:
      "Passive-first per-IP quota tracking across the TesieCore global proxy pool with Round-Robin selection and verified cooldown recovery.",
    unitLabel: "Exit IP",
    scoped: false,
    windowLabel: "Window requests",
    resetAction: "verify",
    resetHint:
      "Tests cooling IPs against OpenCode and clears cooldown only when usage is available",
  },
  {
    id: "ovh",
    name: "OVHcloud",
    description:
      "Per-IP rate limit tracking across TesieCore proxy pool (2 requests / 60s sliding window per IP) with automatic cooldown and fast failover.",
    unitLabel: "Exit IP",
    scoped: true,
    windowLabel: "Window (2 req / 60s)",
    resetAction: "reset",
    resetHint: "Clears cooldown on all cooling OVH exit IPs",
  },
  {
    id: "kilocode",
    name: "KiloCode",
    description:
      "Per-IP rate limit tracking across the TesieCore proxy pool (200 requests / hour per IP) with automatic cooldown and fast failover.",
    unitLabel: "Exit IP",
    scoped: true,
    windowLabel: "Window (200 req / 1h)",
    resetAction: "reset",
    resetHint: "Clears cooldown on all cooling KiloCode exit IPs",
  },
];

const SCOPED_IP_POOL_IDS = IP_POOL_SPECS.filter((s) => s.scoped).map((s) => s.id);

function ipQuotasForProvider(
  ipQuotas: IpQuotaWithProxies[],
  providerId: string,
): IpQuotaWithProxies[] {
  if (SCOPED_IP_POOL_IDS.includes(providerId)) {
    return ipQuotas.filter(
      (q) => q.provider_id === providerId || q.ip_key.startsWith(`${providerId}:`),
    );
  }
  return ipQuotas.filter(
    (q) =>
      !SCOPED_IP_POOL_IDS.includes(q.provider_id) &&
      !SCOPED_IP_POOL_IDS.some((id) => q.ip_key.startsWith(`${id}:`)),
  );
}

const VIEW_MODE_STORAGE_KEY = "tesie_quota_view_mode";
const LEGACY_VIEW_MODE_STORAGE_KEY = "tesroute_quota_view_mode";

function readInitialViewMode(): QuotaViewMode {
  try {
    const saved =
      localStorage.getItem(VIEW_MODE_STORAGE_KEY) ||
      localStorage.getItem(LEGACY_VIEW_MODE_STORAGE_KEY);
    if (saved === "list") return "list";
    if (saved === "table" || saved === "cards") return "table";
  } catch {
    // ignore
  }
  return "table";
}

function isAgAccountBanned(acct: AntigravityAccountView): boolean {
  return (
    acct.status === "banned" ||
    (!!acct.last_error &&
      /violation of terms|disabled in this account|account_disabled_tos/i.test(
        acct.last_error,
      ))
  );
}

function isAgAccountCooling(acct: AntigravityAccountView, nowMs: number): boolean {
  if (!acct.enabled || isAgAccountBanned(acct)) return false;
  if (acct.status === "cooldown" && (!acct.cooldown_until || acct.cooldown_until > nowMs)) {
    return true;
  }
  if ((acct.model_cooldowns ?? []).some((mc) => mc.cooldown_until > nowMs)) {
    return true;
  }
  return (acct.quota?.models ?? []).some(
    (mq) => !!mq.failure_cooldown_until && mq.failure_cooldown_until > nowMs,
  );
}

function isCodexAccountCooling(acct: CodexAccountView, nowMs: number): boolean {
  if (!acct.enabled) return false;
  if (acct.status === "cooling") return true;
  if (acct.cooldown_until && acct.cooldown_until > nowMs) return true;
  if (acct.quota?.limit_reached) {
    const targetMs = acct.quota.primary_window?.reset_at
      ? acct.quota.primary_window.reset_at < 1e11
        ? acct.quota.primary_window.reset_at * 1000
        : acct.quota.primary_window.reset_at
      : null;
    if (targetMs && targetMs > nowMs) return true;
  }
  return false;
}

export const QuotaTrackerView = memo(function QuotaTrackerView({
  providers = [],
  providerQuotas,
  ipQuotas,
  proxies = [],
  antigravityAccounts,
  codexAccounts,
  freebuffAccounts,
  freecodeAccounts,
  initialProviderId,
  lastQuotaSyncAt,
  quotaProbeStatus,
  probingQuotas,
  loading,
  onNotify,
  onOpenProviderSettings,
  nowMs: nowMsProp,
  onRefreshQuotas,
  onProbeQuotasNow,
  onResetIpQuota,
  onResetAllCooling,
  onUpdateIpQuotaLimits,
  onUpdateProviderConfig,
  onRefreshAntigravityQuotas,
  onRefreshSingleAntigravityQuota,
  onRefreshCodexQuotas,
  onRefreshSingleCodexQuota,
  onRedeemCodexCredit,
  onRefreshFreebuffQuotas,
  onRefreshSingleFreebuffQuota,
  onRefreshFreecodeQuotas,
  onRefreshSingleFreecodeQuota,
  onUpdateAccountConnection,
}: {
  providers?: ProviderCatalogItem[];
  providerQuotas: ProviderQuotaSummary[];
  ipQuotas: IpQuotaWithProxies[];
  proxies?: ProxyBrief[];
  antigravityAccounts?: AntigravityAccountView[];
  codexAccounts?: CodexAccountView[];
  freebuffAccounts?: FreebuffAccountView[];
  freecodeAccounts?: FreecodeAccountView[];
  initialProviderId?: string;
  lastQuotaSyncAt: number;
  quotaProbeStatus?: QuotaProbeStatus | null;
  probingQuotas?: boolean;
  loading: boolean;
  onNotify?: (message: string, isError?: boolean) => void;
  onOpenProviderSettings: (providerId: string) => void;
  nowMs?: number;
  onRefreshQuotas: () => Promise<void>;
  onProbeQuotasNow?: () => Promise<void>;
  onResetIpQuota: (ipKey: string) => Promise<void>;
  onResetAllCooling?: () => Promise<void>;
  onUpdateIpQuotaLimits: (ipKey: string, payload: UpdateIpQuotaLimitsPayload) => Promise<void>;
  onUpdateProviderConfig?: (
    id: string,
    payload: UpdateProviderConfigPayload,
  ) => Promise<void>;
  onRefreshAntigravityQuotas?: () => Promise<void>;
  onRefreshSingleAntigravityQuota?: (id: string) => Promise<void>;
  onRefreshCodexQuotas?: () => Promise<void>;
  onRefreshSingleCodexQuota?: (id: string) => Promise<void>;
  onRedeemCodexCredit?: (id: string) => Promise<void>;
  onRefreshFreebuffQuotas?: () => Promise<void>;
  onRefreshSingleFreebuffQuota?: (id: string) => Promise<void>;
  onRefreshFreecodeQuotas?: () => Promise<void>;
  onRefreshSingleFreecodeQuota?: (id: string) => Promise<void>;
  onUpdateAccountConnection?: (
    id: string,
    payload: { name?: string; enabled?: boolean; reset_cooldown?: boolean },
  ) => Promise<void>;
}) {
  const [selectedProviderId, setSelectedProviderId] = useState<string>(
    initialProviderId || "opencode",
  );
  const [search, setSearch] = useState("");
  const deferredSearch = useDeferredValue(search);
  const [ipFilter, setIpFilter] = useState<IpPoolFilter>("all");
  const [agFilter, setAgFilter] = useState<AgAccountFilter>("all");
  const [codexFilter, setCodexFilter] = useState<CodexAccountFilter>("all");
  const [viewMode, setViewMode] = useState<QuotaViewMode>(() => readInitialViewMode());
  const [visibleBucketLimit, setVisibleBucketLimit] = useState(48);
  const [syncing, setSyncing] = useState(false);
  const [verifyingIpKey, setVerifyingIpKey] = useState<string | null>(null);
  const [verifyingAll, setVerifyingAll] = useState(false);
  const [refreshingAgAll, setRefreshingAgAll] = useState(false);
  const [refreshingAgOne, setRefreshingAgOne] = useState<string | null>(null);
  const [togglingAgId, setTogglingAgId] = useState<string | null>(null);
  const [refreshingCodexAll, setRefreshingCodexAll] = useState(false);
  const [refreshingCodexOne, setRefreshingCodexOne] = useState<string | null>(null);
  const [togglingCodexId, setTogglingCodexId] = useState<string | null>(null);
  const [refreshingFbAll, setRefreshingFbAll] = useState(false);
  const [refreshingFbOne, setRefreshingFbOne] = useState<string | null>(null);
  const [togglingFbId, setTogglingFbId] = useState<string | null>(null);
  const [refreshingFcAll, setRefreshingFcAll] = useState(false);
  const [refreshingFcOne, setRefreshingFcOne] = useState<string | null>(null);
  const [togglingFcId, setTogglingFcId] = useState<string | null>(null);
  const [expandedAccountIds, setExpandedAccountIds] = useState<Set<string>>(new Set());
  function toggleAccountExpanded(id: string) {
    setExpandedAccountIds((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }

  // Proxy export drawer
  const [exportOpen, setExportOpen] = useState(false);
  const [exportScope, setExportScope] = useState<ExportScope>("ready");
  const [exportCopied, setExportCopied] = useState(false);
  const exportTextareaRef = useRef<HTMLTextAreaElement>(null);

  // SlideOver limit editor for IP quota buckets
  const [editingIp, setEditingIp] = useState<IpQuotaWithProxies | null>(null);
  const [windowMinutes, setWindowMinutes] = useState("60");
  const [maxReqs, setMaxReqs] = useState("");
  const [maxTokens, setMaxTokens] = useState("");
  const [savingLimits, setSavingLimits] = useState(false);

  useEffect(() => {
    if (initialProviderId) {
      setSelectedProviderId(initialProviderId);
    }
  }, [initialProviderId]);

  useEffect(() => {
    setVisibleBucketLimit(48);
  }, [search, ipFilter, agFilter, selectedProviderId]);

  function handleChangeViewMode(next: QuotaViewMode) {
    setViewMode(next);
    try {
      localStorage.setItem(VIEW_MODE_STORAGE_KEY, next);
    } catch {
      // ignore
    }
  }

  const agAccounts = antigravityAccounts ?? [];
  const hasAntigravityAccounts = agAccounts.length > 0;
  const codexAccts = codexAccounts ?? [];
  const hasCodexAccounts = codexAccts.length > 0;
  const fbAccts = freebuffAccounts ?? [];
  const hasFreebuffAccounts = fbAccts.length > 0;
  const fcAccts = freecodeAccounts ?? [];
  const hasFreecodeAccounts = fcAccts.length > 0;

  const internalNowMs = useLiveClock(15_000, nowMsProp === undefined);
  const nowMs = nowMsProp ?? internalNowMs;

  useEffect(() => {
    if (!hasAntigravityAccounts && selectedProviderId === "antigravity") {
      setSelectedProviderId("opencode");
    }
    if (!hasCodexAccounts && selectedProviderId === "codex") {
      setSelectedProviderId("opencode");
    }
    if (!hasFreebuffAccounts && selectedProviderId === "freebuff") {
      setSelectedProviderId("opencode");
    }
    if (!hasFreecodeAccounts && selectedProviderId === "freecode") {
      setSelectedProviderId("opencode");
    }
  }, [hasAntigravityAccounts, hasCodexAccounts, hasFreebuffAccounts, hasFreecodeAccounts, selectedProviderId]);

  const qLower = deferredSearch.trim().toLowerCase();

  const {
    exportableProxies,
    unexportableCount,
    healthyProxies,
    readyProxies,
  } = useMemo(() => {
    const nonDirect = proxies.filter((p) => !p.is_direct);
    const exportable = nonDirect.filter((p) => !!proxyExportUrl(p));
    const healthy = exportable.filter((p) => p.enabled && p.alive);
    const coolingSet = new Set(
      ipQuotas.filter((q) => q.status === "cooldown").map((q) => q.ip_key),
    );
    const ready = exportable.filter(
      (p) => !coolingSet.has(p.ip_key) && p.enabled && p.alive,
    );
    return {
      exportableProxies: exportable,
      unexportableCount: nonDirect.length - exportable.length,
      healthyProxies: healthy,
      readyProxies: ready,
    };
  }, [proxies, ipQuotas]);

  const exportScopes = useMemo(
    () =>
      ({
        ready: { proxies: readyProxies, label: `Ready only (${readyProxies.length})` },
        working: { proxies: healthyProxies, label: `Working only (${healthyProxies.length})` },
        all: { proxies: exportableProxies, label: `Everything (${exportableProxies.length})` },
      }) as const,
    [exportableProxies, healthyProxies, readyProxies],
  );

  const exportLines = useMemo(
    () =>
      Array.from(
        new Set(
          exportScopes[exportScope]
            .proxies.map(proxyExportUrl)
            .filter((line): line is string => !!line),
        ),
      ),
    [exportScope, exportScopes],
  );

  const isAntigravity = hasAntigravityAccounts && selectedProviderId === "antigravity";
  const isCodex = hasCodexAccounts && selectedProviderId === "codex";
  const activeIpSpec = IP_POOL_SPECS.find((s) => s.id === selectedProviderId) ?? null;
  const isFreebuff = hasFreebuffAccounts && selectedProviderId === "freebuff";
  const isFreecode = hasFreecodeAccounts && selectedProviderId === "freecode";

  const currentProviderIpQuotas = useMemo(
    () => ipQuotasForProvider(ipQuotas, selectedProviderId),
    [ipQuotas, selectedProviderId],
  );

  const { realCoolingCount, realReadyCount } = useMemo(() => {
    let cooling = 0;
    for (const q of currentProviderIpQuotas) {
      if (q.status === "cooldown") cooling += 1;
    }
    return {
      realCoolingCount: cooling,
      realReadyCount: Math.max(0, currentProviderIpQuotas.length - cooling),
    };
  }, [currentProviderIpQuotas]);

  const filteredIpQuotas = useMemo(
    () =>
      currentProviderIpQuotas
        .filter((q) => {
          const isCooling = q.status === "cooldown";
          if (ipFilter === "active" && isCooling) return false;
          if (ipFilter === "cooling" && !isCooling) return false;
          if (!qLower) return true;
          return (
            q.ip_key.toLowerCase().includes(qLower) ||
            q.proxies.some((p) => p.toLowerCase().includes(qLower)) ||
            formatCooldownReason(q.last_error).toLowerCase().includes(qLower)
          );
        })
        .sort((a, b) => {
          const aCool = a.status === "cooldown" ? 1 : 0;
          const bCool = b.status === "cooldown" ? 1 : 0;
          if (aCool !== bCool) return bCool - aCool;
          const aUsed = a.last_used_at ?? 0;
          const bUsed = b.last_used_at ?? 0;
          if (aUsed !== bUsed) return bUsed - aUsed;
          return a.ip_key.localeCompare(b.ip_key);
        }),
    [currentProviderIpQuotas, ipFilter, qLower],
  );

  const visibleIpQuotas = useMemo(
    () => filteredIpQuotas.slice(0, visibleBucketLimit),
    [filteredIpQuotas, visibleBucketLimit],
  );

  const { agDisabledCount, agCoolingCount, agReadyCount, filteredAgAccounts } = useMemo(() => {
    let disabledCount = 0;
    let coolingCount = 0;
    for (const acct of agAccounts) {
      const disabled = !acct.enabled || isAgAccountBanned(acct);
      const cooling = isAgAccountCooling(acct, nowMs);
      if (disabled) disabledCount += 1;
      else if (cooling) coolingCount += 1;
    }
    const filtered = agAccounts.filter((acct) => {
      const disabled = !acct.enabled || isAgAccountBanned(acct);
      const cooling = isAgAccountCooling(acct, nowMs);
      if (agFilter === "cooling" && !cooling) return false;
      if (agFilter === "ready" && (disabled || cooling)) return false;
      if (agFilter === "disabled" && !disabled) return false;

      if (!qLower) return true;
      const matchAccount =
        acct.name.toLowerCase().includes(qLower) ||
        (acct.email || "").toLowerCase().includes(qLower) ||
        (acct.quota?.plan || "").toLowerCase().includes(qLower) ||
        (acct.partition?.primary_proxy?.name || "").toLowerCase().includes(qLower);
      const matchModel = (acct.quota?.models ?? []).some(
        (m) =>
          m.model.toLowerCase().includes(qLower) ||
          (m.display_name || "").toLowerCase().includes(qLower),
      );
      const matchPool = (acct.quota?.pools ?? []).some((p) =>
        p.group_name.toLowerCase().includes(qLower),
      );
      return matchAccount || matchModel || matchPool;
    });
    return {
      agDisabledCount: disabledCount,
      agCoolingCount: coolingCount,
      agReadyCount: Math.max(0, agAccounts.length - disabledCount - coolingCount),
      filteredAgAccounts: filtered,
    };
  }, [agAccounts, agFilter, nowMs, qLower]);

  const { codexDisabledCount, codexCoolingCount, codexReadyCount, filteredCodexAccounts } = useMemo(() => {
    let disabledCount = 0;
    let coolingCount = 0;
    for (const acct of codexAccts) {
      const disabled = !acct.enabled;
      const cooling = isCodexAccountCooling(acct, nowMs);
      if (disabled) disabledCount += 1;
      else if (cooling) coolingCount += 1;
    }
    const filtered = codexAccts
      .filter((acct) => {
        const disabled = !acct.enabled;
        const cooling = isCodexAccountCooling(acct, nowMs);
        if (codexFilter === "cooling" && !cooling) return false;
        if (codexFilter === "ready" && (disabled || cooling)) return false;
        if (codexFilter === "disabled" && !disabled) return false;

        if (!qLower) return true;
        const matchAccount =
          acct.name.toLowerCase().includes(qLower) ||
          (acct.email || "").toLowerCase().includes(qLower) ||
          (acct.plan_type || "").toLowerCase().includes(qLower);
        const matchModel = (acct.quota?.model_usage ?? []).some(
          (m) => m.model.toLowerCase().includes(qLower),
        );
        return matchAccount || matchModel;
      })
      .sort((a, b) => {
        const aCool = isCodexAccountCooling(a, nowMs) ? 1 : 0;
        const bCool = isCodexAccountCooling(b, nowMs) ? 1 : 0;
        if (aCool !== bCool) return bCool - aCool;
        const aDis = a.enabled ? 0 : 1;
        const bDis = b.enabled ? 0 : 1;
        if (aDis !== bDis) return aDis - bDis;
        return a.name.localeCompare(b.name);
      });
    return {
      codexDisabledCount: disabledCount,
      codexCoolingCount: coolingCount,
      codexReadyCount: Math.max(0, codexAccts.length - disabledCount - coolingCount),
      filteredCodexAccounts: filtered,
    };
  }, [codexAccts, codexFilter, nowMs, qLower]);

  if (loading && providerQuotas.length === 0 && ipQuotas.length === 0) {
    return <QuotaPageSkeleton />;
  }

  const ipSummaries = new Map<string, ProviderQuotaSummary>();
  for (const spec of IP_POOL_SPECS) {
    const quotas = ipQuotasForProvider(ipQuotas, spec.id);
    ipSummaries.set(
      spec.id,
      providerQuotas.find((p) => p.id === spec.id) ?? {
        id: spec.id,
        name: spec.name,
        description: spec.description,
        strategy: "ip_pool",
        unit_label: spec.unitLabel,
        active_count: quotas.filter((q) => q.status !== "cooldown").length,
        cooling_count: quotas.filter((q) => q.status === "cooldown").length,
      },
    );
  }

  const antigravitySummary: ProviderQuotaSummary =
    providerQuotas.find((p) => p.id === "antigravity") ?? {
      id: "antigravity",
      name: "Antigravity",
      description:
        "Per-Account & Per-Model Cloud Code quotas with disjoint Smart Proxy Partitioning and Sticky Fallback.",
      strategy: "account",
      unit_label: "Google Account",
      active_count: agAccounts.filter((a) => a.enabled && a.status === "ready").length,
      cooling_count: agAccounts.filter((a) => a.enabled && a.status === "cooldown").length,
    };

  const codexSummary: ProviderQuotaSummary =
    providerQuotas.find((p) => p.id === "codex") ?? {
      id: "codex",
      name: "OpenAI Codex",
      description:
        "5-Hour Session & 7-Day Rolling Quotas for ChatGPT Plus/Pro with automated credit redemption and model routing.",
      strategy: "account",
      unit_label: "Codex Account",
      active_count: codexAccts.filter((a) => a.enabled && !isCodexAccountCooling(a, nowMs)).length,
      cooling_count: codexAccts.filter((a) => a.enabled && isCodexAccountCooling(a, nowMs)).length,
    };

  const freebuffSummary: ProviderQuotaSummary = providerQuotas.find(
    (p) => p.id === "freebuff",
  ) ?? {
    id: "freebuff",
    name: "Freebuff",
    description:
      "Per-account 5-session daily free quota for freebuff.com Codebuff models with multi-account rotation.",
    strategy: "account",
    unit_label: "Freebuff Account",
    active_count: fbAccts.filter((a) => a.enabled && a.status === "ready").length,
    cooling_count: fbAccts.filter((a) => a.enabled && a.status === "cooling").length,
  };

  const freecodeSummary: ProviderQuotaSummary = providerQuotas.find(
    (p) => p.id === "freecode",
  ) ?? {
    id: "freecode",
    name: "FreeCode",
    description:
      "Per-account daily free allowance for the freecode.sh desktop upstream (OAuth device flow + DPoP, Anthropic Messages).",
    strategy: "account",
    unit_label: "FreeCode Account",
    active_count: fcAccts.filter((a) => a.enabled && a.status === "ready").length,
    cooling_count: fcAccts.filter((a) => a.enabled && a.status === "cooling").length,
  };

  const providerTabs: ProviderQuotaSummary[] = [
    ipSummaries.get("opencode")!,
    ...(hasAntigravityAccounts ? [antigravitySummary] : []),
    ...(hasCodexAccounts ? [codexSummary] : []),
    ...(hasFreebuffAccounts ? [freebuffSummary] : []),
    ...(hasFreecodeAccounts ? [freecodeSummary] : []),
    ...IP_POOL_SPECS.filter((s) => s.id !== "opencode").map((s) => ipSummaries.get(s.id)!),
  ];
  const summaryById = new Map(providerTabs.map((p) => [p.id, p]));
  const activeProvider =
    summaryById.get(selectedProviderId) ?? summaryById.get("opencode")!;
  const isAccountView = activeProvider.strategy === "account";
  const isIpReset = activeIpSpec?.resetAction === "reset";
  const ipWindowLabel = activeIpSpec?.windowLabel ?? "Window requests";
  const activeCatalogProvider = providers.find((p) => p.id === activeProvider.id);
  const activeProbeEnabled =
    activeCatalogProvider?.config.probe_enabled ??
    activeProvider.probe_enabled ??
    true;
  const activeProbeIntervalSec =
    activeCatalogProvider?.config.probe_interval_sec ??
    activeProvider.probe_interval_sec ??
    quotaProbeStatus?.interval_sec ??
    30;

  const isProbingLive = Boolean(probingQuotas || quotaProbeStatus?.probe_running);

  async function handleManualSync() {
    setSyncing(true);
    try {
      await onRefreshQuotas();
    } finally {
      setSyncing(false);
    }
  }

  async function handleVerifyResetSingle(ipKey: string) {
    setVerifyingIpKey(ipKey);
    try {
      await onResetIpQuota(ipKey);
    } finally {
      setVerifyingIpKey(null);
    }
  }

  async function handleVerifyResetAll() {
    if (!onResetAllCooling) return;
    setVerifyingAll(true);
    try {
      await onResetAllCooling();
    } finally {
      setVerifyingAll(false);
    }
  }

  async function handleRefreshAgAllClick() {
    if (!onRefreshAntigravityQuotas) return;
    setRefreshingAgAll(true);
    try {
      await onRefreshAntigravityQuotas();
    } finally {
      setRefreshingAgAll(false);
    }
  }

  async function handleRefreshAgSingleClick(id: string) {
    if (!onRefreshSingleAntigravityQuota) return;
    setRefreshingAgOne(id);
    try {
      await onRefreshSingleAntigravityQuota(id);
    } finally {
      setRefreshingAgOne(null);
    }
  }

  async function handleToggleAgEnabledClick(acct: AntigravityAccountView) {
    if (!onUpdateAccountConnection) return;
    setTogglingAgId(acct.id);
    try {
      await onUpdateAccountConnection(acct.id, { enabled: !acct.enabled });
    } finally {
      setTogglingAgId(null);
    }
  }

  async function handleResetAgCooldownClick(id: string) {
    if (!onUpdateAccountConnection) return;
    setTogglingAgId(id);
    try {
      await onUpdateAccountConnection(id, { reset_cooldown: true });
    } finally {
      setTogglingAgId(null);
    }
  }

  async function handleRefreshCodexAllClick() {
    if (!onRefreshCodexQuotas) return;
    setRefreshingCodexAll(true);
    try {
      await onRefreshCodexQuotas();
    } finally {
      setRefreshingCodexAll(false);
    }
  }

  async function handleRefreshCodexSingleClick(id: string) {
    if (!onRefreshSingleCodexQuota) return;
    setRefreshingCodexOne(id);
    try {
      await onRefreshSingleCodexQuota(id);
    } finally {
      setRefreshingCodexOne(null);
    }
  }

  async function handleToggleCodexEnabledClick(acct: CodexAccountView) {
    if (!onUpdateAccountConnection) return;
    setTogglingCodexId(acct.id);
    try {
      await onUpdateAccountConnection(acct.id, { enabled: !acct.enabled });
    } finally {
      setTogglingCodexId(null);
    }
  }

  async function handleResetCodexCooldownClick(id: string) {
    if (!onUpdateAccountConnection) return;
    setTogglingCodexId(id);
    try {
      await onUpdateAccountConnection(id, { reset_cooldown: true });
    } finally {
      setTogglingCodexId(null);
    }
  }

  async function handleRefreshFreebuffAllClick() {
    if (!onRefreshFreebuffQuotas) return;
    setRefreshingFbAll(true);
    try {
      await onRefreshFreebuffQuotas();
    } finally {
      setRefreshingFbAll(false);
    }
  }

  async function handleRefreshFreebuffSingleClick(id: string) {
    if (!onRefreshSingleFreebuffQuota) return;
    setRefreshingFbOne(id);
    try {
      await onRefreshSingleFreebuffQuota(id);
    } finally {
      setRefreshingFbOne(null);
    }
  }

  async function handleToggleFreebuffEnabledClick(acct: FreebuffAccountView) {
    if (!onUpdateAccountConnection) return;
    setTogglingFbId(acct.id);
    try {
      await onUpdateAccountConnection(acct.id, { enabled: !acct.enabled });
    } finally {
      setTogglingFbId(null);
    }
  }

  async function handleResetFreebuffCooldownClick(id: string) {
    if (!onUpdateAccountConnection) return;
    setTogglingFbId(id);
    try {
      await onUpdateAccountConnection(id, { reset_cooldown: true });
    } finally {
      setTogglingFbId(null);
    }
  }

  async function handleRefreshFreecodeAllClick() {
    if (!onRefreshFreecodeQuotas) return;
    setRefreshingFcAll(true);
    try {
      await onRefreshFreecodeQuotas();
    } finally {
      setRefreshingFcAll(false);
    }
  }

  async function handleRefreshFreecodeSingleClick(id: string) {
    if (!onRefreshSingleFreecodeQuota) return;
    setRefreshingFcOne(id);
    try {
      await onRefreshSingleFreecodeQuota(id);
    } finally {
      setRefreshingFcOne(null);
    }
  }

  async function handleToggleFreecodeEnabledClick(acct: FreecodeAccountView) {
    if (!onUpdateAccountConnection) return;
    setTogglingFcId(acct.id);
    try {
      await onUpdateAccountConnection(acct.id, { enabled: !acct.enabled });
    } finally {
      setTogglingFcId(null);
    }
  }

  async function handleResetFreecodeCooldownClick(id: string) {
    if (!onUpdateAccountConnection) return;
    setTogglingFcId(id);
    try {
      await onUpdateAccountConnection(id, { reset_cooldown: true });
    } finally {
      setTogglingFcId(null);
    }
  }

  async function handleCopyExport() {
    const text = exportLines.join("\n");
    const flashCopied = () => {
      setExportCopied(true);
      setTimeout(() => setExportCopied(false), 1800);
    };
    try {
      await navigator.clipboard.writeText(text);
      flashCopied();
      onNotify?.(`Copied ${exportLines.length} proxy URLs`);
      return;
    } catch {
      // Clipboard API can be blocked (insecure origin, denied permission) — fall through.
    }
    const ta = exportTextareaRef.current;
    if (ta) {
      ta.focus();
      ta.select();
      if (document.execCommand("copy")) {
        flashCopied();
        onNotify?.(`Copied ${exportLines.length} proxy URLs`);
        return;
      }
    }
    onNotify?.("Clipboard blocked — text is selected, press ⌘/Ctrl+C", true);
  }

  function handleDownloadExport() {
    const blob = new Blob([`${exportLines.join("\n")}\n`], { type: "text/plain" });
    const url = URL.createObjectURL(blob);
    const stamp = new Date().toISOString().slice(0, 10);
    const a = document.createElement("a");
    a.href = url;
    a.download = `tesie-proxies-${stamp}.txt`;
    document.body.appendChild(a);
    a.click();
    a.remove();
    URL.revokeObjectURL(url);
    onNotify?.(`Exported ${exportLines.length} proxy URLs`);
  }

  function openLimitsDrawer(q: IpQuotaWithProxies) {
    setEditingIp(q);
    setWindowMinutes(String(Math.max(1, Math.round(q.window_duration_ms / 60_000))));
    setMaxReqs(q.max_requests_per_window ? String(q.max_requests_per_window) : "");
    setMaxTokens(q.max_tokens_per_window ? String(q.max_tokens_per_window) : "");
  }

  async function handleLimitsSave(e: React.FormEvent) {
    e.preventDefault();
    if (!editingIp) return;
    setSavingLimits(true);
    try {
      const mins = Math.max(1, Number(windowMinutes) || 60);
      await onUpdateIpQuotaLimits(editingIp.ip_key, {
        window_duration_ms: mins * 60_000,
        max_requests_per_window: maxReqs.trim() ? Number(maxReqs) : null,
        max_tokens_per_window: maxTokens.trim() ? Number(maxTokens) : null,
      });
      setEditingIp(null);
    } finally {
      setSavingLimits(false);
    }
  }

  const scopedCatalogProvider = providers.find((p) => p.id === activeProvider.id);
  const scopedSelectedCount = scopedCatalogProvider?.config.selected_proxy_ids?.length;
  const scopedProxyLabel = proxyModeLabel(
    scopedCatalogProvider?.config.proxy_mode ?? activeProvider.proxy_mode,
    scopedSelectedCount,
  );

  return (
    <div className="space-y-4">
      {/* Unified Quota Command Bar (Provider + Status + Probe Controls + Search/Layout) */}
      <section className="tr-surface-card overflow-hidden rounded-2xl">
        {/* Row 1: Provider Switcher / Status + Probe & Recovery Actions */}
        <div className="flex flex-wrap items-center justify-between gap-3 px-5 py-3.5">
          <div className="flex flex-wrap items-center gap-3.5">
            {providerTabs.length > 1 ? (
              <SegmentedControl
                size="sm"
                ariaLabel="Quota provider"
                value={activeProvider.id}
                onChange={(next) => {
                  setSelectedProviderId(next);
                  setSearch("");
                }}
                options={providerTabs.map((pt) => ({
                  value: pt.id,
                  label: pt.name,
                  icon: <ProviderIcon src={getProviderLogo(pt.id)} name={pt.name} size={18} />,
                  badge: pt.active_count,
                }))}
              />
            ) : (
              <div className="flex items-center gap-2.5">
                <ProviderIcon
                  src={getProviderLogo(activeProvider.id)}
                  name={activeProvider.name}
                  size={24}
                />
                <span className="text-[15px] font-semibold text-[var(--text-primary)]">
                  {activeProvider.name}
                </span>
              </div>
            )}

            <div className="flex flex-wrap items-center gap-2 text-[13px] text-[var(--text-muted)] tabular-nums">
              <span>
                <span className="font-mono font-semibold text-[var(--success)]">
                  {activeProvider.active_count}
                </span>{" "}
                ready
              </span>
              {(isAccountView ? activeProvider.cooling_count : realCoolingCount) > 0 && (
                <>
                  <span>&middot;</span>
                  <span>
                    <span className="font-mono font-semibold text-[var(--warning)]">
                      {isAccountView ? activeProvider.cooling_count : realCoolingCount}
                    </span>{" "}
                    {isAccountView ? "cooling" : "queued"}
                  </span>
                </>
              )}
              <span>&middot;</span>
              <button
                type="button"
                onClick={() => onOpenProviderSettings(activeProvider.id)}
                className="font-medium text-[var(--text-secondary)] hover:text-[var(--accent)] hover:underline"
                title={`Configure ${activeProvider.name} routing and proxy settings`}
              >
                {isAccountView
                  ? `${routingStrategyLabel(
                      activeCatalogProvider?.config.routing_strategy ??
                        activeProvider.routing_strategy ??
                        activeProvider.selection_strategy,
                    )} · Manage accounts`
                  : `${routingStrategyLabel(
                      activeCatalogProvider?.config.routing_strategy ??
                        activeProvider.routing_strategy ??
                        activeProvider.selection_strategy,
                    )} · ${scopedProxyLabel}`}
              </button>
            </div>
          </div>

          <div className="flex flex-wrap items-center gap-2">
            {activeIpSpec?.scoped ? (
              <div className="hidden sm:inline-flex items-center gap-2 rounded-xl bg-[var(--bg-elevated)] px-3 py-1.5 text-xs text-[var(--text-secondary)]">
                <span className="h-2 w-2 rounded-full bg-blue-500 shadow-xs" />
                <span className="font-medium">{activeIpSpec.windowLabel.replace("Window ", "")} per IP</span>
                <span className="text-[var(--text-muted)]">·</span>
                <span className="text-[var(--text-muted)]">Passive tracking & failover</span>
              </div>
            ) : (
              onUpdateProviderConfig && (
                <ProbeSettingsBar
                  compact
                  providerId={activeProvider.id}
                  providerName={activeProvider.name}
                  probeEnabled={activeProbeEnabled}
                  probeIntervalSec={activeProbeIntervalSec}
                  onUpdateConfig={(patch) => onUpdateProviderConfig(activeProvider.id, patch)}
                  onManualProbe={
                    isAntigravity
                      ? agAccounts.length > 0 && onRefreshAntigravityQuotas
                        ? () => void handleRefreshAgAllClick()
                        : undefined
                      : isCodex
                        ? codexAccts.length > 0 && onRefreshCodexQuotas
                          ? () => void handleRefreshCodexAllClick()
                          : undefined
                        : isFreebuff
                          ? fbAccts.length > 0 && onRefreshFreebuffQuotas
                            ? () => void handleRefreshFreebuffAllClick()
                            : undefined
                          : isFreecode
                            ? fcAccts.length > 0 && onRefreshFreecodeQuotas
                              ? () => void handleRefreshFreecodeAllClick()
                              : undefined
                            : onProbeQuotasNow
                            ? () => void onProbeQuotasNow()
                            : () => void handleManualSync()
                  }
                  probing={
                    isAntigravity
                      ? refreshingAgAll
                      : isCodex
                        ? refreshingCodexAll
                        : isFreebuff
                          ? refreshingFbAll
                          : isFreecode
                            ? refreshingFcAll
                            : isProbingLive || syncing
                  }
                  lastProbeAt={
                    isAntigravity
                      ? activeProvider.probe_status?.last_probe_at ??
                        agAccounts[0]?.quota?.fetched_at ??
                        null
                      : isCodex
                        ? activeProvider.probe_status?.last_probe_at ??
                          codexAccts[0]?.quota?.fetched_at ??
                          null
                        : isFreebuff
                          ? activeProvider.probe_status?.last_probe_at ??
                            fbAccts[0]?.quota?.fetched_at ??
                            null
                          : isFreecode
                            ? activeProvider.probe_status?.last_probe_at ??
                              fcAccts[0]?.quota?.fetched_at ??
                              null
                            : quotaProbeStatus?.last_probe_at ?? lastQuotaSyncAt
                  }
                  nowMs={nowMs}
                />
              )
            )}

            <Button
              variant="secondary"
              size="sm"
              disabled={exportableProxies.length === 0}
              onClick={() => {
                setExportCopied(false);
                setExportOpen(true);
              }}
              title="Export proxy URLs for use in any other client"
            >
              <Download className="h-4 w-4" />
              Export
            </Button>

            {isAccountView ? (
              <Button
                variant="primary"
                size="sm"
                onClick={() => onOpenProviderSettings(activeProvider.id)}
              >
                <Plus className="h-4 w-4" />
                Connect account
              </Button>
            ) : (
              realCoolingCount > 0 &&
              onResetAllCooling && (
                <Button
                  variant="secondary"
                  size="sm"
                  disabled={verifyingAll}
                  onClick={() => void handleVerifyResetAll()}
                  title={activeIpSpec?.resetHint}
                >
                  {verifyingAll ? (
                    <Loader2 className="h-4 w-4 animate-spin text-[var(--warning)]" />
                  ) : (
                    <RotateCcw className="h-4 w-4 text-[var(--warning)]" />
                  )}
                  {verifyingAll
                    ? "Resetting…"
                    : activeIpSpec?.resetAction === "reset"
                      ? `Reset cooling (${realCoolingCount})`
                      : `Verify queued (${realCoolingCount})`}
                </Button>
              )
            )}
          </div>
        </div>

        {/* Row 2: Search, Status Filter & 4/line Table vs 2/line List Layout Switch */}
        <div className="mx-4 mb-3 flex flex-wrap items-center justify-between gap-3 rounded-xl bg-[var(--bg-elevated)]/60 px-3.5 py-2.5">
          <div className="relative w-64 sm:w-80">
            <Search className="pointer-events-none absolute top-2.5 left-3 h-4 w-4 text-[var(--text-muted)]" />
            <input
              type="text"
              placeholder={
                isCodex || isFreebuff || isFreecode
                  ? "Filter account or model…"
                  : isAntigravity
                    ? "Filter account, NODE, or model…"
                    : activeIpSpec?.scoped
                      ? `Filter ${activeIpSpec.name} IP, NODE, or cooldown reason…`
                      : "Filter IP, NODE, or cooldown reason…"
              }
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              className={`${INPUT_CLASS} py-1.5 pl-9 text-[13px]`}
            />
          </div>

          <div className="flex flex-wrap items-center gap-2.5">
            {isCodex ? (
              <SegmentedControl<CodexAccountFilter>
                surface="surface"
                size="sm"
                ariaLabel="Codex account status filter"
                value={codexFilter}
                onChange={setCodexFilter}
                options={[
                  { value: "all", label: `All (${codexAccts.length})` },
                  { value: "cooling", label: `Cooling (${codexCoolingCount})` },
                  { value: "ready", label: `Ready (${codexReadyCount})` },
                  ...(codexDisabledCount > 0
                    ? [{ value: "disabled" as CodexAccountFilter, label: `Disabled (${codexDisabledCount})` }]
                    : []),
                ]}
              />
            ) : isFreebuff ? (
              <span className="text-xs text-[var(--text-muted)]">
                {fbAccts.length} connected account{fbAccts.length === 1 ? "" : "s"}
              </span>
            ) : isFreecode ? (
              <span className="text-xs text-[var(--text-muted)]">
                {fcAccts.length} connected account{fcAccts.length === 1 ? "" : "s"}
              </span>
            ) : isAntigravity ? (
              <SegmentedControl<AgAccountFilter>
                surface="surface"
                size="sm"
                ariaLabel="Antigravity account status filter"
                value={agFilter}
                onChange={setAgFilter}
                options={[
                  { value: "all", label: `All (${agAccounts.length})` },
                  { value: "cooling", label: `Cooling (${agCoolingCount})` },
                  { value: "ready", label: `Ready (${agReadyCount})` },
                  ...(agDisabledCount > 0
                    ? [{ value: "disabled" as AgAccountFilter, label: `Disabled (${agDisabledCount})` }]
                    : []),
                ]}
              />
            ) : (
              <SegmentedControl<IpPoolFilter>
                surface="surface"
                size="sm"
                ariaLabel="IP pool status filter"
                value={ipFilter}
                onChange={setIpFilter}
                options={[
                  { value: "all", label: `All (${currentProviderIpQuotas.length})` },
                  { value: "cooling", label: `Cooling (${realCoolingCount})` },
                  { value: "active", label: `Ready (${realReadyCount})` },
                ]}
              />
            )}

            {/* View Toggle: Table (4/line) | List (2/line) */}
            <SegmentedControl<QuotaViewMode>
              surface="surface"
              size="sm"
              ariaLabel="Quota view layout"
              value={viewMode}
              onChange={handleChangeViewMode}
              options={[
                {
                  value: "table",
                  label: "Table",
                  icon: <LayoutGrid className="h-4 w-4" />,
                  title: isAccountView ? "Grid cards view" : "Table view (4 items per line)",
                },
                {
                  value: "list",
                  label: "List",
                  icon: <List className="h-4 w-4" />,
                  title: isAccountView ? "Expanded row cards" : "List view (2 items per line)",
                },
              ]}
            />
          </div>
        </div>
      </section>

      <SwitchPanel
        transitionKey={`${activeProvider.id}-${viewMode}-${isCodex ? codexFilter : isAntigravity ? agFilter : isFreebuff || isFreecode ? "all" : ipFilter}`}
      >
      {/* ================= OPENAI CODEX PER-ACCOUNT QUOTA VIEW ================= */}
      {isCodex ? (
        filteredCodexAccounts.length === 0 ? (
          <EmptyState
            icon={<UserCheck className="h-6 w-6" />}
            title="No accounts match your filter"
            description="Clear your search filter or manage connected OpenAI Codex accounts on the Providers page."
          />
        ) : (
          <div
            className={
              viewMode === "table"
                ? "grid grid-cols-1 gap-4 xl:grid-cols-2"
                : "space-y-3.5"
            }
          >
            {filteredCodexAccounts.map((acct, idx) => {
              const cooling = isCodexAccountCooling(acct, nowMs);
              const resetAtMs = acct.quota?.primary_window?.reset_at
                ? acct.quota.primary_window.reset_at < 1e11
                  ? acct.quota.primary_window.reset_at * 1000
                  : acct.quota.primary_window.reset_at
                : acct.cooldown_until;

              const cardSurface = "tr-surface-card";

              return (
                <article
                  key={acct.id}
                  className={`group relative overflow-hidden flex flex-col justify-between gap-3.5 rounded-2xl p-4 sm:p-5 transition-colors duration-150 ${cardSurface} ${
                    !acct.enabled ? "opacity-75" : ""
                  }`}
                >
                  {/* Status Corner Ribbon */}
                  {cooling ? (
                    <div className="absolute top-0 right-0 z-10 flex items-center gap-1.5 rounded-bl-xl border-b border-l border-amber-500/35 bg-amber-500/15 px-3 py-1 font-mono text-[11px] font-semibold text-amber-400 shadow-sm">
                      <span className="h-1.5 w-1.5 rounded-full bg-amber-400 animate-pulse" />
                      <span>Cooldown (<LiveCountdown targetMs={resetAtMs} fallbackNowMs={nowMs} />)</span>
                    </div>
                  ) : !acct.enabled ? (
                    <div className="absolute top-0 right-0 z-10 flex items-center gap-1.5 rounded-bl-xl border-b border-l border-zinc-500/35 bg-zinc-500/15 px-3 py-1 font-mono text-[11px] font-semibold text-zinc-400 shadow-sm">
                      <span className="h-1.5 w-1.5 rounded-full bg-zinc-400" />
                      <span>Disabled · Inactive</span>
                    </div>
                  ) : (
                    <div className="absolute top-0 right-0 z-10 flex items-center gap-1.5 rounded-bl-xl border-b border-l border-emerald-500/35 bg-emerald-500/15 px-3 py-1 font-mono text-[11px] font-semibold text-emerald-400 shadow-sm">
                      <span className="h-1.5 w-1.5 rounded-full bg-emerald-400 shadow-[0_0_8px_rgba(52,211,153,0.6)]" />
                      <span>Active · Serving Tokens</span>
                    </div>
                  )}

                  {/* Header: Identity & Unified Action Toolbar */}
                  <div className="flex flex-col sm:flex-row sm:items-start justify-between gap-3 sm:pr-40">
                    {/* Identity Column */}
                    <div className="flex flex-col gap-1.5 min-w-0">
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="rounded-md bg-[var(--bg-elevated)] px-2 py-0.5 font-mono text-xs font-semibold text-[var(--text-muted)]">
                          #{idx + 1}
                        </span>
                        <span
                          className="truncate text-[15px] font-semibold text-[var(--text-primary)]"
                          title={acct.email || acct.name}
                        >
                          {acct.email || acct.name}
                        </span>
                        {acct.plan_type && (
                          <span className="rounded-md border border-emerald-500/30 bg-emerald-500/10 px-2 py-0.5 font-mono text-[11px] font-semibold uppercase text-emerald-400">
                            {acct.plan_type}
                          </span>
                        )}
                      </div>

                      {/* Sync Metadata & Credit Count */}
                      <div className="flex flex-wrap items-center gap-2 font-mono text-xs text-[var(--text-muted)]">
                        <span>
                          Synced{" "}
                          {acct.quota?.fetched_at
                            ? formatTimeAgo(acct.quota.fetched_at, nowMs)
                            : "pending"}
                        </span>
                        {acct.quota?.reset_credits_available ? (
                          <>
                            <span>·</span>
                            <span className="text-amber-400 font-medium">
                              {acct.quota.reset_credits_available} credit
                              {acct.quota.reset_credits_available > 1 ? "s" : ""}
                            </span>
                          </>
                        ) : null}
                      </div>
                    </div>

                    {/* Unified Action Toolbar */}
                    <div className="flex shrink-0 items-center gap-1.5 self-start sm:self-center">
                      {cooling && onUpdateAccountConnection && (
                        <button
                          type="button"
                          onClick={() => void handleResetCodexCooldownClick(acct.id)}
                          className="inline-flex items-center gap-1.5 rounded-lg border border-amber-500/30 bg-amber-500/10 px-2.5 py-1 text-xs font-medium text-amber-400 hover:bg-amber-500/20 transition-colors"
                          title="Clear account cooldown"
                        >
                          <RotateCcw className="h-3.5 w-3.5" />
                          <span>Reset</span>
                        </button>
                      )}

                      <button
                        type="button"
                        disabled={refreshingCodexOne === acct.id}
                        onClick={() => void handleRefreshCodexSingleClick(acct.id)}
                        className="inline-flex items-center justify-center rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)] p-1.5 text-[var(--text-secondary)] hover:border-[var(--border-strong)] hover:text-[var(--text-primary)] transition-colors disabled:opacity-45"
                        title="Sync quotas for this account"
                        aria-label="Sync quotas"
                      >
                        <RefreshCw
                          className={`h-3.5 w-3.5 ${
                            refreshingCodexOne === acct.id
                              ? "animate-spin text-[var(--accent)]"
                              : ""
                          }`}
                        />
                      </button>

                      {onUpdateAccountConnection && (
                        <button
                          type="button"
                          disabled={togglingCodexId === acct.id}
                          onClick={() => void handleToggleCodexEnabledClick(acct)}
                          className={`inline-flex items-center gap-1 rounded-lg border px-2.5 py-1 text-xs font-medium transition-colors ${
                            acct.enabled
                              ? "border-[var(--border-subtle)] bg-[var(--bg-elevated)] text-[var(--text-secondary)] hover:text-[var(--text-primary)] hover:border-[var(--border-strong)]"
                              : "border-blue-500/30 bg-blue-500/10 text-blue-400 hover:bg-blue-500/20"
                          }`}
                        >
                          {acct.enabled ? "Disable" : "Enable"}
                        </button>
                      )}
                    </div>
                  </div>

                  {/* Quota Pools (5h Rolling Limit & Weekly Limit & Reset Credits) */}
                  <CodexPoolsGauges
                    acct={acct}
                    nowMs={nowMs}
                    onRedeemCredit={onRedeemCodexCredit}
                  />

                  {/* Model Quota Status chips */}
                  {acct.quota?.model_usage && acct.quota.model_usage.length > 0 && (
                    <div className="space-y-1.5 pt-1">
                      <div className="text-xs font-medium text-[var(--text-muted)]">
                        Model Quota Status ({acct.quota.model_usage.length})
                      </div>
                      <div className="flex flex-wrap gap-1.5">
                        {acct.quota.model_usage.map((mu) => (
                          <span
                            key={mu.model}
                            className={`inline-flex items-center gap-1.5 px-2 py-0.5 rounded-md font-mono text-[11px] border ${
                              mu.available
                                ? "border-emerald-500/30 bg-emerald-500/10 text-emerald-300"
                                : "border-rose-500/30 bg-rose-500/10 text-rose-300"
                            }`}
                          >
                            <span
                              className={`h-1.5 w-1.5 rounded-full ${
                                mu.available ? "bg-emerald-400" : "bg-rose-400"
                              }`}
                            />
                            <span>{mu.model}</span>
                            {!mu.available && mu.available_at && (
                              <span className="text-[10px] text-amber-400 font-sans">
                                (<LiveCountdown
                                  targetMs={
                                    mu.available_at < 1e11
                                      ? mu.available_at * 1000
                                      : mu.available_at
                                  }
                                  fallbackNowMs={nowMs}
                                />)
                              </span>
                            )}
                          </span>
                        ))}
                      </div>
                    </div>
                  )}
                </article>
              );
            })}
          </div>
        )
      ) : isFreebuff ? (
        (() => {
          const filteredFb = fbAccts.filter(
            (a) =>
              !qLower ||
              a.name.toLowerCase().includes(qLower) ||
              (a.email ?? "").toLowerCase().includes(qLower) ||
              (a.quota?.active_session?.model ?? "").toLowerCase().includes(qLower),
          );
          if (filteredFb.length === 0) {
            return (
              <EmptyState
                icon={<UserCheck className="h-6 w-6" />}
                title="No accounts match your filter"
                description="Clear your search filter or manage connected Freebuff accounts on the Providers page."
              />
            );
          }
          return (
            <div
              className={
                viewMode === "table"
                  ? "grid grid-cols-1 gap-4 xl:grid-cols-2"
                  : "space-y-3.5"
              }
            >
              {filteredFb.map((acct) => {
                const cooling =
                  acct.enabled && acct.status === "cooling" && (acct.cooldown_until ?? 0) > nowMs;
                return (
                  <article
                    key={acct.id}
                    className={`group relative overflow-hidden flex flex-col justify-between gap-3.5 rounded-2xl p-4 sm:p-5 tr-surface-card ${
                      !acct.enabled ? "opacity-75" : ""
                    }`}
                  >
                    <div className="flex items-start justify-between gap-2">
                      <div className="min-w-0">
                        <div className="truncate text-sm font-semibold text-[var(--text-primary)]">
                          {acct.name}
                        </div>
                        {acct.email && (
                          <div className="truncate text-xs text-[var(--text-muted)]">
                            {acct.email}
                          </div>
                        )}
                      </div>
                      <span
                        className={`inline-flex items-center gap-1.5 rounded-full border px-2 py-0.5 text-[11px] font-semibold ${
                          !acct.enabled
                            ? "border-zinc-500/30 bg-zinc-500/10 text-zinc-400"
                            : cooling
                              ? "border-amber-500/35 bg-amber-500/15 text-amber-400"
                              : "border-emerald-500/30 bg-emerald-500/10 text-emerald-400"
                        }`}
                      >
                        {!acct.enabled ? "Disabled" : cooling ? "Cooling" : "Ready"}
                      </span>
                    </div>

                    <FreebuffPoolsGauges acct={acct} nowMs={nowMs} />

                    {acct.last_error && (
                      <div className="truncate text-[11px] text-rose-400" title={acct.last_error}>
                        {formatCooldownReason(acct.last_error)}
                      </div>
                    )}

                    <div className="flex flex-wrap items-center justify-end gap-1.5 pt-1">
                      {cooling && onUpdateAccountConnection && (
                        <button
                          type="button"
                          disabled={togglingFbId === acct.id}
                          onClick={() => void handleResetFreebuffCooldownClick(acct.id)}
                          className="inline-flex items-center gap-1 rounded-lg border border-amber-500/30 bg-amber-500/10 px-2.5 py-1 text-xs font-medium text-amber-400 hover:bg-amber-500/20 transition-colors"
                        >
                          <RotateCcw className="h-3 w-3" />
                          Reset cooldown
                        </button>
                      )}
                      {onRefreshSingleFreebuffQuota && (
                        <button
                          type="button"
                          disabled={refreshingFbOne === acct.id}
                          onClick={() => void handleRefreshFreebuffSingleClick(acct.id)}
                          className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-2.5 py-1 text-xs font-medium text-[var(--text-secondary)] hover:text-[var(--text-primary)] transition-colors disabled:opacity-50"
                        >
                          <RefreshCw
                            className={`h-3 w-3 ${refreshingFbOne === acct.id ? "animate-spin" : ""}`}
                          />
                          Refresh
                        </button>
                      )}
                      {onUpdateAccountConnection && (
                        <button
                          type="button"
                          disabled={togglingFbId === acct.id}
                          onClick={() => void handleToggleFreebuffEnabledClick(acct)}
                          className={`inline-flex items-center gap-1 rounded-lg border px-2.5 py-1 text-xs font-medium transition-colors ${
                            acct.enabled
                              ? "border-[var(--border-subtle)] bg-[var(--bg-elevated)] text-[var(--text-secondary)] hover:text-[var(--text-primary)] hover:border-[var(--border-strong)]"
                              : "border-blue-500/30 bg-blue-500/10 text-blue-400 hover:bg-blue-500/20"
                          }`}
                        >
                          {acct.enabled ? "Disable" : "Enable"}
                        </button>
                      )}
                    </div>
                  </article>
                );
              })}
            </div>
          );
        })()
      ) : isFreecode ? (
        (() => {
          const filteredFc = fcAccts.filter(
            (a) =>
              !qLower ||
              a.name.toLowerCase().includes(qLower) ||
              (a.email ?? "").toLowerCase().includes(qLower) ||
              (a.user_id ?? "").toLowerCase().includes(qLower),
          );
          if (filteredFc.length === 0) {
            return (
              <EmptyState
                icon={<UserCheck className="h-6 w-6" />}
                title="No accounts match your filter"
                description="Clear your search filter or manage connected FreeCode accounts on the Providers page."
              />
            );
          }
          return (
            <div
              className={
                viewMode === "table"
                  ? "grid grid-cols-1 gap-4 xl:grid-cols-2"
                  : "space-y-3.5"
              }
            >
              {filteredFc.map((acct) => {
                const cooling =
                  acct.enabled && acct.status === "cooling" && (acct.cooldown_until ?? 0) > nowMs;
                return (
                  <article
                    key={acct.id}
                    className={`group relative overflow-hidden flex flex-col justify-between gap-3.5 rounded-2xl p-4 sm:p-5 tr-surface-card ${
                      !acct.enabled ? "opacity-75" : ""
                    }`}
                  >
                    <div className="flex items-start justify-between gap-2">
                      <div className="min-w-0">
                        <div className="truncate text-sm font-semibold text-[var(--text-primary)]">
                          {acct.name}
                        </div>
                        {acct.email && (
                          <div className="truncate text-xs text-[var(--text-muted)]">
                            {acct.email}
                          </div>
                        )}
                      </div>
                      <span
                        className={`inline-flex items-center gap-1.5 rounded-full border px-2 py-0.5 text-[11px] font-semibold ${
                          !acct.enabled
                            ? "border-zinc-500/30 bg-zinc-500/10 text-zinc-400"
                            : cooling
                              ? "border-amber-500/35 bg-amber-500/15 text-amber-400"
                              : "border-emerald-500/30 bg-emerald-500/10 text-emerald-400"
                        }`}
                      >
                        {!acct.enabled ? "Disabled" : cooling ? "Cooling" : "Ready"}
                      </span>
                    </div>

                    <FreecodePoolsGauges acct={acct} nowMs={nowMs} />

                    {acct.last_error && (
                      <div className="truncate text-[11px] text-rose-400" title={acct.last_error}>
                        {formatCooldownReason(acct.last_error)}
                      </div>
                    )}

                    <div className="flex flex-wrap items-center justify-end gap-1.5 pt-1">
                      {cooling && onUpdateAccountConnection && (
                        <button
                          type="button"
                          disabled={togglingFcId === acct.id}
                          onClick={() => void handleResetFreecodeCooldownClick(acct.id)}
                          className="inline-flex items-center gap-1 rounded-lg border border-amber-500/30 bg-amber-500/10 px-2.5 py-1 text-xs font-medium text-amber-400 hover:bg-amber-500/20 transition-colors"
                        >
                          <RotateCcw className="h-3 w-3" />
                          Reset cooldown
                        </button>
                      )}
                      {onRefreshSingleFreecodeQuota && (
                        <button
                          type="button"
                          disabled={refreshingFcOne === acct.id}
                          onClick={() => void handleRefreshFreecodeSingleClick(acct.id)}
                          className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-2.5 py-1 text-xs font-medium text-[var(--text-secondary)] hover:text-[var(--text-primary)] transition-colors disabled:opacity-50"
                        >
                          <RefreshCw
                            className={`h-3 w-3 ${refreshingFcOne === acct.id ? "animate-spin" : ""}`}
                          />
                          Refresh
                        </button>
                      )}
                      {onUpdateAccountConnection && (
                        <button
                          type="button"
                          disabled={togglingFcId === acct.id}
                          onClick={() => void handleToggleFreecodeEnabledClick(acct)}
                          className={`inline-flex items-center gap-1 rounded-lg border px-2.5 py-1 text-xs font-medium transition-colors ${
                            acct.enabled
                              ? "border-[var(--border-subtle)] bg-[var(--bg-elevated)] text-[var(--text-secondary)] hover:text-[var(--text-primary)] hover:border-[var(--border-strong)]"
                              : "border-blue-500/30 bg-blue-500/10 text-blue-400 hover:bg-blue-500/20"
                          }`}
                        >
                          {acct.enabled ? "Disable" : "Enable"}
                        </button>
                      )}
                    </div>
                  </article>
                );
              })}
            </div>
          );
        })()
      ) : isAntigravity ? (
        filteredAgAccounts.length === 0 ? (
          <EmptyState
            icon={<UserCheck className="h-6 w-6" />}
            title="No accounts match your filter"
            description="Clear your search filter or manage connected Google accounts on the Providers page."
          />
        ) : (
          <div
            className={
              viewMode === "table"
                ? "grid grid-cols-1 gap-4 xl:grid-cols-2"
                : "space-y-3.5"
            }
          >
            {filteredAgAccounts.map((acct, idx) => {
              const isBanned = isAgAccountBanned(acct);
              const cooling =
                acct.enabled &&
                !isBanned &&
                acct.status === "cooldown" &&
                !!acct.cooldown_until &&
                acct.cooldown_until > nowMs;
              const primaryPx = acct.partition?.primary_proxy ?? null;
              const assigned = acct.partition?.assigned_proxies ?? [];
              const firstNode = assigned[0]?.name;
              const lastNode = assigned[assigned.length - 1]?.name;
              const cooldownMap = new Map(
                (acct.model_cooldowns ?? []).map((mc) => [mc.model, mc]),
              );
              const availableModels = (acct.quota?.models ?? []).filter(
                (m) =>
                  m.unlocked !== false &&
                  (!qLower ||
                    m.model.toLowerCase().includes(qLower) ||
                    (m.display_name || "").toLowerCase().includes(qLower) ||
                    acct.name.toLowerCase().includes(qLower) ||
                    (acct.email || "").toLowerCase().includes(qLower)),
              );

              const isExpanded = expandedAccountIds.has(acct.id);

              // Sort models: priority to cooling/failed models, then flagship models, then lite
              const sortedModels = [...availableModels].sort((a, b) => {
                const aCool = (cooldownMap.get(a.model)?.cooldown_until ?? 0) > nowMs ? 1 : 0;
                const bCool = (cooldownMap.get(b.model)?.cooldown_until ?? 0) > nowMs ? 1 : 0;
                if (aCool !== bCool) return bCool - aCool;
                const aFlag = /gemini-4|gemini-3\.8|sonnet|opus|gpt-oss/i.test(a.model) ? 1 : 0;
                const bFlag = /gemini-4|gemini-3\.8|sonnet|opus|gpt-oss/i.test(b.model) ? 1 : 0;
                if (aFlag !== bFlag) return bFlag - aFlag;
                return 0;
              });

              const visibleModels = isExpanded
                ? sortedModels
                : sortedModels.filter((m, i) => i < 4 || (cooldownMap.get(m.model)?.cooldown_until ?? 0) > nowMs);
              const hasHiddenModels = !isExpanded && sortedModels.length > visibleModels.length;

              const cardSurface = "tr-surface-card";

              return (
                <article
                  key={acct.id}
                  className={`group relative overflow-hidden flex flex-col justify-between gap-3.5 rounded-2xl p-4 sm:p-5 transition-colors duration-150 ${cardSurface} ${
                    !acct.enabled ? "opacity-75" : ""
                  }`}
                >
                  {/* Status Corner Ribbon (Unified across all account states) */}
                  {isBanned ? (
                    <div className="absolute top-0 right-0 z-10 flex items-center gap-1.5 rounded-bl-xl border-b border-l border-rose-500/35 bg-rose-500/15 px-3 py-1 font-mono text-[11px] font-semibold text-rose-400 shadow-sm">
                      <span className="h-1.5 w-1.5 rounded-full bg-rose-400" />
                      <span>Banned · Auto-disabled</span>
                    </div>
                  ) : cooling ? (
                    <div className="absolute top-0 right-0 z-10 flex items-center gap-1.5 rounded-bl-xl border-b border-l border-amber-500/35 bg-amber-500/15 px-3 py-1 font-mono text-[11px] font-semibold text-amber-400 shadow-sm">
                      <span className="h-1.5 w-1.5 rounded-full bg-amber-400 animate-pulse" />
                      <span>Cooldown (<LiveCountdown targetMs={acct.cooldown_until} fallbackNowMs={nowMs} />)</span>
                    </div>
                  ) : !acct.enabled ? (
                    acct.last_error && /license|gemini code assist/i.test(acct.last_error) ? (
                      <div className="absolute top-0 right-0 z-10 flex items-center gap-1.5 rounded-bl-xl border-b border-l border-amber-500/35 bg-amber-500/15 px-3 py-1 font-mono text-[11px] font-semibold text-amber-400 shadow-sm">
                        <span className="h-1.5 w-1.5 rounded-full bg-amber-400" />
                        <span>Disabled · License Inactive</span>
                      </div>
                    ) : (
                      <div className="absolute top-0 right-0 z-10 flex items-center gap-1.5 rounded-bl-xl border-b border-l border-zinc-500/35 bg-zinc-500/15 px-3 py-1 font-mono text-[11px] font-semibold text-zinc-400 shadow-sm">
                        <span className="h-1.5 w-1.5 rounded-full bg-zinc-400" />
                        <span>Disabled · Inactive</span>
                      </div>
                    )
                  ) : (
                    <div className="absolute top-0 right-0 z-10 flex items-center gap-1.5 rounded-bl-xl border-b border-l border-emerald-500/35 bg-emerald-500/15 px-3 py-1 font-mono text-[11px] font-semibold text-emerald-400 shadow-sm">
                      <span className="h-1.5 w-1.5 rounded-full bg-emerald-400 shadow-[0_0_8px_rgba(52,211,153,0.6)]" />
                      <span>Active · Serving Tokens</span>
                    </div>
                  )}

                  {/* Header: Identity & Unified Action Toolbar */}
                  <div className="flex flex-col sm:flex-row sm:items-start justify-between gap-3 sm:pr-40">
                    {/* Identity Column */}
                    <div className="flex flex-col gap-1.5 min-w-0">
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="rounded-md bg-[var(--bg-elevated)] px-2 py-0.5 font-mono text-xs font-semibold text-[var(--text-muted)]">
                          #{idx + 1}
                        </span>
                        <span className="truncate text-[15px] font-semibold text-[var(--text-primary)]" title={acct.email || acct.name}>
                          {acct.email || acct.name}
                        </span>
                        {acct.quota?.plan && (
                          <span className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-2 py-0.5 font-mono text-[11px] font-semibold uppercase text-[var(--accent)]">
                            {acct.quota.plan}
                          </span>
                        )}
                      </div>

                      {/* Routing & Sync Metadata */}
                      <div className="flex flex-wrap items-center gap-2 font-mono text-xs text-[var(--text-muted)]">
                        <span className="flex items-center gap-1">
                          <Globe className="h-3.5 w-3.5 text-[var(--text-muted)]" />
                          <span className="text-[var(--text-secondary)] font-medium">{primaryPx ? primaryPx.name : "Direct"}</span>
                          {assigned.length > 1 && !assigned[0]?.is_direct
                            ? ` (${firstNode} → ${lastNode}, ${assigned.length})`
                            : ""}
                        </span>
                        <span>·</span>
                        <span>
                          Synced {acct.quota?.fetched_at ? formatTimeAgo(acct.quota.fetched_at, nowMs) : "pending"}
                        </span>
                      </div>
                    </div>

                    {/* Unified Action Toolbar */}
                    <div className="flex shrink-0 items-center gap-1.5 self-start sm:self-center">
                      {cooling && onUpdateAccountConnection && (
                        <button
                          type="button"
                          onClick={() => void handleResetAgCooldownClick(acct.id)}
                          className="inline-flex items-center gap-1.5 rounded-lg border border-amber-500/30 bg-amber-500/10 px-2.5 py-1 text-xs font-medium text-amber-400 hover:bg-amber-500/20 transition-colors"
                          title="Clear account cooldown"
                        >
                          <RotateCcw className="h-3.5 w-3.5" />
                          <span>Reset</span>
                        </button>
                      )}

                      <button
                        type="button"
                        disabled={refreshingAgOne === acct.id}
                        onClick={() => void handleRefreshAgSingleClick(acct.id)}
                        className="inline-flex items-center justify-center rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)] p-1.5 text-[var(--text-secondary)] hover:border-[var(--border-strong)] hover:text-[var(--text-primary)] transition-colors disabled:opacity-45"
                        title="Sync quotas for this account"
                        aria-label="Sync quotas"
                      >
                        <RefreshCw className={`h-3.5 w-3.5 ${refreshingAgOne === acct.id ? "animate-spin text-[var(--accent)]" : ""}`} />
                      </button>

                      {onUpdateAccountConnection && (
                        <button
                          type="button"
                          disabled={togglingAgId === acct.id}
                          onClick={() => void handleToggleAgEnabledClick(acct)}
                          className={`inline-flex items-center gap-1 rounded-lg border px-2.5 py-1 text-xs font-medium transition-colors ${
                            acct.enabled
                              ? "border-[var(--border-subtle)] bg-[var(--bg-elevated)] text-[var(--text-secondary)] hover:text-[var(--text-primary)] hover:border-[var(--border-strong)]"
                              : "border-blue-500/30 bg-blue-500/10 text-blue-400 hover:bg-blue-500/20"
                          }`}
                        >
                          {acct.enabled ? "Disable" : "Enable"}
                        </button>
                      )}
                    </div>
                  </div>

                  {/* Quota Pools (Weekly Pool & 5h Rolling Limit) */}
                  <AntigravityPoolsGauges
                    acct={acct}
                    isBanned={isBanned}
                    nowMs={nowMs}
                  />

                  {/* Models Section: Organized & Noise-free */}
                  {availableModels.length > 0 ? (
                    <div className="space-y-2">
                      <div className="flex items-center justify-between text-xs text-[var(--text-muted)]">
                        <span className="font-medium">Model Availability ({availableModels.length})</span>
                        {sortedModels.length > 4 && (
                          <button
                            type="button"
                            onClick={() => toggleAccountExpanded(acct.id)}
                            className="inline-flex items-center gap-1 font-medium text-[var(--accent)] hover:underline"
                          >
                            <span>{isExpanded ? "Show less" : `+${hasHiddenModels ? sortedModels.length - visibleModels.length : 0} more`}</span>
                            {isExpanded ? <ChevronUp className="h-3 w-3" /> : <ChevronDown className="h-3 w-3" />}
                          </button>
                        )}
                      </div>

                      <div className="grid grid-cols-1 sm:grid-cols-2 gap-1.5">
                        {visibleModels.map((mq) => {
                          const rawPct = Math.max(0, Math.min(100, Math.round(mq.remaining_percentage)));
                          const isInactive = isBanned || !acct.enabled;
                          const pct = isInactive ? 0 : rawPct;
                          const mc = cooldownMap.get(mq.model);
                          const coolUntil = mq.failure_cooldown_until ?? mc?.cooldown_until ?? null;
                          const failCount = mq.failure_count ?? mc?.consecutive_failures ?? 0;
                          const modelCooling = !isInactive && !!coolUntil && coolUntil > nowMs;
                          const chipCaps = getModelCapabilities(mq.model);

                          let chipClass = "border-[var(--border-subtle)] bg-[var(--bg-elevated)]/50";
                          if (isBanned) {
                            chipClass = "border-rose-500/25 bg-rose-500/5 opacity-65";
                          } else if (!acct.enabled) {
                            chipClass = "border-[var(--border-subtle)] bg-[var(--bg-elevated)]/25 opacity-55";
                          } else if (modelCooling) {
                            chipClass = "border-amber-500/30 bg-amber-500/10";
                          } else {
                            chipClass = getModelChipClasses(chipCaps);
                          }

                          const pctColor = isBanned
                            ? "text-rose-400/80 font-medium line-through"
                            : !acct.enabled
                              ? "text-[var(--text-muted)] line-through"
                              : pct <= 0
                                ? "text-rose-400 font-semibold"
                                : modelCooling
                                  ? "text-amber-400 font-semibold"
                                  : pct <= 35
                                    ? "text-amber-400 font-semibold"
                                    : "text-emerald-400 font-medium";

                          const is5hExhausted =
                            !isInactive &&
                            !modelCooling &&
                            mq.session_remaining_percentage !== null &&
                            mq.session_remaining_percentage !== undefined &&
                            mq.session_remaining_percentage <= 0 &&
                            (mq.weekly_remaining_percentage ?? 100) > 0;

                          const modelTooltip = isInactive
                            ? `${mq.display_name || mq.model} (${mq.model}) — ${isBanned ? "Account Banned" : "Account Disabled"}`
                            : `${mq.display_name || mq.model} (${mq.model})
• Effective Quota: ${pct}%
• 5h Rolling Limit: ${mq.session_remaining_percentage != null ? `${Math.round(mq.session_remaining_percentage)}%` : "N/A"}${mq.session_reset_at && mq.session_reset_at > nowMs ? ` (resets in ${formatCountdown(mq.session_reset_at, nowMs)})` : ""}
• Weekly Pool: ${mq.weekly_remaining_percentage != null ? `${Math.round(mq.weekly_remaining_percentage)}%` : "N/A"}${mq.weekly_reset_at && mq.weekly_reset_at > nowMs ? ` (resets in ${formatCountdown(mq.weekly_reset_at, nowMs)})` : ""}${modelCooling ? `\n• Cooldown: ${failCount} fail(s), active for ${formatCountdown(coolUntil, nowMs)}` : ""}`;

                          return (
                            <div
                              key={mq.model}
                              className={`flex items-center justify-between gap-2 rounded-lg border px-2.5 py-1.5 text-xs transition-colors ${chipClass}`}
                              title={modelTooltip}
                            >
                              <div className="flex items-center gap-1.5 min-w-0">
                                <span
                                  className={`truncate font-medium ${isInactive ? "text-[var(--text-muted)] line-through" : "text-[var(--text-primary)]"}`}
                                >
                                  {mq.display_name || mq.model}
                                </span>
                                {!isInactive && <ModelCapabilityBadges caps={chipCaps} compact />}
                              </div>
                              <div className="flex items-center gap-1.5 shrink-0 font-mono text-[11px] tabular-nums">
                                {modelCooling && (
                                  <span className="text-amber-400">
                                    ({failCount}f · <LiveCountdown targetMs={coolUntil} fallbackNowMs={nowMs} />)
                                  </span>
                                )}
                                {is5hExhausted ? (
                                  <span
                                    className="text-rose-400 font-semibold flex items-center gap-1"
                                    title={`5h rolling limit exhausted (Weekly has ${Math.round(mq.weekly_remaining_percentage ?? 100)}%)`}
                                  >
                                    <span>0%</span>
                                    <span className="text-[10px] text-amber-400 font-normal">
                                      (
                                      <LiveCountdown
                                        targetMs={mq.session_reset_at}
                                        fallbackNowMs={nowMs}
                                        fallback="5h limit"
                                      />
                                      )
                                    </span>
                                  </span>
                                ) : (
                                  <span className={pctColor}>
                                    {isBanned ? "banned" : !acct.enabled ? "disabled" : `${pct}%`}
                                  </span>
                                )}
                              </div>
                            </div>
                          );
                        })}
                      </div>
                    </div>
                  ) : (
                    <div className="text-xs text-[var(--text-muted)] italic">
                      Click Refresh to discover available Cloud Code models for this account.
                    </div>
                  )}

                  {/* Notices & Banned Alerts */}
                  {acct.last_error && (
                    <div className="space-y-1.5 pt-1">
                      <div
                        className={`flex items-start gap-2 rounded-lg border px-3 py-1.5 text-xs ${
                          isBanned
                            ? "border-rose-500/25 bg-rose-500/10 text-rose-400"
                            : "border-amber-500/25 bg-amber-500/10 text-amber-400"
                        }`}
                      >
                        <AlertCircle className="h-3.5 w-3.5 shrink-0 mt-0.5" />
                        <div className="min-w-0 flex-1">
                          <span className="font-semibold">{isBanned ? "Account auto-disabled:" : "Upstream notice:"}</span>{" "}
                          <span>
                            {isBanned
                              ? formatCooldownReason(acct.last_error).replace(/^account\s+auto-disabled:\s*/i, "")
                              : formatCooldownReason(acct.last_error)}
                          </span>
                        </div>
                      </div>
                    </div>
                  )}
                </article>
              );
            })}
          </div>
        )
      ) : /* ================= OPENCODE PER-IP QUOTA VIEW (SEPARATE PROXY/IP CARDS) ================= */ filteredIpQuotas.length ===
        0 ? (
        <EmptyState
          title="No matching exit-IP buckets"
          description="Clear your search filter or add proxies in the Proxy Pool."
        />
      ) : (
        /* SEPARATE EXIT-IP CARDS: 4 items/line in Table view, 2 items/line in List view */
        <div
          className={
            viewMode === "list"
              ? "grid grid-cols-1 gap-3 md:grid-cols-2"
              : "grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-4"
          }
        >
          {visibleIpQuotas.map((q) => {
            const cooling = q.status === "cooldown";
            const cleanReason = formatCooldownReason(q.last_error);
            const hasCustomCap =
              activeIpSpec?.scoped ||
              (q.max_requests_per_window && q.max_requests_per_window > 0) ||
              (q.max_tokens_per_window && q.max_tokens_per_window > 0);
            const displayIp = q.ip_key.replace(/^(unprobed:|kilocode:|ovh:)/, "");
            const primaryProxy = q.proxies[0] ?? "Unassigned";
            const extraProxies = Math.max(0, q.proxies.length - 1);
            const usedReqs = q.requests_in_window || q.total_requests;
            const usedToks =
              q.tokens_in_window || q.total_prompt_tokens + q.total_completion_tokens;
            const isVerifyingThis = verifyingIpKey === q.ip_key;
            const hasScheduledCooldown = Boolean(q.cooldown_until && q.cooldown_until > nowMs);
            const fallbackQueuedLabel = activeProbeEnabled
              ? `Queued · ${activeProbeIntervalSec}s check`
              : "Queued";
            const cooldownBadgeNode = hasScheduledCooldown ? (
              <>
                Queued · <LiveCountdown targetMs={q.cooldown_until} fallbackNowMs={nowMs} />
              </>
            ) : (
              fallbackQueuedLabel
            );
            const cardSurface = "tr-surface-card hover:bg-[var(--bg-elevated)]/70";

            if (viewMode === "list") {
              return (
                <article
                  key={q.ip_key}
                  className={`cv-card group relative overflow-hidden flex flex-col justify-center gap-2 rounded-2xl px-4 py-3.5 text-[13px] transition-colors duration-150 ${cardSurface}`}
                >
                  {/* Status Corner Ribbon */}
                  {cooling && (
                    <div className="absolute top-0 right-0 z-10 flex items-center gap-1.5 rounded-bl-xl border-b border-l border-amber-500/35 bg-amber-500/15 px-2.5 py-0.5 font-mono text-[10px] font-semibold text-amber-400 shadow-sm">
                      <span className="h-1.5 w-1.5 rounded-full bg-amber-400 animate-pulse" />
                      <span>{cooldownBadgeNode}</span>
                    </div>
                  )}

                  <div className={`flex items-center justify-between gap-3 ${cooling ? "pr-36" : ""}`}>
                    <div className="flex min-w-0 flex-1 items-center gap-2.5">
                      <span
                        className={`h-2 w-2 shrink-0 rounded-full ${
                          cooling ? "bg-amber-400 animate-pulse" : "bg-[var(--success)]"
                        }`}
                      />
                      <span className="truncate font-mono text-sm font-semibold text-[var(--text-primary)]">
                        {displayIp}
                      </span>
                      <span
                        className="truncate font-mono text-xs text-[var(--text-muted)]"
                        title={q.proxies.join(", ")}
                      >
                        {primaryProxy}
                        {extraProxies > 0 ? ` +${extraProxies}` : ""}
                      </span>
                    </div>

                    <div className="flex shrink-0 items-center gap-2 tabular-nums">
                      {!cooling && (
                        <span className="font-mono text-xs text-[var(--text-muted)]">
                          {usedReqs > 0
                            ? `${usedReqs} req${usedToks > 0 ? ` · ${formatCompactNumber(usedToks)}` : ""}`
                            : formatTimeAgo(q.last_quota_checked_at ?? q.last_used_at, nowMs)}
                        </span>
                      )}

                      <div
                        className={`flex items-center gap-1 transition-opacity ${
                          cooling
                            ? "opacity-100"
                            : "opacity-0 group-hover:opacity-100 group-focus-within:opacity-100"
                        }`}
                      >
                        <button
                          type="button"
                          onClick={() => openLimitsDrawer(q)}
                          className="rounded-lg p-1 text-[var(--text-muted)] hover:bg-[var(--bg-elevated)] hover:text-[var(--text-primary)]"
                          title="Configure window & caps"
                          aria-label={`Configure limits for ${displayIp}`}
                        >
                          <SlidersHorizontal className="h-4 w-4" />
                        </button>

                        {(cooling || q.requests_in_window > 0) && (
                          <button
                            type="button"
                            disabled={isVerifyingThis}
                            onClick={() => void handleVerifyResetSingle(q.ip_key)}
                            className="inline-flex items-center gap-1 rounded-lg px-2 py-1 text-xs font-medium text-amber-400 hover:bg-[var(--bg-elevated)] disabled:opacity-45"
                            title={
                              isIpReset
                                ? "Reset cooldown immediately"
                                : "Verify live OpenCode availability before resetting cooldown"
                            }
                          >
                            {isVerifyingThis ? (
                              <Loader2 className="h-3.5 w-3.5 animate-spin" />
                            ) : (
                              <RotateCcw className="h-3.5 w-3.5" />
                            )}
                            <span>{isVerifyingThis ? "…" : isIpReset ? "Reset" : "Verify"}</span>
                          </button>
                        )}
                      </div>
                    </div>
                  </div>

                  {cooling && cleanReason && (
                    <div
                      className="flex items-center gap-1.5 pl-4 text-xs text-amber-400/90"
                      title={q.last_error || undefined}
                    >
                      <AlertCircle className="h-3.5 w-3.5 shrink-0 text-amber-400" />
                      <span className="truncate">{cleanReason}</span>
                    </div>
                  )}

                  {hasCustomCap && (
                    <div className="space-y-1.5 pl-4 pt-0.5">
                      {q.max_requests_per_window ? (
                        <MeterBar
                          label={ipWindowLabel}
                          used={q.requests_in_window}
                          limit={q.max_requests_per_window}
                          tone="accent"
                        />
                      ) : null}
                      {q.max_tokens_per_window ? (
                        <MeterBar
                          label="Window tokens"
                          used={q.tokens_in_window}
                          limit={q.max_tokens_per_window}
                          tone="cache"
                        />
                      ) : null}
                    </div>
                  )}
                </article>
              );
            }

            return (
              <article
                key={q.ip_key}
                className={`cv-card group relative overflow-hidden flex flex-col justify-between gap-2.5 rounded-2xl px-4 py-3.5 text-[13px] transition-colors duration-150 ${cardSurface}`}
              >
                {/* Status Corner Ribbon */}
                {cooling && (
                  <div className="absolute top-0 right-0 z-10 flex items-center gap-1.5 rounded-bl-xl border-b border-l border-amber-500/35 bg-amber-500/15 px-2.5 py-0.5 font-mono text-[10px] font-semibold text-amber-400 shadow-sm">
                    <span className="h-1.5 w-1.5 rounded-full bg-amber-400 animate-pulse" />
                    <span>{cooldownBadgeNode}</span>
                  </div>
                )}

                <div className={`flex items-center justify-between gap-2 ${cooling ? "pr-36" : ""}`}>
                  <div className="flex min-w-0 items-center gap-2">
                    <span
                      className={`h-2 w-2 shrink-0 rounded-full ${
                        cooling ? "bg-amber-400 animate-pulse" : "bg-[var(--success)]"
                      }`}
                    />
                    <span className="truncate font-mono text-sm font-semibold text-[var(--text-primary)]">
                      {displayIp}
                    </span>
                  </div>

                  <div className="flex shrink-0 items-center gap-1 tabular-nums">
                    <div
                      className={`flex items-center gap-0.5 transition-opacity ${
                        cooling
                          ? "opacity-100"
                          : "opacity-0 group-hover:opacity-100 group-focus-within:opacity-100"
                      }`}
                    >
                      <button
                        type="button"
                        onClick={() => openLimitsDrawer(q)}
                        className="rounded-lg p-1 text-[var(--text-muted)] hover:bg-[var(--bg-elevated)] hover:text-[var(--text-primary)]"
                        title="Configure soft limits"
                        aria-label={`Configure limits for ${displayIp}`}
                      >
                        <SlidersHorizontal className="h-4 w-4" />
                      </button>

                      {((!cooling && q.requests_in_window > 0) || (cooling && !cleanReason)) && (
                        <button
                          type="button"
                          disabled={isVerifyingThis}
                          onClick={() => void handleVerifyResetSingle(q.ip_key)}
                          className="rounded-lg p-1 text-[var(--text-muted)] hover:bg-[var(--bg-elevated)] hover:text-amber-400 disabled:opacity-45"
                          title={
                            isIpReset
                              ? "Reset cooldown immediately"
                              : "Verify live OpenCode availability & reset cooldown"
                          }
                          aria-label={`${isIpReset ? "Reset" : "Verify and reset"} ${displayIp}`}
                        >
                          {isVerifyingThis ? (
                            <Loader2 className="h-4 w-4 animate-spin" />
                          ) : (
                            <RotateCcw className="h-4 w-4" />
                          )}
                        </button>
                      )}
                    </div>
                  </div>
                </div>

                <div className="flex items-center justify-between gap-2 pl-4 font-mono text-xs text-[var(--text-muted)] tabular-nums">
                  <span className="truncate" title={q.proxies.join(", ")}>
                    {primaryProxy}
                    {extraProxies > 0 ? ` +${extraProxies}` : ""}
                  </span>

                  <span className="shrink-0">
                    {usedReqs > 0
                      ? `${usedReqs} req${usedToks > 0 ? ` · ${formatCompactNumber(usedToks)}` : ""}`
                      : formatTimeAgo(q.last_quota_checked_at ?? q.last_used_at, nowMs)}
                  </span>
                </div>

                {hasCustomCap && (
                  <div className="space-y-1.5 pl-4 pt-0.5">
                    {q.max_requests_per_window ? (
                      <MeterBar
                        label={ipWindowLabel}
                        used={q.requests_in_window}
                        limit={q.max_requests_per_window}
                        tone="accent"
                      />
                    ) : null}
                    {q.max_tokens_per_window ? (
                      <MeterBar
                        label="Tokens"
                        used={q.tokens_in_window}
                        limit={q.max_tokens_per_window}
                        tone="cache"
                      />
                    ) : null}
                  </div>
                )}

                {cooling && cleanReason && (
                  <div
                    className="flex items-center justify-between gap-2 pl-4 pt-0.5 text-xs text-amber-400/90"
                    title={q.last_error || undefined}
                  >
                    <span className="inline-flex min-w-0 items-center gap-1.5 truncate">
                      <AlertCircle className="h-3.5 w-3.5 shrink-0 text-amber-400" />
                      <span className="truncate">{cleanReason}</span>
                    </span>
                    <button
                      type="button"
                      disabled={isVerifyingThis}
                      onClick={() => void handleVerifyResetSingle(q.ip_key)}
                      className="shrink-0 font-semibold text-amber-400 underline-offset-2 hover:underline disabled:opacity-45"
                    >
                      {isVerifyingThis
                        ? isIpReset
                          ? "Resetting…"
                          : "Checking…"
                        : isIpReset
                          ? "Reset"
                          : "Verify"}
                    </button>
                  </div>
                )}
              </article>
            );
          })}
        </div>
      )}
      </SwitchPanel>

      {!isAccountView && filteredIpQuotas.length > visibleIpQuotas.length && (
        <div className="flex flex-wrap items-center justify-center gap-2 pt-1">
          <Button
            variant="secondary"
            onClick={() => setVisibleBucketLimit((v) => v + 96)}
          >
            Show +96 more ({visibleIpQuotas.length} / {filteredIpQuotas.length})
          </Button>
          <Button
            variant="ghost"
            onClick={() => setVisibleBucketLimit(filteredIpQuotas.length)}
          >
            Show all ({filteredIpQuotas.length})
          </Button>
        </div>
      )}

      {/* Slide-Over IP Limits & Diagnostic Drawer */}
      <SlideOverDrawer
        open={!!editingIp}
        title="IP window & soft caps"
        subtitle={editingIp?.ip_key}
        onClose={() => setEditingIp(null)}
      >
        {editingIp && (
          <form onSubmit={handleLimitsSave} className="space-y-4">
            <div className="space-y-1 rounded-xl bg-[var(--bg-elevated)] p-3 text-xs text-[var(--text-muted)]">
              <div>
                <span className="font-medium text-[var(--text-secondary)]">Routes: </span>
                <span className="font-mono">{editingIp.proxies.join(", ") || "None"}</span>
              </div>
              <div>
                <span className="font-medium text-[var(--text-secondary)]">Lifetime: </span>
                <span className="font-mono">
                  {editingIp.total_requests} requests &middot;{" "}
                  {formatCompactNumber(
                    editingIp.total_prompt_tokens + editingIp.total_completion_tokens,
                  )}{" "}
                  tokens &middot; {editingIp.total_rate_limits} rate-limits
                </span>
              </div>
            </div>

            {editingIp.last_error && (
              <div className="space-y-1.5 rounded-xl bg-[var(--bg-elevated)] p-3">
                <div className="text-xs font-medium text-[var(--warning)]">
                  {formatCooldownReason(editingIp.last_error)}
                </div>
                <details className="text-[11px] text-[var(--text-muted)]">
                  <summary className="cursor-pointer select-none hover:text-[var(--text-secondary)]">
                    Raw upstream payload
                  </summary>
                  <pre className="mt-2 overflow-x-auto whitespace-pre-wrap rounded-lg bg-[var(--bg-surface)] p-2 font-mono text-[11px] text-[var(--text-secondary)]">
                    {editingIp.last_error}
                  </pre>
                </details>
              </div>
            )}

            <div>
              <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
                Rolling window duration (minutes)
              </label>
              <input
                type="number"
                min={1}
                required
                value={windowMinutes}
                onChange={(e) => setWindowMinutes(e.target.value)}
                className={`${INPUT_CLASS} font-mono`}
              />
            </div>

            <div>
              <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
                Max requests per window (optional)
              </label>
              <input
                type="number"
                min={0}
                placeholder="Unlimited — rely on upstream 429"
                value={maxReqs}
                onChange={(e) => setMaxReqs(e.target.value)}
                className={`${INPUT_CLASS} font-mono`}
              />
            </div>

            <div>
              <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
                Max tokens per window (optional)
              </label>
              <input
                type="number"
                min={0}
                placeholder="Unlimited"
                value={maxTokens}
                onChange={(e) => setMaxTokens(e.target.value)}
                className={`${INPUT_CLASS} font-mono`}
              />
            </div>

            <div className="flex justify-end gap-2 pt-3">
              <Button variant="secondary" size="md" onClick={() => setEditingIp(null)}>
                Cancel
              </Button>
              <Button type="submit" variant="primary" size="md" disabled={savingLimits}>
                {savingLimits ? "Saving…" : "Save limits"}
              </Button>
            </div>
          </form>
        )}
      </SlideOverDrawer>

      {/* Export working proxies as portable URLs */}
      <Modal
        open={exportOpen}
        onClose={() => setExportOpen(false)}
        title="Export proxies"
        subtitle="One URL per line — paste into any SOCKS/HTTP client, or back into the proxy import box"
        maxWidth="max-w-2xl"
      >
        <div className="space-y-4">
          <div className="inline-flex rounded-full bg-[var(--bg-elevated)] p-0.5">
            {(Object.keys(exportScopes) as ExportScope[]).map((scope) => (
              <button
                key={scope}
                type="button"
                onClick={() => setExportScope(scope)}
                className={`rounded-full px-3 py-1.5 text-[13px] font-medium transition-colors ${
                  exportScope === scope
                    ? "bg-[var(--text-primary)] text-[var(--bg-canvas)] shadow-2xs"
                    : "text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                }`}
              >
                {exportScopes[scope].label}
              </button>
            ))}
          </div>

          <textarea
            ref={exportTextareaRef}
            readOnly
            rows={12}
            value={exportLines.join("\n")}
            placeholder="No proxies available to export"
            onFocus={(e) => e.currentTarget.select()}
            className={`${INPUT_CLASS} font-mono text-xs`}
          />

          <p className="text-[11px] text-[var(--text-muted)]">
            <span className="font-medium text-[var(--text-secondary)]">Ready</span> = alive,
            enabled, and not in an OpenCode Free cooldown. Includes credentials exactly as
            stored. Direct routes are skipped
            {unexportableCount > 0
              ? `, along with ${unexportableCount} raw-JSON ${
                  unexportableCount === 1 ? "node" : "nodes"
                } that has no shareable URL`
              : ""}
            ; duplicates are collapsed.
          </p>

          <div className="flex justify-end gap-2">
            <Button
              variant="secondary"
              size="md"
              disabled={exportLines.length === 0}
              onClick={() => void handleCopyExport()}
            >
              {exportCopied ? <Check className="h-4 w-4" /> : <Copy className="h-4 w-4" />}
              {exportCopied ? "Copied" : "Copy all"}
            </Button>
            <Button
              variant="primary"
              size="md"
              disabled={exportLines.length === 0}
              onClick={handleDownloadExport}
            >
              <Download className="h-4 w-4" />
              Download .txt
            </Button>
          </div>
        </div>
      </Modal>
    </div>
  );
});

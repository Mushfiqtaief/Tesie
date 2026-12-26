import { memo, useDeferredValue, useEffect, useMemo, useRef, useState } from "react";
import { useLiveClock } from "../hooks/useLiveClock";
import {
  AlertCircle,
  AlertTriangle,
  ArrowLeft,
  ArrowRight,
  Bot,
  Brain,
  Check,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  ChevronUp,
  Copy,
  ExternalLink,
  Gauge,
  Globe,
  KeyRound,
  LayoutGrid,
  Link2,
  Loader2,
  Lock,
  Mail,
  Pencil,
  Play,
  Plus,
  RefreshCw,
  RotateCcw,
  RotateCw,
  Save,
  Search,
  SlidersHorizontal,
  Sparkles,
  Table,
  Trash2,
  UserCheck,
  Zap,
} from "lucide-react";
import { api } from "../api";
import { ProviderIcon } from "../components/ProviderIcon";
import { ModelOverrideModal } from "../components/ModelOverrideModal";
import { ProbeSettingsBar } from "../components/ProbeSettingsBar";
import {
  ModelCapabilityBadges,
  ModelCapabilityIcons,
  ModelLimitBadge,
} from "../components/ModelCapabilityBadges";
import {
  getModelCapabilities,
  getModelLimits,
  getModelCardClasses,
  getModelChipClasses,
} from "../utils/modelCapabilities";
import {
  ProviderProxySelector,
  type ProxySelectionValue,
} from "../components/ProviderProxySelector";
import { AntigravityPoolsGauges } from "../components/AntigravityPoolsGauges";
import { CodexPoolsGauges } from "../components/CodexPoolsGauges";
import { FreebuffPoolsGauges } from "../components/FreebuffPoolsGauges";
import { FreecodePoolsGauges } from "../components/FreecodePoolsGauges";
import { TableSkeleton } from "../components/Skeleton";
import {
  Button,
  Card,
  EmptyState,
  INPUT_CLASS,
  LiveCountdown,
  Modal,
  SegmentedControl,
  StatusPill,
  SwitchPanel,
  ToggleSwitch,
} from "../components/UiPrimitives";
import type {
  AntigravityAccountView,
  CodexAccountView,
  FreebuffAccountView,
  FreecodeAccountView,
  CreateCustomProviderPayload,
  IpQuotaWithProxies,
  ModelOverride,
  OAuthSessionPollStatus,
  OpenAiModelEntry,
  ProviderCatalogItem,
  ProviderConfig,
  ProviderTestResult,
  ProxyBrief,
  QuotaProbeStatus,
  RoutingStrategy,
  StartedOAuthFlow,
  ThinkingLevel,
  UpdateCustomProviderPayload,
  UpdateProviderConfigPayload,
} from "../types";
import {
  formatCooldownReason,
  formatCountdown,
  formatTimeAgo,
  proxyModeLabel,
  routingStrategyLabel,
} from "../utils/format";

type ConnectTab = "browser" | "callback" | "token";

function normalizeStrategyUi(raw: string | undefined | null, providerId: string): RoutingStrategy {
  const clean = (raw || "").trim().toLowerCase();
  if (clean === "round-robin" || clean === "round_robin" || clean === "rr") {
    return "round-robin";
  }
  if (clean === "random" || clean === "rand") {
    return "random";
  }
  if (clean === "fallback" || clean === "smart_fallback" || clean === "smart-fallback") {
    return "fallback";
  }
  return providerId === "opencode" || providerId === "ovh" || providerId === "kilocode"
    ? "round-robin"
    : "fallback";
}

function suggestPrefixFromNameOrUrl(name: string, baseUrl: string): string {
  const source = name.trim() || (() => {
    try {
      return new URL(baseUrl.trim()).hostname.replace(/^www\./, "").split(".")[0] || "";
    } catch {
      return "";
    }
  })();
  return source
    .toLowerCase()
    .replace(/[^a-z0-9-]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 16);
}

function parseLineList(raw: string): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const line of raw.split(/[\r\n,]+/)) {
    const clean = line.trim();
    if (clean && !seen.has(clean)) {
      seen.add(clean);
      out.push(clean);
    }
  }
  return out;
}

function parseHeadersText(raw: string): Record<string, string> {
  const out: Record<string, string> = {};
  for (const line of raw.split(/\r?\n/)) {
    const idx = line.indexOf(":");
    if (idx <= 0) continue;
    const k = line.slice(0, idx).trim();
    const v = line.slice(idx + 1).trim();
    if (k && v) {
      out[k] = v;
    }
  }
  return out;
}

function configToProxySelection(cfg: ProviderConfig): ProxySelectionValue {
  const mode = (cfg.proxy_mode || "all").toLowerCase();
  if (mode === "direct" || mode === "none") {
    return { proxyMode: "direct", selectedProxyIds: [] };
  }
  if (
    mode === "warp_only" ||
    mode === "pool_excluding_warp" ||
    mode === "warp_with_direct"
  ) {
    return { proxyMode: mode, selectedProxyIds: [] };
  }
  if (mode === "selected") {
    if (!cfg.selected_proxy_ids || cfg.selected_proxy_ids.length === 0) {
      return { proxyMode: "direct", selectedProxyIds: [] };
    }
    return {
      proxyMode: "selected",
      selectedProxyIds: cfg.selected_proxy_ids,
    };
  }
  return { proxyMode: "all", selectedProxyIds: [] };
}

export const ProvidersModelsView = memo(function ProvidersModelsView({
  providers,
  proxies,
  models,
  ipQuotas,
  antigravityAccounts,
  initialProviderId,
  onSelectProvider,
  lastQuotaSyncAt,
  quotaProbeStatus,
  probingQuotas,
  loading,
  nowMs: nowMsProp,
  onTestModel,
  onOpenQuotaTracker,
  onOpenProxyPool,
  onRefreshQuotas,
  onProbeQuotasNow,
  onUpdateProviderConfig,
  onTestProvider,
  onStartAntigravityOAuth,
  onPollAntigravityOAuth,
  onCompleteAntigravityOAuth,
  onImportAntigravityAccount,
  onRefreshAntigravityQuotas,
  onRefreshSingleAntigravityQuota,
  onUpdateAccountConnection,
  onDeleteAccountConnection,
  onCreateCustomProvider,
  onUpdateCustomProvider,
  onDeleteCustomProvider,
  onRefreshCustomFavicon,
  onFetchCustomModels,
  onModelsChanged,
  onStartCodexOAuth,
  onPollCodexOAuth,
  onCompleteCodexOAuth,
  onImportCodexAccount,
  onRefreshCodexQuotas,
  onRefreshSingleCodexQuota,
  onRedeemCodexCredit,
  freebuffAccounts,
  onStartFreebuffOAuth,
  onPollFreebuffOAuth,
  onImportFreebuffAccount,
  onRefreshFreebuffQuotas,
  onRefreshSingleFreebuffQuota,
  freecodeAccounts,
  onStartFreecodeOAuth,
  onPollFreecodeOAuth,
  onImportFreecodeAccount,
  onRefreshFreecodeQuotas,
  onRefreshSingleFreecodeQuota,
}: {
  providers: ProviderCatalogItem[];
  proxies: ProxyBrief[];
  models: OpenAiModelEntry[];
  ipQuotas: IpQuotaWithProxies[];
  antigravityAccounts: AntigravityAccountView[];
  codexAccounts?: CodexAccountView[];
  initialProviderId?: string | null;
  onSelectProvider?: (providerId: string | null) => void;
  lastQuotaSyncAt: number;
  quotaProbeStatus?: QuotaProbeStatus | null;
  probingQuotas?: boolean;
  loading: boolean;
  nowMs?: number;
  onTestModel: (modelId: string) => void;
  onOpenQuotaTracker: (providerId: string) => void;
  onOpenProxyPool: () => void;
  onRefreshQuotas: () => Promise<void>;
  onProbeQuotasNow?: () => Promise<void>;
  onUpdateProviderConfig: (
    id: string,
    payload: UpdateProviderConfigPayload,
  ) => Promise<void>;
  onTestProvider: (id: string) => Promise<ProviderTestResult>;
  onStartAntigravityOAuth: () => Promise<StartedOAuthFlow>;
  onPollAntigravityOAuth: (state: string) => Promise<OAuthSessionPollStatus>;
  onCompleteAntigravityOAuth: (payload: {
    callback_url: string;
    redirect_uri?: string;
  }) => Promise<void>;
  onImportAntigravityAccount: (payload: {
    name?: string;
    email?: string;
    refresh_token: string;
    project_id?: string;
  }) => Promise<void>;
  onRefreshAntigravityQuotas: () => Promise<void>;
  onRefreshSingleAntigravityQuota: (id: string) => Promise<void>;
  onStartCodexOAuth?: () => Promise<StartedOAuthFlow>;
  onPollCodexOAuth?: (state: string) => Promise<OAuthSessionPollStatus>;
  onCompleteCodexOAuth?: (payload: {
    callback_url: string;
    redirect_uri?: string;
    code_verifier?: string;
  }) => Promise<void>;
  onImportCodexAccount?: (payload: {
    label?: string;
    email_hint?: string;
    refresh_token: string;
  }) => Promise<void>;
  onRefreshCodexQuotas?: () => Promise<void>;
  onRefreshSingleCodexQuota?: (id: string) => Promise<void>;
  onRedeemCodexCredit?: (id: string) => Promise<void>;
  freebuffAccounts?: FreebuffAccountView[];
  onStartFreebuffOAuth?: () => Promise<StartedOAuthFlow>;
  onPollFreebuffOAuth?: (state: string) => Promise<OAuthSessionPollStatus>;
  onImportFreebuffAccount?: (payload: {
    label?: string;
    email_hint?: string;
    auth_token: string;
  }) => Promise<void>;
  onRefreshFreebuffQuotas?: () => Promise<void>;
  onRefreshSingleFreebuffQuota?: (id: string) => Promise<void>;
  freecodeAccounts?: FreecodeAccountView[];
  onStartFreecodeOAuth?: () => Promise<StartedOAuthFlow>;
  onPollFreecodeOAuth?: (state: string) => Promise<OAuthSessionPollStatus>;
  onImportFreecodeAccount?: (payload: {
    label?: string;
    email_hint?: string;
    auth_token: string;
  }) => Promise<void>;
  onRefreshFreecodeQuotas?: () => Promise<void>;
  onRefreshSingleFreecodeQuota?: (id: string) => Promise<void>;
  onUpdateAccountConnection: (
    id: string,
    payload: { name?: string; enabled?: boolean; reset_cooldown?: boolean },
  ) => Promise<void>;
  onDeleteAccountConnection: (id: string, label: string) => Promise<void>;
  onCreateCustomProvider?: (payload: CreateCustomProviderPayload) => Promise<string | void>;
  onUpdateCustomProvider?: (
    id: string,
    payload: UpdateCustomProviderPayload,
  ) => Promise<void>;
  onDeleteCustomProvider?: (id: string, name: string) => Promise<void>;
  onRefreshCustomFavicon?: (id: string) => Promise<void>;
  onFetchCustomModels?: (id: string) => Promise<void>;
  onModelsChanged?: () => Promise<void>;
}) {
  const [selectedProviderId, setSelectedProviderId] = useState<string | null>(
    initialProviderId ?? null,
  );
  const [search, setSearch] = useState("");
  const deferredSearch = useDeferredValue(search);
  const [modelsViewMode, setModelsViewMode] = useState<"table" | "card">(() => {
    try {
      const saved = localStorage.getItem("tesie_provider_models_view");
      if (saved === "table") return "table";
      if (saved === "card" || saved === "cards" || saved === "list") return "card";
    } catch {
      // ignore
    }
    return "table";
  });
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const [testingProvider, setTestingProvider] = useState(false);
  const [syncingQuotas, setSyncingQuotas] = useState(false);
  const [testResults, setTestResults] = useState<Record<string, ProviderTestResult>>({});
  const [expandedAccountIds, setExpandedAccountIds] = useState<Set<string>>(new Set());
  const [togglingProviderId, setTogglingProviderId] = useState<string | null>(null);
  const [providerOverrides, setProviderOverrides] = useState<ModelOverride[]>([]);
  const [editingModelSpec, setEditingModelSpec] = useState<string | null>(null);

  async function handleToggleProviderEnabled(prov: ProviderCatalogItem, next: boolean) {
    setTogglingProviderId(prov.id);
    try {
      await onUpdateProviderConfig(prov.id, { enabled: next });
    } finally {
      setTogglingProviderId(null);
    }
  }

  function toggleAccountExpanded(id: string) {
    setExpandedAccountIds((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }

  // Provider config form state
  const [proxySelection, setProxySelection] = useState<ProxySelectionValue>({
    proxyMode: "all",
    selectedProxyIds: [],
  });
  const [winMinutes, setWinMinutes] = useState("60");
  const [maxReqs, setMaxReqs] = useState("");
  const [maxToks, setMaxToks] = useState("");
  const [maxAttempts, setMaxAttempts] = useState("");
  const [sessionTtlHours, setSessionTtlHours] = useState("4");
  const [savingCfg, setSavingCfg] = useState(false);
  const [isProxyRoutingOpen, setIsProxyRoutingOpen] = useState<boolean>(() => {
    if (typeof window === "undefined") return false;
    const stored = localStorage.getItem("tesie:routing-settings-collapsed");
    return stored === null ? false : stored === "false";
  });

  const toggleProxyRouting = () => {
    setIsProxyRoutingOpen((prev) => {
      const next = !prev;
      try {
        localStorage.setItem("tesie:routing-settings-collapsed", next ? "false" : "true");
      } catch {
        // ignore
      }
      return next;
    });
  };

  // Antigravity Connect Modal & OAuth state
  const [connectOpen, setConnectOpen] = useState(false);
  const [connectTab, setConnectTab] = useState<ConnectTab>("browser");
  const [oauthSession, setOauthSession] = useState<StartedOAuthFlow | null>(null);
  const [oauthPolling, setOauthPolling] = useState(false);
  const [oauthError, setOauthError] = useState<string | null>(null);
  const [callbackInput, setCallbackInput] = useState("");
  const [completingCallback, setCompletingCallback] = useState(false);

  const [importName, setImportName] = useState("");
  const [importEmail, setImportEmail] = useState("");
  const [importRefreshToken, setImportRefreshToken] = useState("");
  const [importProjectId, setImportProjectId] = useState("");
  const [importingToken, setImportingToken] = useState(false);

  const [refreshingAllAg, setRefreshingAllAg] = useState(false);
  const [refreshingAccountId, setRefreshingAccountId] = useState<string | null>(null);

  // Add / Edit Custom Provider modal state
  const [customModalOpen, setCustomModalOpen] = useState(false);
  const [editingCustomId, setEditingCustomId] = useState<string | null>(null);
  const [cpName, setCpName] = useState("");
  const [cpPrefix, setCpPrefix] = useState("");
  const [cpPrefixTouched, setCpPrefixTouched] = useState(false);
  const [cpProtocol, setCpProtocol] = useState<"openai" | "anthropic">("openai");
  const [cpApiType, setCpApiType] = useState<"chat" | "responses">("chat");
  const [cpBaseUrl, setCpBaseUrl] = useState("");
  const [cpApiKeysText, setCpApiKeysText] = useState("");
  const [cpModelsText, setCpModelsText] = useState("");
  const [cpHeadersText, setCpHeadersText] = useState("");
  const [cpColor, setCpColor] = useState("#0EA5E9");
  const [cpFaviconUrl, setCpFaviconUrl] = useState<string | null>(null);
  const [discoveringFavicon, setDiscoveringFavicon] = useState(false);
  const [cpFaviconHint, setCpFaviconHint] = useState<string | null>(null);
  const [fetchingPreviewModels, setFetchingPreviewModels] = useState(false);
  const [savingCustom, setSavingCustom] = useState(false);
  const [cpModalError, setCpModalError] = useState<string | null>(null);
  const [fetchingSubpageModels, setFetchingSubpageModels] = useState(false);
  const [refreshingSubpageIcon, setRefreshingSubpageIcon] = useState(false);

  // OpenAI API Key Modal state
  const [openAiKeyModalOpen, setOpenAiKeyModalOpen] = useState(false);
  const [openAiKeyName, setOpenAiKeyName] = useState("");
  const [openAiKeyValue, setOpenAiKeyValue] = useState("");
  const [openAiBaseUrl, setOpenAiBaseUrl] = useState("");
  const [openAiOrg, setOpenAiOrg] = useState("");
  const [openAiProject, setOpenAiProject] = useState("");
  const [savingOpenAiKey, setSavingOpenAiKey] = useState(false);
  const [openAiKeyError, setOpenAiKeyError] = useState<string | null>(null);

  async function handleAddOpenAiKeySubmit(e: React.FormEvent) {
    e.preventDefault();
    if (!openAiKeyValue.trim()) return;
    setSavingOpenAiKey(true);
    setOpenAiKeyError(null);
    try {
      const authData: Record<string, string> = {};
      if (openAiBaseUrl.trim()) authData.base_url = openAiBaseUrl.trim();
      if (openAiOrg.trim()) authData.organization = openAiOrg.trim();
      if (openAiProject.trim()) authData.project = openAiProject.trim();

      await api.createConnection({
        provider_id: "openai",
        name: openAiKeyName.trim() || "OpenAI Key",
        api_key: openAiKeyValue.trim(),
        auth_data_json: Object.keys(authData).length > 0 ? JSON.stringify(authData) : undefined,
      });

      setOpenAiKeyName("");
      setOpenAiKeyValue("");
      setOpenAiBaseUrl("");
      setOpenAiOrg("");
      setOpenAiProject("");
      setOpenAiKeyModalOpen(false);
      await onRefreshQuotas();
    } catch (err) {
      setOpenAiKeyError(err instanceof Error ? err.message : "Failed to add OpenAI key");
    } finally {
      setSavingOpenAiKey(false);
    }
  }

  // OpenAI Codex Modal state & OAuth polling
  const [codexConnectOpen, setCodexConnectOpen] = useState(false);
  const [codexConnectTab, setCodexConnectTab] = useState<ConnectTab>("browser");
  const [codexOauthSession, setCodexOauthSession] = useState<StartedOAuthFlow | null>(null);
  const [codexOauthPolling, setCodexOauthPolling] = useState(false);
  const [codexOauthError, setCodexOauthError] = useState<string | null>(null);
  const [codexCallbackInput, setCodexCallbackInput] = useState("");
  const [codexCompletingCallback, setCodexCompletingCallback] = useState(false);
  const [codexImportLabel, setCodexImportLabel] = useState("");
  const [codexImportEmailHint, setCodexImportEmailHint] = useState("");
  const [codexImportRefreshToken, setCodexImportRefreshToken] = useState("");
  const [codexImportingToken, setCodexImportingToken] = useState(false);
  const codexPollTimerRef = useRef<number | null>(null);
  const codexPopupRef = useRef<Window | null>(null);

  function openCodexConnectModal() {
    setCodexOauthError(null);
    setCodexOauthSession(null);
    setCodexOauthPolling(false);
    setCodexConnectOpen(true);
  }

  async function handleStartCodexBrowserOAuth() {
    setCodexOauthError(null);
    const popup = window.open("about:blank", "_blank");
    codexPopupRef.current = popup;
    try {
      const flow = onStartCodexOAuth
        ? await onStartCodexOAuth()
        : await api.startCodexOAuth();
      setCodexOauthSession(flow);
      setCodexOauthPolling(true);
      if (popup && !popup.closed) {
        popup.location.href = flow.auth_url;
      } else {
        codexPopupRef.current = window.open(flow.auth_url, "_blank");
      }
    } catch (err) {
      try {
        popup?.close();
      } catch {
        // ignore
      }
      codexPopupRef.current = null;
      setCodexOauthError(err instanceof Error ? err.message : "Failed to start OpenAI Codex OAuth");
    }
  }

  async function handleCompleteCodexManualCallback(e: React.FormEvent) {
    e.preventDefault();
    if (!codexCallbackInput.trim()) return;
    setCodexCompletingCallback(true);
    setCodexOauthError(null);
    try {
      if (onCompleteCodexOAuth) {
        await onCompleteCodexOAuth({
          callback_url: codexCallbackInput.trim(),
          redirect_uri: codexOauthSession?.redirect_uri,
        });
      } else {
        await api.completeCodexOAuth({
          callback_url: codexCallbackInput.trim(),
          redirect_uri: codexOauthSession?.redirect_uri,
        });
      }
      setCodexCallbackInput("");
      setCodexOauthPolling(false);
      setCodexOauthSession(null);
      setCodexConnectOpen(false);
      await onRefreshQuotas();
    } catch (err) {
      setCodexOauthError(err instanceof Error ? err.message : "OAuth code exchange failed");
    } finally {
      setCodexCompletingCallback(false);
    }
  }

  async function handleImportCodexTokenSubmit(e: React.FormEvent) {
    e.preventDefault();
    if (!codexImportRefreshToken.trim()) return;
    setCodexImportingToken(true);
    setCodexOauthError(null);
    try {
      if (onImportCodexAccount) {
        await onImportCodexAccount({
          label: codexImportLabel.trim() || undefined,
          email_hint: codexImportEmailHint.trim() || undefined,
          refresh_token: codexImportRefreshToken.trim(),
        });
      } else {
        await api.importCodexAccount({
          label: codexImportLabel.trim() || undefined,
          email_hint: codexImportEmailHint.trim() || undefined,
          refresh_token: codexImportRefreshToken.trim(),
        });
      }
      setCodexImportLabel("");
      setCodexImportEmailHint("");
      setCodexImportRefreshToken("");
      setCodexConnectOpen(false);
      await onRefreshQuotas();
    } catch (err) {
      setCodexOauthError(err instanceof Error ? err.message : "Refresh token import failed");
    } finally {
      setCodexImportingToken(false);
    }
  }

  const pollTimerRef = useRef<number | null>(null);
  const pollCallbackRef = useRef(onPollAntigravityOAuth);
  pollCallbackRef.current = onPollAntigravityOAuth;
  const oauthPopupRef = useRef<Window | null>(null);
  const openedAccountsSigRef = useRef<string>("");

  useEffect(() => {
    setSelectedProviderId(initialProviderId ?? null);
  }, [initialProviderId]);

  function chooseProvider(nextId: string | null) {
    setSelectedProviderId(nextId);
    setSearch("");
    onSelectProvider?.(nextId);
  }

  const activeProvider = useMemo(() => {
    if (!selectedProviderId) return null;
    return providers.find((p) => p.id === selectedProviderId) ?? null;
  }, [providers, selectedProviderId]);

  // Debounced automatic website favicon lookup when entering Base URL in Custom Provider modal
  useEffect(() => {
    if (!customModalOpen) return;
    const raw = cpBaseUrl.trim();
    if (!/^https?:\/\/[^/\s]+/i.test(raw)) {
      if (!editingCustomId) {
        setCpFaviconUrl(null);
      }
      setCpFaviconHint(null);
      return;
    }

    let cancelled = false;
    setDiscoveringFavicon(true);
    const timer = window.setTimeout(async () => {
      try {
        const res = await api.discoverCustomProviderFavicon(raw);
        if (cancelled) return;
        if (res.favicon_url) {
          setCpFaviconUrl(res.favicon_url);
          setCpFaviconHint("Fetched website favicon automatically");
        } else {
          setCpFaviconUrl(null);
          setCpFaviconHint("No website favicon found — monogram badge will be used");
        }
      } catch {
        if (!cancelled) {
          setCpFaviconHint(null);
        }
      } finally {
        if (!cancelled) {
          setDiscoveringFavicon(false);
        }
      }
    }, 450);

    return () => {
      cancelled = true;
      window.clearTimeout(timer);
      setDiscoveringFavicon(false);
    };
  }, [cpBaseUrl, customModalOpen, editingCustomId]);

  useEffect(() => {
    if (!activeProvider) return;
    setProxySelection(configToProxySelection(activeProvider.config));
    setWinMinutes(
      String(Math.max(1, Math.round(activeProvider.config.window_duration_ms / 60_000))),
    );
    setMaxReqs(
      activeProvider.config.max_requests_per_window
        ? String(activeProvider.config.max_requests_per_window)
        : "",
    );
    setMaxToks(
      activeProvider.config.max_tokens_per_window
        ? String(activeProvider.config.max_tokens_per_window)
        : "",
    );
    setMaxAttempts(
      activeProvider.config.max_attempts ? String(activeProvider.config.max_attempts) : "",
    );
    setSessionTtlHours(
      String(Math.max(1, Math.round(activeProvider.config.session_ttl_ms / 3_600_000))),
    );
  }, [activeProvider]);

  const accounts: AntigravityAccountView[] = useMemo(() => {
    if (antigravityAccounts.length > 0) return antigravityAccounts;
    const agProv = providers.find((p) => p.id === "antigravity");
    return (agProv?.accounts as AntigravityAccountView[]) ?? [];
  }, [antigravityAccounts, providers]);

  const accountsSig = useMemo(
    () => accounts.map((a) => `${a.id}:${a.email ?? ""}:${a.updated_at}`).join("|"),
    [accounts],
  );

  // Close OAuth modal immediately if a new/updated Antigravity account arrives via background refresh
  useEffect(() => {
    if (!connectOpen || !oauthSession) return;
    if (openedAccountsSigRef.current && accountsSig !== openedAccountsSigRef.current) {
      try {
        oauthPopupRef.current?.close();
      } catch {
        // ignore cross-origin popup close
      }
      oauthPopupRef.current = null;
      setOauthPolling(false);
      setOauthSession(null);
      setConnectOpen(false);
    }
  }, [accountsSig, connectOpen, oauthSession]);

  // Poll pending browser OAuth flow when active (isolated from 1s nowMs re-renders via pollCallbackRef)
  useEffect(() => {
    if (!connectOpen || !oauthSession || !oauthPolling) {
      if (pollTimerRef.current) {
        window.clearInterval(pollTimerRef.current);
        pollTimerRef.current = null;
      }
      return;
    }

    const stateId = oauthSession.state;
    let cancelled = false;

    const tick = async () => {
      try {
        const st = await pollCallbackRef.current(stateId);
        if (cancelled) return;
        if (st.status === "completed") {
          try {
            oauthPopupRef.current?.close();
          } catch {
            // ignore
          }
          oauthPopupRef.current = null;
          setOauthPolling(false);
          setOauthSession(null);
          setConnectOpen(false);
        } else if (st.status === "error") {
          setOauthPolling(false);
          setOauthError(st.error || "OAuth authorization failed");
        }
      } catch {
        // ignore transient poll glitch
      }
    };

    void tick();
    const id = window.setInterval(() => {
      void tick();
    }, 1000);
    pollTimerRef.current = id;

    return () => {
      cancelled = true;
      window.clearInterval(id);
      pollTimerRef.current = null;
    };
  }, [connectOpen, oauthSession, oauthPolling]);

  // Poll pending Codex browser OAuth flow
  useEffect(() => {
    if (!codexConnectOpen || !codexOauthSession || !codexOauthPolling) {
      if (codexPollTimerRef.current) {
        window.clearInterval(codexPollTimerRef.current);
        codexPollTimerRef.current = null;
      }
      return;
    }

    const stateId = codexOauthSession.state;
    let cancelled = false;

    const tick = async () => {
      try {
        const st = onPollCodexOAuth
          ? await onPollCodexOAuth(stateId)
          : await api.pollCodexOAuth(stateId);
        if (cancelled) return;
        if (st.status === "completed") {
          try {
            codexPopupRef.current?.close();
          } catch {
            // ignore
          }
          codexPopupRef.current = null;
          setCodexOauthPolling(false);
          setCodexOauthSession(null);
          setCodexConnectOpen(false);
          await onRefreshQuotas();
        } else if (st.status === "error") {
          setCodexOauthPolling(false);
          setCodexOauthError(st.error || "Codex OAuth authorization failed");
        }
      } catch {
        // ignore transient poll glitch
      }
    };

    void tick();
    const id = window.setInterval(() => {
      void tick();
    }, 1000);
    codexPollTimerRef.current = id;

    return () => {
      cancelled = true;
      window.clearInterval(id);
      codexPollTimerRef.current = null;
    };
  }, [codexConnectOpen, codexOauthSession, codexOauthPolling]);

  const codexAccounts: CodexAccountView[] = useMemo(() => {
    if (activeProvider?.id === "codex" && Array.isArray(activeProvider.accounts)) {
      return activeProvider.accounts as CodexAccountView[];
    }
    const codexProv = providers.find((p) => p.id === "codex");
    return (codexProv?.accounts as CodexAccountView[]) ?? [];
  }, [activeProvider, providers]);

  const readyCodexAccounts = useMemo(() => {
    return codexAccounts.filter((a) => a.enabled && a.status === "ready").length;
  }, [codexAccounts]);

  const [fbConnectOpen, setFbConnectOpen] = useState(false);
  const [fbOauthSession, setFbOauthSession] = useState<StartedOAuthFlow | null>(null);
  const [fbOauthPolling, setFbOauthPolling] = useState(false);
  const [fbOauthError, setFbOauthError] = useState<string | null>(null);
  const [fbTokenInput, setFbTokenInput] = useState("");
  const [fbLabelInput, setFbLabelInput] = useState("");
  const [fbImporting, setFbImporting] = useState(false);
  const fbPollTimerRef = useRef<number | null>(null);
  const fbPopupRef = useRef<Window | null>(null);

  function openFreebuffConnectModal() {
    setFbOauthError(null);
    setFbOauthSession(null);
    setFbOauthPolling(false);
    setFbConnectOpen(true);
  }

  async function handleStartFreebuffBrowserOAuth() {
    setFbOauthError(null);
    const popup = window.open("", "_blank", "width=560,height=720,popup=yes");
    fbPopupRef.current = popup;
    try {
      const flow = onStartFreebuffOAuth
        ? await onStartFreebuffOAuth()
        : await api.startFreebuffOAuth();
      setFbOauthSession(flow);
      setFbOauthPolling(true);
      if (popup) {
        popup.location.href = flow.auth_url;
      } else {
        fbPopupRef.current = window.open(flow.auth_url, "_blank");
      }
    } catch (err) {
      try {
        popup?.close();
      } catch {}
      fbPopupRef.current = null;
      setFbOauthError(err instanceof Error ? err.message : "Failed to start Freebuff sign-in");
    }
  }

  async function handleImportFreebuffToken(e: React.FormEvent) {
    e.preventDefault();
    if (!fbTokenInput.trim()) return;
    setFbImporting(true);
    setFbOauthError(null);
    try {
      const payload = {
        label: fbLabelInput.trim() || undefined,
        auth_token: fbTokenInput.trim(),
      };
      if (onImportFreebuffAccount) {
        await onImportFreebuffAccount(payload);
      } else {
        await api.importFreebuffAccount(payload);
      }
      setFbTokenInput("");
      setFbLabelInput("");
      setFbConnectOpen(false);
    } catch (err) {
      setFbOauthError(err instanceof Error ? err.message : "Freebuff token import failed");
    } finally {
      setFbImporting(false);
    }
  }

  useEffect(() => {
    if (!fbConnectOpen || !fbOauthSession || !fbOauthPolling) {
      if (fbPollTimerRef.current) {
        window.clearInterval(fbPollTimerRef.current);
        fbPollTimerRef.current = null;
      }
      return;
    }
    const stateId = fbOauthSession.state;
    let cancelled = false;
    const tick = async () => {
      try {
        const st = onPollFreebuffOAuth
          ? await onPollFreebuffOAuth(stateId)
          : await api.pollFreebuffOAuth(stateId);
        if (cancelled) return;
        if (st.status === "completed") {
          try {
            fbPopupRef.current?.close();
          } catch {}
          fbPopupRef.current = null;
          setFbOauthPolling(false);
          setFbOauthSession(null);
          setFbConnectOpen(false);
          await onRefreshQuotas();
        } else if (st.status === "error") {
          setFbOauthPolling(false);
          setFbOauthError(st.error || "Freebuff sign-in failed");
        }
      } catch {}
    };
    void tick();
    const id = window.setInterval(() => {
      void tick();
    }, 1500);
    fbPollTimerRef.current = id;
    return () => {
      cancelled = true;
      window.clearInterval(id);
      fbPollTimerRef.current = null;
    };
  }, [fbConnectOpen, fbOauthSession, fbOauthPolling, onPollFreebuffOAuth, onRefreshQuotas]);

  const [fcConnectOpen, setFcConnectOpen] = useState(false);
  const [fcOauthSession, setFcOauthSession] = useState<StartedOAuthFlow | null>(null);
  const [fcOauthPolling, setFcOauthPolling] = useState(false);
  const [fcOauthError, setFcOauthError] = useState<string | null>(null);
  const [fcTokenInput, setFcTokenInput] = useState("");
  const [fcLabelInput, setFcLabelInput] = useState("");
  const [fcImporting, setFcImporting] = useState(false);
  const fcPollTimerRef = useRef<number | null>(null);
  const fcPopupRef = useRef<Window | null>(null);

  function openFreecodeConnectModal() {
    setFcOauthError(null);
    setFcOauthSession(null);
    setFcOauthPolling(false);
    setFcConnectOpen(true);
  }

  async function handleStartFreecodeBrowserOAuth() {
    setFcOauthError(null);
    const popup = window.open("", "_blank", "width=560,height=720,popup=yes");
    fcPopupRef.current = popup;
    try {
      const flow = onStartFreecodeOAuth
        ? await onStartFreecodeOAuth()
        : await api.startFreecodeOAuth();
      setFcOauthSession(flow);
      setFcOauthPolling(true);
      if (popup) {
        popup.location.href = flow.auth_url;
      } else {
        fcPopupRef.current = window.open(flow.auth_url, "_blank");
      }
    } catch (err) {
      try {
        popup?.close();
      } catch {}
      fcPopupRef.current = null;
      setFcOauthError(err instanceof Error ? err.message : "Failed to start FreeCode sign-in");
    }
  }

  async function handleImportFreecodeToken(e: React.FormEvent) {
    e.preventDefault();
    if (!fcTokenInput.trim()) return;
    setFcImporting(true);
    setFcOauthError(null);
    try {
      const payload = {
        label: fcLabelInput.trim() || undefined,
        auth_token: fcTokenInput.trim(),
      };
      if (onImportFreecodeAccount) {
        await onImportFreecodeAccount(payload);
      } else {
        await api.importFreecodeAccount(payload);
      }
      setFcTokenInput("");
      setFcLabelInput("");
      setFcConnectOpen(false);
    } catch (err) {
      setFcOauthError(err instanceof Error ? err.message : "FreeCode credential import failed");
    } finally {
      setFcImporting(false);
    }
  }

  useEffect(() => {
    if (!fcConnectOpen || !fcOauthSession || !fcOauthPolling) {
      if (fcPollTimerRef.current) {
        window.clearInterval(fcPollTimerRef.current);
        fcPollTimerRef.current = null;
      }
      return;
    }
    const stateId = fcOauthSession.state;
    let cancelled = false;
    const tick = async () => {
      try {
        const st = onPollFreecodeOAuth
          ? await onPollFreecodeOAuth(stateId)
          : await api.pollFreecodeOAuth(stateId);
        if (cancelled) return;
        if (st.status === "completed") {
          try {
            fcPopupRef.current?.close();
          } catch {}
          fcPopupRef.current = null;
          setFcOauthPolling(false);
          setFcOauthSession(null);
          setFcConnectOpen(false);
          await onRefreshQuotas();
        } else if (st.status === "error") {
          setFcOauthPolling(false);
          setFcOauthError(st.error || "FreeCode sign-in failed");
        }
      } catch {}
    };
    void tick();
    const id = window.setInterval(() => {
      void tick();
    }, 1500);
    fcPollTimerRef.current = id;
    return () => {
      cancelled = true;
      window.clearInterval(id);
      fcPollTimerRef.current = null;
    };
  }, [fcConnectOpen, fcOauthSession, fcOauthPolling, onPollFreecodeOAuth, onRefreshQuotas]);

  const freecodeAccts: FreecodeAccountView[] = useMemo(() => {
    if (activeProvider?.id === "freecode" && Array.isArray(activeProvider.accounts)) {
      return activeProvider.accounts as FreecodeAccountView[];
    }
    if (Array.isArray(freecodeAccounts)) return freecodeAccounts;
    const fcProv = providers.find((p) => p.id === "freecode");
    return (fcProv?.accounts as FreecodeAccountView[]) ?? [];
  }, [activeProvider, freecodeAccounts, providers]);

  const freebuffAccts: FreebuffAccountView[] = useMemo(() => {
    if (activeProvider?.id === "freebuff" && Array.isArray(activeProvider.accounts)) {
      return activeProvider.accounts as FreebuffAccountView[];
    }
    if (Array.isArray(freebuffAccounts)) return freebuffAccounts;
    const fbProv = providers.find((p) => p.id === "freebuff");
    return (fbProv?.accounts as FreebuffAccountView[]) ?? [];
  }, [activeProvider, freebuffAccounts, providers]);

  const [customModelInput, setCustomModelInput] = useState("");
  const [customLocal, setCustomLocal] = useState<string[] | null>(null);
  const [customBusy, setCustomBusy] = useState(false);
  const [customError, setCustomError] = useState<string | null>(null);
  useEffect(() => {
    setCustomLocal(null);
    setCustomError(null);
    setCustomModelInput("");
  }, [activeProvider?.id]);
  const customModels: string[] =
    customLocal ?? activeProvider?.custom_models ?? [];

  async function handleAddCustomModel(e: React.FormEvent) {
    e.preventDefault();
    if (!activeProvider) return;
    const value = customModelInput.trim();
    if (!value) return;
    setCustomBusy(true);
    setCustomError(null);
    try {
      const res = await api.addProviderCustomModel(activeProvider.id, value);
      setCustomLocal(res.custom_models || []);
      setCustomModelInput("");
      if (onModelsChanged) await onModelsChanged();
      else await onRefreshQuotas();
    } catch (err) {
      setCustomError(err instanceof Error ? err.message : "Failed to add model");
    } finally {
      setCustomBusy(false);
    }
  }

  async function handleRemoveCustomModel(modelId: string) {
    if (!activeProvider) return;
    setCustomBusy(true);
    setCustomError(null);
    try {
      const res = await api.removeProviderCustomModel(activeProvider.id, modelId);
      setCustomLocal(res.custom_models || []);
      if (onModelsChanged) await onModelsChanged();
      else await onRefreshQuotas();
    } catch (err) {
      setCustomError(err instanceof Error ? err.message : "Failed to remove model");
    } finally {
      setCustomBusy(false);
    }
  }

  const externalPoolProxies = useMemo(
    () => proxies.filter((p) => !p.is_direct),
    [proxies],
  );

  // Calculate live Smart Proxy Distribution preview for Antigravity
  const smartSplitPreview = useMemo(() => {
    const selectedPoolCount =
      proxySelection.proxyMode === "direct"
        ? 0
        : proxySelection.proxyMode === "all"
          ? externalPoolProxies.length
          : proxySelection.selectedProxyIds.length;
    const enabledAccts = accounts.filter((a) => a.enabled);
    const acctCount = Math.max(1, enabledAccts.length);
    if (selectedPoolCount === 0) {
      return {
        selectedPoolCount: 0,
        acctCount: enabledAccts.length,
        sliceText: "Direct Connection (0 proxies selected)",
        shared: false,
      };
    }
    if (enabledAccts.length === 0) {
      return {
        selectedPoolCount,
        acctCount: 0,
        sliceText: `${selectedPoolCount} proxies ready — e.g. 2 accounts will split ${Math.floor(selectedPoolCount / 2)} / ${selectedPoolCount - Math.floor(selectedPoolCount / 2)} dedicated nodes`,
        shared: false,
      };
    }
    if (selectedPoolCount >= acctCount) {
      const base = Math.floor(selectedPoolCount / acctCount);
      const rem = selectedPoolCount % acctCount;
      const slices = enabledAccts.map((_, idx) => base + (idx < rem ? 1 : 0));
      return {
        selectedPoolCount,
        acctCount,
        sliceText: `${slices.join(" / ")} dedicated proxies per account · Sticky Fallback, No Round-Robin`,
        shared: false,
      };
    }
    return {
      selectedPoolCount,
      acctCount,
      sliceText: `Only ${selectedPoolCount} proxy for ${acctCount} accounts — add ${acctCount - selectedPoolCount} more proxy to isolate accounts`,
      shared: true,
    };
  }, [proxySelection, externalPoolProxies.length, accounts]);

  // Aggregate Antigravity unlock + quota status across enabled accounts for model catalog rendering
  const agModelStateMap = useMemo(() => {
    const map = new Map<string, { unlocked: boolean; maxRemaining: number }>();
    const enabledAccts = accounts.filter((a) => a.enabled && a.quota?.models?.length);
    if (enabledAccts.length === 0) return map;
    for (const acct of enabledAccts) {
      for (const mq of acct.quota?.models ?? []) {
        const key = mq.model.toLowerCase();
        const prev = map.get(key);
        const isUnlocked = mq.unlocked !== false;
        const pct = isUnlocked ? mq.remaining_percentage : 0;
        if (!prev) {
          map.set(key, { unlocked: isUnlocked, maxRemaining: pct });
        } else {
          map.set(key, {
            unlocked: prev.unlocked || isUnlocked,
            maxRemaining: Math.max(prev.maxRemaining, pct),
          });
        }
      }
    }
    return map;
  }, [accounts]);

  const modelsEntryMap = useMemo(() => {
    const map = new Map<string, OpenAiModelEntry>();
    for (const m of models) {
      map.set(m.id.toLowerCase(), m);
      const slash = m.id.indexOf("/");
      if (slash >= 0) {
        map.set(m.id.slice(slash + 1).toLowerCase(), m);
      }
    }
    return map;
  }, [models]);

  useEffect(() => {
    if (!activeProvider) {
      setProviderOverrides([]);
      return;
    }
    let cancelled = false;
    api
      .getProviderModelOverrides(activeProvider.id)
      .then((list) => {
        if (!cancelled) setProviderOverrides(list);
      })
      .catch(() => {
        if (!cancelled) setProviderOverrides([]);
      });
    return () => {
      cancelled = true;
    };
  }, [activeProvider?.id]);

  const overrideByModelMap = useMemo(() => {
    const map = new Map<string, ModelOverride>();
    for (const ov of providerOverrides) {
      map.set(ov.model_id.toLowerCase(), ov);
      const slash = ov.model_id.indexOf("/");
      if (slash >= 0) {
        map.set(ov.model_id.slice(slash + 1).toLowerCase(), ov);
      }
    }
    return map;
  }, [providerOverrides]);

  const providerModels = useMemo(() => {
    if (!activeProvider) return [];
    const prefixSlash = `${activeProvider.prefix}/`;
    const fromOpenAi = models.filter((m) => m.owned_by === activeProvider.id);
    if (fromOpenAi.length > 0) {
      return fromOpenAi.map((m) =>
        m.id.startsWith(prefixSlash) ? m.id : `${prefixSlash}${m.id}`,
      );
    }
    return (activeProvider.models ?? []).map((id) =>
      id.startsWith(prefixSlash) ? id : `${prefixSlash}${id}`,
    );
  }, [models, activeProvider]);

  const internalNowMs = useLiveClock(15_000, nowMsProp === undefined);
  const nowMs = nowMsProp ?? internalNowMs;

  const currentThinkingLevel = (
    activeProvider?.config.thinking_level || "auto"
  ).toLowerCase() as ThinkingLevel;

  const activeQuotas = useMemo(
    () =>
      ipQuotas.filter(
        (q) => !(q.status === "cooldown" && q.cooldown_until && q.cooldown_until > nowMs),
      ).length,
    [ipQuotas, nowMs],
  );
  const coolingQuotas = ipQuotas.length - activeQuotas;

  const filteredModels = useMemo(() => {
    const qLower = deferredSearch.trim().toLowerCase();
    return providerModels.filter((full) => {
      if (!qLower) return true;
      if (full.toLowerCase().includes(qLower)) return true;
      const slash = full.indexOf("/");
      const slug = slash >= 0 ? full.slice(slash + 1) : full;
      const entry =
        modelsEntryMap.get(full.toLowerCase()) ||
        modelsEntryMap.get(slug.toLowerCase());
      return Boolean(entry?.display_name?.toLowerCase().includes(qLower));
    });
  }, [deferredSearch, modelsEntryMap, providerModels]);

  if (loading && providers.length === 0) {
    return <TableSkeleton rows={6} />;
  }

  function openNewCustomModal() {
    setEditingCustomId(null);
    setCpName("");
    setCpPrefix("");
    setCpPrefixTouched(false);
    setCpProtocol("openai");
    setCpApiType("chat");
    setCpBaseUrl("");
    setCpApiKeysText("");
    setCpModelsText("");
    setCpHeadersText("");
    setCpColor("#0EA5E9");
    setCpFaviconUrl(null);
    setCpFaviconHint(null);
    setCpModalError(null);
    setCustomModalOpen(true);
  }

  function openEditCustomModal(prov: ProviderCatalogItem) {
    const cp = prov.custom_provider;
    if (!cp) return;
    setEditingCustomId(cp.id);
    setCpName(cp.name);
    setCpPrefix(cp.prefix);
    setCpPrefixTouched(true);
    setCpProtocol(cp.protocol === "anthropic" ? "anthropic" : "openai");
    setCpApiType(cp.api_type === "responses" ? "responses" : "chat");
    setCpBaseUrl(cp.base_url);
    setCpApiKeysText((cp.api_keys ?? []).join("\n"));
    setCpModelsText((cp.models ?? []).join("\n"));
    setCpHeadersText(
      Object.entries(cp.custom_headers ?? {})
        .map(([k, v]) => `${k}: ${v}`)
        .join("\n"),
    );
    setCpColor(cp.color || "#0EA5E9");
    setCpFaviconUrl(cp.favicon_url ?? prov.favicon_url ?? null);
    setCpFaviconHint(null);
    setCpModalError(null);
    setCustomModalOpen(true);
  }

  async function handleManualDetectFavicon() {
    const raw = cpBaseUrl.trim();
    if (!raw) return;
    setDiscoveringFavicon(true);
    setCpFaviconHint(null);
    try {
      const res = await api.discoverCustomProviderFavicon(raw);
      if (res.favicon_url) {
        setCpFaviconUrl(res.favicon_url);
        setCpFaviconHint("Fetched website favicon");
      } else {
        setCpFaviconUrl(null);
        setCpFaviconHint("No icon found on origin — monogram badge will be used");
      }
    } finally {
      setDiscoveringFavicon(false);
    }
  }

  async function handleFetchPreviewModels() {
    if (!cpBaseUrl.trim()) {
      setCpModalError("Enter a valid Base URL before fetching /models.");
      return;
    }
    setCpModalError(null);
    setFetchingPreviewModels(true);
    try {
      const discovered = await api.fetchCustomProviderModelsPreview({
        base_url: cpBaseUrl.trim(),
        protocol: cpProtocol,
        api_type: cpProtocol === "openai" ? cpApiType : "chat",
        api_keys: parseLineList(cpApiKeysText),
        custom_headers: parseHeadersText(cpHeadersText),
        proxy_mode: activeProvider?.config.proxy_mode,
      });
      if (discovered.length === 0) {
        setCpModalError("Endpoint responded but returned zero models.");
      } else {
        const merged = parseLineList([cpModelsText, discovered.join("\n")].filter(Boolean).join("\n"));
        setCpModelsText(merged.join("\n"));
      }
    } catch (err) {
      setCpModalError(err instanceof Error ? err.message : "Failed to fetch /models");
    } finally {
      setFetchingPreviewModels(false);
    }
  }

  async function handleSaveCustomProvider(e: React.FormEvent) {
    e.preventDefault();
    setCpModalError(null);
    const cleanName = cpName.trim();
    const cleanPrefix = (cpPrefix.trim() || suggestPrefixFromNameOrUrl(cleanName, cpBaseUrl)).toLowerCase();
    const cleanBase = cpBaseUrl.trim();
    if (!cleanName || !cleanPrefix || !cleanBase) {
      setCpModalError("Name, Prefix, and Base URL are required.");
      return;
    }

    const keys = parseLineList(cpApiKeysText);
    const mods = parseLineList(cpModelsText);
    const hdrs = parseHeadersText(cpHeadersText);

    setSavingCustom(true);
    try {
      if (editingCustomId && onUpdateCustomProvider) {
        await onUpdateCustomProvider(editingCustomId, {
          name: cleanName,
          prefix: cleanPrefix,
          protocol: cpProtocol,
          api_type: cpProtocol === "openai" ? cpApiType : "chat",
          base_url: cleanBase,
          api_keys: keys,
          models: mods,
          custom_headers: hdrs,
          favicon_url: cpFaviconUrl,
          color: cpColor,
        });
      } else if (onCreateCustomProvider) {
        const createdId = await onCreateCustomProvider({
          name: cleanName,
          prefix: cleanPrefix,
          protocol: cpProtocol,
          api_type: cpProtocol === "openai" ? cpApiType : "chat",
          base_url: cleanBase,
          api_keys: keys,
          models: mods,
          custom_headers: hdrs,
          favicon_url: cpFaviconUrl,
          color: cpColor,
          enabled: true,
        });
        if (createdId) {
          chooseProvider(createdId);
        }
      }
      setCustomModalOpen(false);
    } catch (err) {
      setCpModalError(err instanceof Error ? err.message : "Failed to save custom provider");
    } finally {
      setSavingCustom(false);
    }
  }

  const customProviderModal = (
    <Modal
      open={customModalOpen}
      title={editingCustomId ? "Edit Custom Provider" : "Add Custom Provider"}
      maxWidth="max-w-2xl"
      onClose={() => setCustomModalOpen(false)}
    >
      <form onSubmit={handleSaveCustomProvider} className="space-y-4">
        {cpModalError && (
          <div className="rounded-xl border border-[color-mix(in_srgb,var(--danger)_35%,transparent)] bg-[var(--danger-soft)] px-3.5 py-2.5 text-xs text-[var(--danger)]">
            {cpModalError}
          </div>
        )}

        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
          <div>
            <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
              Provider Name
            </label>
            <input
              type="text"
              required
              placeholder="e.g. Logfare AI"
              value={cpName}
              onChange={(e) => {
                const nextName = e.target.value;
                setCpName(nextName);
                if (!editingCustomId && !cpPrefixTouched) {
                  setCpPrefix(suggestPrefixFromNameOrUrl(nextName, cpBaseUrl));
                }
              }}
              className={INPUT_CLASS}
            />
          </div>

          <div>
            <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
              Model Prefix (routes as{" "}
              <code className="font-mono">{cpPrefix || "prefix"}/model</code>)
            </label>
            <input
              type="text"
              required
              placeholder="e.g. lf"
              value={cpPrefix}
              onChange={(e) => {
                setCpPrefixTouched(true);
                setCpPrefix(e.target.value.toLowerCase().replace(/[^a-z0-9-]/g, ""));
              }}
              className={`${INPUT_CLASS} font-mono`}
            />
          </div>
        </div>

        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
          <div>
            <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
              Upstream Protocol
            </label>
            <SegmentedControl<"openai" | "anthropic">
              size="sm"
              value={cpProtocol}
              onChange={setCpProtocol}
              options={[
                { value: "openai", label: "OpenAI Compatible" },
                { value: "anthropic", label: "Anthropic Compatible" },
              ]}
            />
          </div>

          {cpProtocol === "openai" && (
            <div>
              <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
                Wire API Format
              </label>
              <SegmentedControl<"chat" | "responses">
                size="sm"
                value={cpApiType}
                onChange={setCpApiType}
                options={[
                  { value: "chat", label: "/chat/completions" },
                  { value: "responses", label: "/responses" },
                ]}
              />
            </div>
          )}
        </div>

        <div>
          <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
            Base URL
          </label>
          <div className="flex flex-wrap items-center gap-3">
            <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-xl bg-[var(--bg-elevated)]">
              {discoveringFavicon ? (
                <Loader2 className="h-4 w-4 animate-spin text-[var(--accent)]" />
              ) : (
                <ProviderIcon
                  src={cpFaviconUrl || undefined}
                  name={cpName || cpPrefix || "CP"}
                  color={cpColor}
                  size={30}
                />
              )}
            </div>
            <input
              type="url"
              required
              placeholder="https://logfare.ai/v1"
              value={cpBaseUrl}
              onChange={(e) => {
                const nextUrl = e.target.value;
                setCpBaseUrl(nextUrl);
                if (!editingCustomId && !cpPrefixTouched && !cpName.trim()) {
                  setCpPrefix(suggestPrefixFromNameOrUrl("", nextUrl));
                }
              }}
              className={`${INPUT_CLASS} flex-1 font-mono`}
            />
            <Button
              type="button"
              variant="secondary"
              size="md"
              disabled={!cpBaseUrl.trim() || discoveringFavicon}
              onClick={() => void handleManualDetectFavicon()}
            >
              <Globe className="h-3.5 w-3.5" />
              Detect Icon
            </Button>
          </div>
          {cpFaviconHint && (
            <div className="mt-1 text-[11px] text-[var(--text-muted)]">{cpFaviconHint}</div>
          )}
        </div>

        <div>
          <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
            API Keys (one per line — multiple keys rotate automatically)
          </label>
          <textarea
            rows={2}
            placeholder="sk-..."
            value={cpApiKeysText}
            onChange={(e) => setCpApiKeysText(e.target.value)}
            className={`${INPUT_CLASS} font-mono text-xs`}
          />
        </div>

        <div>
          <div className="mb-1 flex items-center justify-between gap-2">
            <label className="text-xs font-medium text-[var(--text-secondary)]">
              Models (one per line)
            </label>
            <Button
              type="button"
              variant="secondary"
              size="sm"
              disabled={fetchingPreviewModels || !cpBaseUrl.trim()}
              onClick={() => void handleFetchPreviewModels()}
            >
              {fetchingPreviewModels ? (
                <Loader2 className="h-3.5 w-3.5 animate-spin" />
              ) : (
                <Sparkles className="h-3.5 w-3.5" />
              )}
              Fetch /models
            </Button>
          </div>
          <textarea
            rows={3}
            placeholder={"gpt-4o-mini\nclaude-sonnet-4-5"}
            value={cpModelsText}
            onChange={(e) => setCpModelsText(e.target.value)}
            className={`${INPUT_CLASS} font-mono text-xs`}
          />
        </div>

        <details className="rounded-xl bg-[var(--bg-elevated)]/55 px-3.5 py-2.5">
          <summary className="cursor-pointer text-xs font-medium text-[var(--text-secondary)] select-none">
            Optional custom headers &amp; badge color
          </summary>
          <div className="mt-3 space-y-3 pt-1">
            <div>
              <label className="mb-1 block text-xs text-[var(--text-muted)]">
                Custom Headers (<code className="font-mono">Header-Name: value</code> per line)
              </label>
              <textarea
                rows={2}
                placeholder="HTTP-Referer: https://myapp.local"
                value={cpHeadersText}
                onChange={(e) => setCpHeadersText(e.target.value)}
                className={`${INPUT_CLASS} font-mono text-xs`}
              />
            </div>
            <div className="flex items-center gap-3">
              <label className="text-xs text-[var(--text-muted)]">Fallback Badge Color</label>
              <input
                type="color"
                value={cpColor}
                onChange={(e) => setCpColor(e.target.value)}
                className="h-8 w-12 cursor-pointer rounded border border-[var(--border-subtle)] bg-transparent"
              />
            </div>
          </div>
        </details>

        <div className="flex justify-end gap-2 pt-2">
          <Button variant="secondary" size="md" onClick={() => setCustomModalOpen(false)}>
            Cancel
          </Button>
          <Button type="submit" variant="primary" size="md" disabled={savingCustom}>
            <Save className="h-3.5 w-3.5" />
            {savingCustom
              ? "Saving…"
              : editingCustomId
                ? "Save Provider"
                : "Create Provider"}
          </Button>
        </div>
      </form>
    </Modal>
  );

  const openAiKeyModal = (
    <Modal
      open={openAiKeyModalOpen}
      title="Add OpenAI API Key"
      maxWidth="max-w-lg"
      onClose={() => setOpenAiKeyModalOpen(false)}
    >
      <form onSubmit={handleAddOpenAiKeySubmit} className="space-y-4">
        {openAiKeyError && (
          <div className="rounded-xl border border-[color-mix(in_srgb,var(--danger)_35%,transparent)] bg-[var(--danger-soft)] px-3.5 py-2.5 text-xs text-[var(--danger)]">
            {openAiKeyError}
          </div>
        )}

        <div>
          <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
            Key Label / Name (optional)
          </label>
          <input
            type="text"
            placeholder="e.g. Work Account, Primary Tier 5, Backup Relay"
            value={openAiKeyName}
            onChange={(e) => setOpenAiKeyName(e.target.value)}
            className={INPUT_CLASS}
          />
        </div>

        <div>
          <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
            OpenAI API Key <span className="text-[var(--danger)]">*</span>
          </label>
          <input
            type="password"
            required
            placeholder="sk-proj-..."
            value={openAiKeyValue}
            onChange={(e) => setOpenAiKeyValue(e.target.value)}
            className={`${INPUT_CLASS} font-mono`}
          />
          <p className="mt-1 text-[11px] text-[var(--text-muted)]">
            Your key is stored locally in SQLite and routed through Tesie&apos;s smart proxy pool.
          </p>
        </div>

        <div>
          <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
            Custom Base URL (optional)
          </label>
          <input
            type="url"
            placeholder="https://api.openai.com/v1"
            value={openAiBaseUrl}
            onChange={(e) => setOpenAiBaseUrl(e.target.value)}
            className={`${INPUT_CLASS} font-mono`}
          />
          <p className="mt-1 text-[11px] text-[var(--text-muted)]">
            Leave blank for default <code className="font-mono text-[10.5px]">https://api.openai.com/v1</code>, or specify an Azure/relay endpoint.
          </p>
        </div>

        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
          <div>
            <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
              Organization ID (optional)
            </label>
            <input
              type="text"
              placeholder="org-..."
              value={openAiOrg}
              onChange={(e) => setOpenAiOrg(e.target.value)}
              className={`${INPUT_CLASS} font-mono`}
            />
          </div>
          <div>
            <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
              Project ID (optional)
            </label>
            <input
              type="text"
              placeholder="proj-..."
              value={openAiProject}
              onChange={(e) => setOpenAiProject(e.target.value)}
              className={`${INPUT_CLASS} font-mono`}
            />
          </div>
        </div>

        <div className="flex justify-end gap-2 pt-2">
          <Button
            type="button"
            variant="secondary"
            size="md"
            onClick={() => setOpenAiKeyModalOpen(false)}
          >
            Cancel
          </Button>
          <Button
            type="submit"
            variant="primary"
            size="md"
            disabled={!openAiKeyValue.trim() || savingOpenAiKey}
          >
            {savingOpenAiKey ? "Adding Key…" : "Add API Key"}
          </Button>
        </div>
      </form>
    </Modal>
  );

  const freebuffConnectModal = (
    <Modal
      open={fbConnectOpen}
      title="Connect Freebuff"
      maxWidth="max-w-lg"
      onClose={() => {
        setFbConnectOpen(false);
        setFbOauthPolling(false);
      }}
    >
      <div className="space-y-4">
        {fbOauthError && (
          <div className="rounded-xl border border-[color-mix(in_srgb,var(--danger)_35%,transparent)] bg-[var(--danger-soft)] px-3.5 py-2.5 text-xs text-[var(--danger)]">
            {fbOauthError}
          </div>
        )}

        <div className="rounded-xl bg-[var(--bg-elevated)] p-3.5 text-xs text-[var(--text-secondary)] space-y-2">
          <p>
            Sign in at freebuff.com. Tesie starts a device-code login and saves the
            resulting auth token for this account.
          </p>
          <div className="flex flex-wrap items-center gap-2 pt-1">
            <Button
              variant="primary"
              size="md"
              onClick={() => void handleStartFreebuffBrowserOAuth()}
            >
              <ExternalLink className="h-4 w-4" />
              Sign In with Freebuff
            </Button>
          </div>
          {fbOauthSession && (
            <div className="rounded-lg bg-[var(--bg-surface)] p-2.5 space-y-1">
              <div className="font-medium text-[var(--text-secondary)]">
                Finish sign-in in the opened window
              </div>
              <a
                href={fbOauthSession.auth_url}
                target="_blank"
                rel="noreferrer"
                className="break-all font-mono text-[11px] text-[var(--accent)] underline"
              >
                {fbOauthSession.auth_url}
              </a>
            </div>
          )}
        </div>

        <form onSubmit={handleImportFreebuffToken} className="space-y-3">
          <div className="text-xs font-medium text-[var(--text-secondary)]">
            Or import an existing Freebuff auth token
          </div>
          <div>
            <label className="mb-1 block text-xs text-[var(--text-muted)]">
              Auth token
            </label>
            <input
              type="password"
              value={fbTokenInput}
              onChange={(e) => setFbTokenInput(e.target.value)}
              placeholder="Paste your freebuff.com auth token..."
              className={INPUT_CLASS}
              autoComplete="off"
            />
          </div>
          <div>
            <label className="mb-1 block text-xs text-[var(--text-muted)]">
              Label (optional)
            </label>
            <input
              type="text"
              value={fbLabelInput}
              onChange={(e) => setFbLabelInput(e.target.value)}
              placeholder="e.g. Freebuff main"
              className={INPUT_CLASS}
              autoComplete="off"
            />
          </div>
          <div className="flex justify-end gap-2 pt-1">
            <Button
              type="button"
              variant="secondary"
              size="md"
              onClick={() => setFbConnectOpen(false)}
            >
              Cancel
            </Button>
            <Button
              type="submit"
              variant="primary"
              size="md"
              disabled={fbImporting || !fbTokenInput.trim()}
            >
              {fbImporting ? "Importing..." : "Import Account"}
            </Button>
          </div>
        </form>
      </div>
    </Modal>
  );

  const freecodeConnectModal = (
    <Modal
      open={fcConnectOpen}
      title="Connect FreeCode"
      maxWidth="max-w-lg"
      onClose={() => {
        setFcConnectOpen(false);
        setFcOauthPolling(false);
      }}
    >
      <div className="space-y-4">
        {fcOauthError && (
          <div className="rounded-xl border border-[color-mix(in_srgb,var(--danger)_35%,transparent)] bg-[var(--danger-soft)] px-3.5 py-2.5 text-xs text-[var(--danger)]">
            {fcOauthError}
          </div>
        )}

        <div className="rounded-xl bg-[var(--bg-elevated)] p-3.5 text-xs text-[var(--text-secondary)] space-y-2">
          <p>
            FreeCode uses an OAuth device flow: Tesie requests a code, you confirm it at{" "}
            <span className="font-mono">freecode.sh/activate</span>, and the account is added with a
            DPoP-bound credential and registered machine identity.
          </p>
          <div className="flex flex-wrap items-center gap-2 pt-1">
            <Button
              variant="primary"
              size="md"
              onClick={() => void handleStartFreecodeBrowserOAuth()}
            >
              <ExternalLink className="h-4 w-4" />
              Sign In with FreeCode
            </Button>
          </div>
          {fcOauthSession && (
            <div className="rounded-lg bg-[var(--bg-surface)] p-2.5 space-y-1">
              <div className="font-medium text-[var(--text-secondary)]">
                Open this URL and confirm the device code
              </div>
              <a
                href={fcOauthSession.auth_url}
                target="_blank"
                rel="noreferrer"
                className="break-all font-mono text-[11px] text-[var(--accent)] underline"
              >
                {fcOauthSession.auth_url}
              </a>
            </div>
          )}
        </div>

        <form onSubmit={handleImportFreecodeToken} className="space-y-3">
          <div className="text-xs font-medium text-[var(--text-secondary)]">
            Or import a desktop credential (<span className="font-mono">fcv3:</span> JSON with refresh token + DPoP key)
          </div>
          <div>
            <label className="mb-1 block text-xs text-[var(--text-muted)]">
              FreeCode credential
            </label>
            <textarea
              value={fcTokenInput}
              onChange={(e) => setFcTokenInput(e.target.value)}
              placeholder='Paste fcv3:{"refreshToken":"fc_rt_...","dpopPrivateJwk":{...}}'
              className={`${INPUT_CLASS} min-h-24 font-mono text-[11px]`}
              autoComplete="off"
            />
          </div>
          <div>
            <label className="mb-1 block text-xs text-[var(--text-muted)]">
              Label (optional)
            </label>
            <input
              type="text"
              value={fcLabelInput}
              onChange={(e) => setFcLabelInput(e.target.value)}
              placeholder="e.g. FreeCode main"
              className={INPUT_CLASS}
              autoComplete="off"
            />
          </div>
          <div className="flex justify-end gap-2 pt-1">
            <Button
              type="button"
              variant="secondary"
              size="md"
              onClick={() => setFcConnectOpen(false)}
            >
              Cancel
            </Button>
            <Button
              type="submit"
              variant="primary"
              size="md"
              disabled={fcImporting || !fcTokenInput.trim()}
            >
              {fcImporting ? "Importing..." : "Import Account"}
            </Button>
          </div>
        </form>
      </div>
    </Modal>
  );

  const codexConnectModal = (
    <Modal
      open={codexConnectOpen}
      title="Connect OpenAI Codex (ChatGPT OAuth)"
      maxWidth="max-w-xl"
      onClose={() => {
        setCodexConnectOpen(false);
        setCodexOauthPolling(false);
      }}
    >
      <div className="space-y-4">
        <SegmentedControl<ConnectTab>
          value={codexConnectTab}
          onChange={(next) => {
            setCodexConnectTab(next);
            setCodexOauthError(null);
          }}
          options={[
            {
              value: "browser",
              label: "Browser Sign-In",
              icon: <ExternalLink className="h-3.5 w-3.5" />,
            },
            {
              value: "callback",
              label: "Paste Callback URL",
              icon: <Link2 className="h-3.5 w-3.5" />,
            },
            {
              value: "token",
              label: "Import Refresh Token",
              icon: <KeyRound className="h-3.5 w-3.5" />,
            },
          ]}
        />

        {codexOauthError && (
          <div className="rounded-xl border border-[color-mix(in_srgb,var(--danger)_35%,transparent)] bg-[var(--danger-soft)] px-3.5 py-2.5 text-xs text-[var(--danger)]">
            {codexOauthError}
          </div>
        )}

        {codexConnectTab === "browser" && (
          <div className="space-y-4">
            <div className="rounded-xl bg-[var(--bg-elevated)] p-3.5 text-xs text-[var(--text-secondary)] space-y-2">
              <p>
                Sign in with your ChatGPT / OpenAI account. Tesie opens OpenAI's authorization
                screen with PKCE flow and catches the callback on localhost:1455.
              </p>
              <div className="flex flex-wrap items-center gap-2 pt-1">
                <Button
                  variant="primary"
                  size="md"
                  onClick={() => void handleStartCodexBrowserOAuth()}
                >
                  <ExternalLink className="h-4 w-4" />
                  Sign In with OpenAI
                </Button>
              </div>
            </div>

            {codexOauthSession && (
              <div className="rounded-xl bg-[var(--bg-elevated)]/65 p-3.5 text-xs space-y-2">
                <div className="flex items-center gap-2 text-[var(--accent)] font-medium">
                  <Loader2 className="h-4 w-4 animate-spin" />
                  <span>Waiting for OpenAI authentication…</span>
                </div>
                <p className="text-[var(--text-muted)] text-[11px]">
                  If the browser window didn't open automatically, click this authorization URL:
                </p>
                <a
                  href={codexOauthSession.auth_url}
                  target="_blank"
                  rel="noreferrer"
                  className="block truncate font-mono text-[11px] text-[var(--accent)] underline"
                >
                  {codexOauthSession.auth_url}
                </a>
              </div>
            )}
          </div>
        )}

        {codexConnectTab === "callback" && (
          <form onSubmit={handleCompleteCodexManualCallback} className="space-y-4">
            <div className="rounded-xl bg-[var(--bg-elevated)] p-3.5 text-xs text-[var(--text-secondary)]">
              If the local port (1455) was unreachable or you are on a remote server, paste the full callback URL from your browser address bar after signing in:
            </div>
            <div>
              <label className="block text-xs font-medium text-[var(--text-secondary)] mb-1">
                Callback URL / Authorization Code
              </label>
              <input
                type="text"
                value={codexCallbackInput}
                onChange={(e) => setCodexCallbackInput(e.target.value)}
                placeholder="http://localhost:1455/auth/callback?code=...&state=..."
                className={INPUT_CLASS}
                required
              />
            </div>
            <div className="flex justify-end gap-2">
              <Button
                variant="secondary"
                size="md"
                type="button"
                onClick={() => setCodexConnectOpen(false)}
              >
                Cancel
              </Button>
              <Button
                variant="primary"
                size="md"
                type="submit"
                disabled={codexCompletingCallback || !codexCallbackInput.trim()}
              >
                {codexCompletingCallback ? (
                  <>
                    <Loader2 className="h-4 w-4 animate-spin" />
                    Exchanging…
                  </>
                ) : (
                  "Complete Connection"
                )}
              </Button>
            </div>
          </form>
        )}

        {codexConnectTab === "token" && (
          <form onSubmit={handleImportCodexTokenSubmit} className="space-y-4">
            <div className="rounded-xl bg-[var(--bg-elevated)] p-3.5 text-xs text-[var(--text-secondary)]">
              Import an existing OpenAI Codex / ChatGPT refresh token directly. Tesie will exchange it for access tokens and configure auto-refresh.
            </div>
            <div>
              <label className="block text-xs font-medium text-[var(--text-secondary)] mb-1">
                Account Name / Label (Optional)
              </label>
              <input
                type="text"
                value={codexImportLabel}
                onChange={(e) => setCodexImportLabel(e.target.value)}
                placeholder="e.g. My ChatGPT Plus"
                className={INPUT_CLASS}
              />
            </div>
            <div>
              <label className="block text-xs font-medium text-[var(--text-secondary)] mb-1">
                Email Hint (Optional)
              </label>
              <input
                type="email"
                value={codexImportEmailHint}
                onChange={(e) => setCodexImportEmailHint(e.target.value)}
                placeholder="e.g. user@example.com"
                className={INPUT_CLASS}
              />
            </div>
            <div>
              <label className="block text-xs font-medium text-[var(--text-secondary)] mb-1">
                Refresh Token
              </label>
              <textarea
                value={codexImportRefreshToken}
                onChange={(e) => setCodexImportRefreshToken(e.target.value)}
                placeholder="Paste your Codex refresh token here..."
                rows={4}
                className={`${INPUT_CLASS} font-mono text-xs resize-none`}
                required
              />
            </div>
            <div className="flex justify-end gap-2">
              <Button
                variant="secondary"
                size="md"
                type="button"
                onClick={() => setCodexConnectOpen(false)}
              >
                Cancel
              </Button>
              <Button
                variant="primary"
                size="md"
                type="submit"
                disabled={codexImportingToken || !codexImportRefreshToken.trim()}
              >
                {codexImportingToken ? (
                  <>
                    <Loader2 className="h-4 w-4 animate-spin" />
                    Importing…
                  </>
                ) : (
                  "Import Codex Account"
                )}
              </Button>
            </div>
          </form>
        )}
      </div>
    </Modal>
  );

  // ================= PROVIDERS DIRECTORY (NO PROVIDER SELECTED YET) =================
  if (!activeProvider) {
    return (
      <>
        <div className="space-y-4 animate-tab-switch">
          <div className="tr-surface-card flex flex-wrap items-center justify-between gap-3 rounded-2xl px-5 py-3.5">
            <div className="min-w-0">
              <div className="text-sm font-semibold text-[var(--text-primary)]">
                Configured Providers ({providers.length})
              </div>
              <div className="text-xs text-[var(--text-muted)]">
                Select a provider to manage routing strategies, proxy slices, credentials, or
                compatible custom endpoints.
              </div>
            </div>
            {onCreateCustomProvider && (
              <Button variant="primary" size="sm" onClick={openNewCustomModal}>
                <Plus className="h-4 w-4" />
                Add Custom Provider
              </Button>
            )}
          </div>

          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3">
            {providers.map((prov) => {
              const isAg = prov.id === "antigravity";
              const isOa = prov.id === "openai";
              const isCodex = prov.id === "codex";
              const isFreebuffCard = prov.id === "freebuff";
              const isFreecodeCard = prov.id === "freecode";
              const isCustomProv = Boolean(prov.is_custom);
              const readyUnits = prov.active_units;
              const totalUnits = prov.total_units;
              const stratLabel = routingStrategyLabel(
                prov.config.routing_strategy ?? prov.routing_strategy ?? prov.selection_strategy,
              );
              return (
                <div
                  key={prov.id}
                  className={`tr-surface-card group flex flex-col justify-between gap-4 rounded-2xl p-5 text-left transition-[background-color,opacity] duration-150 hover:bg-[var(--bg-elevated)]/70 ${
                    !prov.config.enabled ? "opacity-75" : ""
                  }`}
                >
                  <div className="flex items-start justify-between gap-3">
                    <button
                      type="button"
                      onClick={() => chooseProvider(prov.id)}
                      className="flex min-w-0 flex-1 items-center gap-3.5 text-left focus:outline-none"
                    >
                      <ProviderIcon
                        src={prov.favicon_url || prov.logo}
                        name={prov.name}
                        color={prov.color}
                        size={44}
                      />
                      <div className="min-w-0">
                        <div className="flex flex-wrap items-center gap-2">
                          <span className="truncate text-base font-semibold text-[var(--text-primary)] transition-colors group-hover:text-[var(--accent)]">
                            {prov.name}
                          </span>
                          <span className="font-mono text-xs text-[var(--text-muted)]">
                            {prov.prefix}/*
                          </span>
                        </div>
                        <div className="mt-0.5 truncate text-xs text-[var(--text-muted)]">
                          {isAg
                            ? `Cloud Code OAuth · ${stratLabel}`
                            : isCodex
                              ? `ChatGPT OAuth · ${stratLabel}`
                              : isFreebuffCard
                                ? `Freebuff Sign-In · ${stratLabel}`
                              : isFreecodeCard
                                ? `FreeCode OAuth · ${stratLabel}`
                              : isOa
                                ? `API Key Pool · ${stratLabel}`
                                : isCustomProv
                                  ? `${(prov.protocol || "openai").toUpperCase()} (${prov.api_type || "chat"}) · ${stratLabel}`
                                  : `Anonymous Free Pool · ${stratLabel}`}
                        </div>
                      </div>
                    </button>

                    <ToggleSwitch
                      checked={Boolean(prov.config.enabled)}
                      disabled={togglingProviderId === prov.id}
                      onChange={(next) => void handleToggleProviderEnabled(prov, next)}
                      ariaLabel={`${prov.config.enabled ? "Disable" : "Enable"} ${prov.name}`}
                      title={
                        prov.config.enabled
                          ? `Disable ${prov.name} (hides from Live Routing Topology)`
                          : `Enable ${prov.name}`
                      }
                    />
                  </div>

                  <button
                    type="button"
                    onClick={() => chooseProvider(prov.id)}
                    className="flex w-full items-center justify-between pt-2 text-left text-[13px] tabular-nums focus:outline-none"
                  >
                    <div>
                      {!prov.config.enabled ? (
                        <StatusPill tone="neutral">Disabled</StatusPill>
                      ) : isAg || isCodex || isFreebuffCard || isFreecodeCard ? (
                        totalUnits === 0 ? (
                          <StatusPill tone="neutral">No accounts</StatusPill>
                        ) : readyUnits > 0 ? (
                          <StatusPill tone="success" dot>
                            {readyUnits}/{totalUnits} ready
                          </StatusPill>
                        ) : (
                          <StatusPill tone="warning" dot>
                            {totalUnits} cooling
                          </StatusPill>
                        )
                      ) : isOa ? (
                        totalUnits === 0 ? (
                          <StatusPill tone="warning" dot>No API keys</StatusPill>
                        ) : readyUnits > 0 ? (
                          <StatusPill tone="success" dot>
                            {readyUnits}/{totalUnits} {totalUnits === 1 ? "key" : "keys"} ready
                          </StatusPill>
                        ) : (
                          <StatusPill tone="warning" dot>
                            {totalUnits} cooling
                          </StatusPill>
                        )
                      ) : isCustomProv ? (
                        <StatusPill tone={totalUnits > 0 ? "success" : "warning"} dot>
                          {totalUnits} {totalUnits === 1 ? "key" : "keys"} &middot;{" "}
                          {proxyModeLabel(
                            prov.config.proxy_mode,
                            prov.config.selected_proxy_ids?.length,
                          )}
                        </StatusPill>
                      ) : prov.config.proxy_mode === "direct" ? (
                        <StatusPill tone="warning" dot>
                          Direct host
                        </StatusPill>
                      ) : prov.healthy_proxies > 0 ? (
                        <StatusPill tone="success" dot>
                          {prov.healthy_proxies} proxies ready
                        </StatusPill>
                      ) : (
                        <StatusPill tone="warning" dot>
                          Direct fallback
                        </StatusPill>
                      )}
                    </div>

                    <span className="inline-flex items-center gap-1 text-[var(--text-muted)] transition-colors group-hover:text-[var(--accent)]">
                      <span>{prov.models.length} models</span>
                      <ArrowRight className="h-4 w-4 transition-transform group-hover:translate-x-0.5" />
                    </span>
                  </button>
                </div>
              );
            })}
          </div>
        </div>

        {customProviderModal}
        {openAiKeyModal}
        {codexConnectModal}
        {freebuffConnectModal}
        {freecodeConnectModal}
      </>
    );
  }

  const isAntigravity = activeProvider.id === "antigravity";
  const isOpenAi = activeProvider.id === "openai";
  const isCodex = activeProvider.id === "codex";
  const isFreebuff = activeProvider.id === "freebuff";
  const isFreecode = activeProvider.id === "freecode";
  const isCustom = Boolean(activeProvider.is_custom);
  const currentRoutingStrategy = normalizeStrategyUi(
    activeProvider.config.routing_strategy ??
      activeProvider.routing_strategy ??
      activeProvider.selection_strategy,
    activeProvider.id,
  );
  const currentStickyRequests =
    activeProvider.config.routing_sticky_requests ??
    activeProvider.routing_sticky_requests ??
    1;
  const currentTestResult = testResults[activeProvider.id] ?? null;

  function copyText(id: string, val: string) {
    void navigator.clipboard.writeText(val);
    setCopiedId(id);
    setTimeout(() => setCopiedId((cur) => (cur === id ? null : cur)), 1500);
  }

  async function handleRunTest() {
    if (!activeProvider) return;
    setTestingProvider(true);
    try {
      const res = await onTestProvider(activeProvider.id);
      setTestResults((prev) => ({ ...prev, [activeProvider.id]: res }));
    } finally {
      setTestingProvider(false);
    }
  }

  async function handleManualQuotaRefresh() {
    setSyncingQuotas(true);
    try {
      await onRefreshQuotas();
    } finally {
      setSyncingQuotas(false);
    }
  }

  async function handleSaveConfig(e: React.FormEvent) {
    e.preventDefault();
    if (!activeProvider) return;
    setSavingCfg(true);
    try {
      const payload: UpdateProviderConfigPayload = {
        proxy_mode: proxySelection.proxyMode,
        selected_proxy_ids:
          proxySelection.proxyMode === "selected"
            ? proxySelection.selectedProxyIds
            : [],
      };
      if (!isAntigravity && !isCustom && !isOpenAi && !isCodex) {
        payload.window_duration_ms = Math.max(1, Number(winMinutes) || 60) * 60_000;
        payload.max_requests_per_window = maxReqs.trim() ? Number(maxReqs) : null;
        payload.max_tokens_per_window = maxToks.trim() ? Number(maxToks) : null;
        payload.session_ttl_ms = Math.max(1, Number(sessionTtlHours) || 4) * 3_600_000;
        // 0 clears back to the engine default (backend treats it as "auto").
        payload.max_attempts = maxAttempts.trim() ? Number(maxAttempts) : 0;
      }
      await onUpdateProviderConfig(activeProvider.id, payload);
    } finally {
      setSavingCfg(false);
    }
  }

  function openConnectModal() {
    openedAccountsSigRef.current = accountsSig;
    setOauthError(null);
    setOauthSession(null);
    setOauthPolling(false);
    setConnectOpen(true);
  }

  async function handleStartBrowserOAuth() {
    setOauthError(null);
    openedAccountsSigRef.current = accountsSig;
    // Open popup synchronously on click gesture so browser popup blockers never suppress Google OAuth
    const popup = window.open("about:blank", "_blank");
    oauthPopupRef.current = popup;
    try {
      const flow = await onStartAntigravityOAuth();
      setOauthSession(flow);
      setOauthPolling(true);
      if (popup && !popup.closed) {
        popup.location.href = flow.auth_url;
      } else {
        oauthPopupRef.current = window.open(flow.auth_url, "_blank");
      }
    } catch (err) {
      try {
        popup?.close();
      } catch {
        // ignore
      }
      oauthPopupRef.current = null;
      setOauthError(err instanceof Error ? err.message : "Failed to start Google OAuth");
    }
  }

  async function handleCompleteManualCallback(e: React.FormEvent) {
    e.preventDefault();
    if (!callbackInput.trim()) return;
    setCompletingCallback(true);
    setOauthError(null);
    try {
      await onCompleteAntigravityOAuth({
        callback_url: callbackInput.trim(),
        redirect_uri: oauthSession?.redirect_uri,
      });
      setCallbackInput("");
      setOauthPolling(false);
      setOauthSession(null);
      setConnectOpen(false);
    } catch (err) {
      setOauthError(err instanceof Error ? err.message : "OAuth code exchange failed");
    } finally {
      setCompletingCallback(false);
    }
  }

  async function handleImportTokenSubmit(e: React.FormEvent) {
    e.preventDefault();
    if (!importRefreshToken.trim()) return;
    setImportingToken(true);
    setOauthError(null);
    try {
      await onImportAntigravityAccount({
        name: importName.trim() || undefined,
        email: importEmail.trim() || undefined,
        refresh_token: importRefreshToken.trim(),
        project_id: importProjectId.trim() || undefined,
      });
      setImportName("");
      setImportEmail("");
      setImportRefreshToken("");
      setImportProjectId("");
      setConnectOpen(false);
    } catch (err) {
      setOauthError(err instanceof Error ? err.message : "Refresh token import failed");
    } finally {
      setImportingToken(false);
    }
  }

  async function handleRefreshAllAg() {
    setRefreshingAllAg(true);
    try {
      await onRefreshAntigravityQuotas();
    } finally {
      setRefreshingAllAg(false);
    }
  }

  async function handleRefreshOneAg(id: string) {
    setRefreshingAccountId(id);
    try {
      await onRefreshSingleAntigravityQuota(id);
    } finally {
      setRefreshingAccountId(null);
    }
  }

  const isProbingLive = Boolean(probingQuotas || quotaProbeStatus?.probe_running);

  function handleChangeModelsView(next: "table" | "card") {
    setModelsViewMode(next);
    try {
      localStorage.setItem("tesie_provider_models_view", next);
    } catch {
      // ignore
    }
  }

  return (
    <div className="space-y-5 animate-tab-switch">
      {/* Unified Subpage Header Card (Breadcrumb + Identity + Actions + Probe Controls) */}
      <section className="tr-surface-card overflow-hidden rounded-2xl">
        <div className="flex flex-wrap items-center justify-between gap-4 px-5 py-4">
          <div className="flex min-w-0 items-center gap-3.5">
            <button
              type="button"
              onClick={() => chooseProvider(null)}
              className="rounded-lg bg-[var(--bg-elevated)] p-2 text-[var(--text-secondary)] transition-colors hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
              title="Back to Providers"
              aria-label="Back to Providers"
            >
              <ArrowLeft className="h-4 w-4" />
            </button>
            <ProviderIcon
              src={activeProvider.favicon_url || activeProvider.logo}
              name={activeProvider.name}
              color={activeProvider.color}
              size={40}
            />
            <div className="min-w-0">
              <div className="flex flex-wrap items-center gap-2">
                <h2 className="text-base font-semibold text-[var(--text-primary)]">
                  {activeProvider.name}
                </h2>
                <span className="font-mono text-[11px] text-[var(--text-muted)]">
                  {activeProvider.prefix}/*
                </span>
                {!activeProvider.config.enabled ? (
                  <StatusPill tone="neutral">Disabled</StatusPill>
                ) : isAntigravity ? (
                  accounts.length === 0 ? (
                    <StatusPill tone="warning" dot>
                      Connect account
                    </StatusPill>
                  ) : (
                    <StatusPill tone="success" dot>
                      {accounts.filter((a) => a.enabled && a.status === "ready").length}/
                      {accounts.length} accounts ready
                    </StatusPill>
                  )
                ) : isCodex ? (
                  codexAccounts.length === 0 ? (
                    <StatusPill tone="warning" dot>
                      Connect account
                    </StatusPill>
                  ) : (
                    <StatusPill tone="success" dot>
                      {readyCodexAccounts}/{codexAccounts.length} accounts ready
                    </StatusPill>
                  )
                ) : isOpenAi ? (
                  (activeProvider.connections?.length ?? 0) === 0 ? (
                    <StatusPill tone="warning" dot>
                      Add API key
                    </StatusPill>
                  ) : (
                    <StatusPill
                      tone={activeProvider.active_units > 0 ? "success" : "warning"}
                      dot
                    >
                      {activeProvider.active_units}/{activeProvider.total_units}{" "}
                      {activeProvider.total_units === 1 ? "key" : "keys"} ready
                    </StatusPill>
                  )
                ) : isCustom ? (
                  <StatusPill
                    tone={activeProvider.active_units > 0 ? "success" : "warning"}
                    dot
                  >
                    {activeProvider.active_units}{" "}
                    {activeProvider.active_units === 1 ? "API key" : "API keys"}
                  </StatusPill>
                ) : activeProvider.config.proxy_mode === "direct" ? (
                  <StatusPill tone="warning" dot>
                    Direct
                  </StatusPill>
                ) : activeProvider.healthy_proxies > 0 ? (
                  <StatusPill tone="success" dot>
                    {activeProvider.healthy_proxies} proxies healthy
                  </StatusPill>
                ) : (
                  <StatusPill tone="danger" dot>
                    No healthy proxies
                  </StatusPill>
                )}
              </div>
              <p className="mt-0.5 truncate text-xs text-[var(--text-muted)]">
                {activeProvider.description}
              </p>
            </div>
          </div>

          <div className="flex flex-wrap items-center gap-3">
            <div className="rounded-lg bg-[var(--bg-elevated)]/70 px-2.5 py-1.5">
              <ToggleSwitch
                checked={Boolean(activeProvider.config.enabled)}
                disabled={togglingProviderId === activeProvider.id}
                onChange={(next) => void handleToggleProviderEnabled(activeProvider, next)}
                ariaLabel={`${activeProvider.config.enabled ? "Disable" : "Enable"} ${activeProvider.name}`}
                label={activeProvider.config.enabled ? "Enabled" : "Disabled"}
              />
            </div>
            {isAntigravity && (
              <Button variant="primary" size="sm" onClick={openConnectModal}>
                <Plus className="h-3.5 w-3.5" />
                Connect Google Account
              </Button>
            )}
            {isCodex && (
              <Button variant="primary" size="sm" onClick={openCodexConnectModal}>
                <Plus className="h-3.5 w-3.5" />
                Connect Account
              </Button>
            )}
            {isFreebuff && (
              <Button variant="primary" size="sm" onClick={openFreebuffConnectModal}>
                <Plus className="h-3.5 w-3.5" />
                Connect Account
              </Button>
            )}
            {isFreecode && (
              <Button variant="primary" size="sm" onClick={openFreecodeConnectModal}>
                <Plus className="h-3.5 w-3.5" />
                Connect Account
              </Button>
            )}
            {isOpenAi && (
              <Button
                variant="primary"
                size="sm"
                onClick={() => {
                  setOpenAiKeyError(null);
                  setOpenAiKeyModalOpen(true);
                }}
              >
                <Plus className="h-3.5 w-3.5" />
                Add API Key
              </Button>
            )}
            {isCustom && activeProvider.custom_provider && (
              <>
                <Button
                  variant="secondary"
                  size="sm"
                  onClick={() => openEditCustomModal(activeProvider)}
                >
                  <Pencil className="h-3.5 w-3.5" />
                  Edit
                </Button>
                {onRefreshCustomFavicon && (
                  <Button
                    variant="secondary"
                    size="sm"
                    disabled={refreshingSubpageIcon}
                    onClick={async () => {
                      setRefreshingSubpageIcon(true);
                      try {
                        await onRefreshCustomFavicon(activeProvider.id);
                      } finally {
                        setRefreshingSubpageIcon(false);
                      }
                    }}
                    title="Re-fetch website favicon from Base URL"
                  >
                    <Globe
                      className={`h-3.5 w-3.5 ${refreshingSubpageIcon ? "animate-spin" : ""}`}
                    />
                    Refresh Icon
                  </Button>
                )}
                {onDeleteCustomProvider && (
                  <Button
                    variant="secondary"
                    size="sm"
                    onClick={async () => {
                      await onDeleteCustomProvider(activeProvider.id, activeProvider.name);
                      chooseProvider(null);
                    }}
                  >
                    <Trash2 className="h-3.5 w-3.5 text-[var(--danger)]" />
                    Delete
                  </Button>
                )}
              </>
            )}
            {onFetchCustomModels &&
              (isCustom ||
                activeProvider.id === "opencode" ||
                activeProvider.id === "ovh" ||
                activeProvider.id === "kilocode" ||
                activeProvider.id === "freecode") && (
                <Button
                  variant="secondary"
                  size="sm"
                  disabled={fetchingSubpageModels}
                  onClick={async () => {
                    setFetchingSubpageModels(true);
                    try {
                      await onFetchCustomModels(activeProvider.id);
                    } finally {
                      setFetchingSubpageModels(false);
                    }
                  }}
                  title={`Fetch latest live model catalog for ${activeProvider.name}`}
                >
                  {fetchingSubpageModels ? (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  ) : (
                    <Sparkles className="h-3.5 w-3.5" />
                  )}
                  Fetch /models
                </Button>
              )}
            {!isCustom && (!isAntigravity || accounts.length > 0) && (
              <Button
                variant="secondary"
                size="sm"
                onClick={() => onOpenQuotaTracker(activeProvider.id)}
              >
                <Gauge className="h-3.5 w-3.5" />
                Quota tracker
              </Button>
            )}
            <Button
              variant="secondary"
              size="sm"
              disabled={testingProvider}
              onClick={() => void handleRunTest()}
            >
              <Zap className="h-3.5 w-3.5" />
              {testingProvider ? "Testing…" : "Test"}
            </Button>
            <Button
              variant={activeProvider.config.enabled ? "secondary" : "primary"}
              size="sm"
              onClick={() =>
                void onUpdateProviderConfig(activeProvider.id, {
                  enabled: !activeProvider.config.enabled,
                })
              }
            >
              {activeProvider.config.enabled ? "Disable" : "Enable"}
            </Button>
          </div>
        </div>

        {currentTestResult && (
          <div
            className={`mx-5 mb-2.5 rounded-xl px-4 py-2 text-xs ${
              currentTestResult.ok
                ? "bg-[var(--success-soft)]/50 text-[var(--success)]"
                : "bg-[var(--danger-soft)]/50 text-[var(--danger)]"
            }`}
          >
            {currentTestResult.message}
          </div>
        )}

        {/* Quiet Inline Strategy Summary + Probe Controls */}
        <div className="mx-5 mb-4 flex flex-wrap items-center justify-between gap-3 rounded-xl bg-[var(--bg-elevated)]/55 px-4 py-2.5">
          <div className="text-xs text-[var(--text-muted)] tabular-nums">
            {isCodex ? (
              <span>
                <span className="font-medium text-[var(--text-secondary)]">
                  {routingStrategyLabel(currentRoutingStrategy)}
                </span>{" "}
                &middot; ChatGPT OAuth Pool ({codexAccounts.length} accounts) &middot; Responses Stream
              </span>
            ) : isFreebuff ? (
              <span>
                <span className="font-medium text-[var(--text-secondary)]">
                  {routingStrategyLabel(currentRoutingStrategy)}
                </span>{" "}
                &middot; Freebuff Pool ({freebuffAccts.length} accounts) &middot; OpenAI Chat Format
              </span>
            ) : isFreecode ? (
              <span>
                <span className="font-medium text-[var(--text-secondary)]">
                  {routingStrategyLabel(currentRoutingStrategy)}
                </span>{" "}
                &middot; FreeCode Pool ({freecodeAccts.length} accounts) &middot; Anthropic Messages Format
              </span>
            ) : isOpenAi ? (
              <span>
                <span className="font-medium text-[var(--text-secondary)]">
                  {routingStrategyLabel(currentRoutingStrategy)}
                </span>{" "}
                &middot; Multi-key Pool ({activeProvider.connections?.length ?? 0} keys) &middot; OpenAI Chat Format
              </span>
            ) : isCustom && activeProvider.custom_provider ? (
              <span>
                <span className="font-medium text-[var(--text-secondary)]">
                  {routingStrategyLabel(currentRoutingStrategy)}
                </span>{" "}
                &middot; {activeProvider.custom_provider.protocol.toUpperCase()}{" "}
                ({activeProvider.custom_provider.api_type}) &middot;{" "}
                <code className="font-mono">{activeProvider.custom_provider.base_url}</code>
              </span>
            ) : isAntigravity ? (
              <span>
                <span className="font-medium text-[var(--text-secondary)]">
                  {routingStrategyLabel(currentRoutingStrategy)}
                </span>{" "}
                &middot; {smartSplitPreview.sliceText}
              </span>
            ) : (
              <span>
                <span className="font-medium text-[var(--text-secondary)]">
                  {routingStrategyLabel(currentRoutingStrategy)}
                </span>{" "}
                &middot; {activeProvider.proxy_test_interval_sec}s TesieCore health &middot;{" "}
                <span className="font-mono text-[var(--success)]">{activeQuotas}</span> ready
                {coolingQuotas > 0 && (
                  <>
                    {" / "}
                    <span className="font-mono text-[var(--warning)]">{coolingQuotas}</span> queued
                  </>
                )}
              </span>
            )}
          </div>

          <div className="flex flex-wrap items-center gap-3">
            {!isAntigravity && (
              <div
                className="flex items-center gap-1.5 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-1 text-xs"
                title="Default reasoning effort sent to upstream when client does not specify it"
              >
                <Brain className="h-3.5 w-3.5 text-[var(--warning)]" />
                <span className="font-medium text-[var(--text-muted)]">Reasoning:</span>
                <select
                  aria-label="Provider default reasoning effort"
                  value={currentThinkingLevel}
                  onChange={(e) =>
                    void onUpdateProviderConfig(activeProvider.id, {
                      thinking_level: e.target.value,
                    })
                  }
                  className="bg-transparent font-medium text-[var(--text-primary)] outline-none cursor-pointer"
                >
                  <option value="auto">Auto (client default)</option>
                  <option value="none">None (disable thinking)</option>
                  <option value="minimal">Minimal</option>
                  <option value="low">Low</option>
                  <option value="medium">Medium</option>
                  <option value="high">High</option>
                  <option value="xhigh">X-High</option>
                  <option value="max">Max</option>
                </select>
              </div>
            )}

            {!isCustom && !isOpenAi && !isCodex && !isFreebuff && !isFreecode && (
              <ProbeSettingsBar
                compact
                providerId={activeProvider.id}
                providerName={activeProvider.name}
                probeEnabled={activeProvider.config.probe_enabled ?? true}
                probeIntervalSec={activeProvider.config.probe_interval_sec ?? 30}
                onUpdateConfig={(patch) => onUpdateProviderConfig(activeProvider.id, patch)}
                onManualProbe={
                  isAntigravity
                    ? accounts.length > 0
                      ? () => void handleRefreshAllAg()
                      : undefined
                    : () =>
                        void (onProbeQuotasNow ? onProbeQuotasNow() : handleManualQuotaRefresh())
                }
                probing={isAntigravity ? refreshingAllAg : syncingQuotas || isProbingLive}
                lastProbeAt={
                  isAntigravity
                    ? accounts[0]?.quota?.fetched_at ?? null
                    : quotaProbeStatus?.last_probe_at ?? lastQuotaSyncAt
                }
                nowMs={nowMs}
              />
            )}
          </div>
        </div>
      </section>

      {/* Antigravity Connected Accounts & Smart Proxy Distribution */}
      {isAntigravity && (
        <section className="space-y-3.5">
          <div className="tr-surface-card flex flex-wrap items-center justify-between gap-3 rounded-2xl px-5 py-3.5">
            <div className="min-w-0">
              <h3 className="text-[15px] font-semibold tracking-tight text-[var(--text-primary)]">
                Antigravity Accounts ({accounts.length})
              </h3>
              <p className="mt-0.5 text-xs text-[var(--text-muted)]">
                {smartSplitPreview.sliceText}
              </p>
            </div>
            <div className="flex flex-wrap items-center gap-2">
              {accounts.length > 0 && (
                <Button
                  variant="secondary"
                  size="sm"
                  disabled={refreshingAllAg}
                  onClick={() => void handleRefreshAllAg()}
                >
                  <RefreshCw
                    className={`h-3.5 w-3.5 ${refreshingAllAg ? "animate-spin" : ""}`}
                  />
                  Refresh quotas
                </Button>
              )}
              <Button variant="primary" size="sm" onClick={openConnectModal}>
                <Plus className="h-4 w-4" />
                Connect Account
              </Button>
            </div>
          </div>

          {accounts.length === 0 ? (
            <div className="tr-surface-card rounded-2xl p-6">
              <EmptyState
                icon={<UserCheck className="h-6 w-6" />}
                title="No Antigravity accounts connected yet"
                description="Sign in with Google OAuth (or import a refresh token) to unlock Cloud Code Gemini, Claude 4.6, and GPT-OSS models with automatic per-account proxy isolation."
                action={
                  <Button variant="primary" size="md" onClick={openConnectModal}>
                    <Plus className="h-4 w-4" />
                    Connect First Google Account
                  </Button>
                }
              />
            </div>
          ) : (
            <div className="grid grid-cols-1 gap-3.5 xl:grid-cols-2">
              {accounts.map((acct, idx) => {
                const isBanned =
                  acct.status === "banned" ||
                  (!!acct.last_error &&
                    /violation of terms|disabled in this account|account_disabled_tos/i.test(
                      acct.last_error,
                    ));
                const cooling =
                  acct.enabled &&
                  !isBanned &&
                  acct.status === "cooldown" &&
                  !!acct.cooldown_until &&
                  acct.cooldown_until > nowMs;
                const part = acct.partition;
                const assigned = part?.assigned_proxies ?? [];
                const primaryPx = part?.primary_proxy ?? null;
                const firstNode = assigned[0]?.name;
                const lastNode = assigned[assigned.length - 1]?.name;
                const availableModels = (acct.quota?.models ?? []).filter(
                  (m) => m.unlocked !== false,
                );
                const cooldownMap = new Map(
                  (acct.model_cooldowns ?? []).map((mc) => [mc.model, mc]),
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
                    <div className="flex flex-col sm:flex-row sm:items-start justify-between gap-3 sm:pr-48">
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
                        {cooling && (
                          <button
                            type="button"
                            onClick={() => void onUpdateAccountConnection(acct.id, { reset_cooldown: true })}
                            className="inline-flex items-center gap-1.5 rounded-lg border border-amber-500/30 bg-amber-500/10 px-2.5 py-1 text-xs font-medium text-amber-400 hover:bg-amber-500/20 transition-colors"
                            title="Clear account cooldown"
                          >
                            <RotateCcw className="h-3.5 w-3.5" />
                            <span>Reset</span>
                          </button>
                        )}

                        <button
                          type="button"
                          disabled={refreshingAccountId === acct.id}
                          onClick={() => void handleRefreshOneAg(acct.id)}
                          className="inline-flex items-center justify-center rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)] p-1.5 text-[var(--text-secondary)] hover:border-[var(--border-strong)] hover:text-[var(--text-primary)] transition-colors disabled:opacity-45"
                          title="Sync quotas for this account"
                          aria-label="Sync quotas"
                        >
                          <RefreshCw className={`h-3.5 w-3.5 ${refreshingAccountId === acct.id ? "animate-spin text-[var(--accent)]" : ""}`} />
                        </button>

                        <button
                          type="button"
                          onClick={() => void onUpdateAccountConnection(acct.id, { enabled: !acct.enabled })}
                          className={`inline-flex items-center gap-1 rounded-lg border px-2.5 py-1 text-xs font-medium transition-colors ${
                            acct.enabled
                              ? "border-[var(--border-subtle)] bg-[var(--bg-elevated)] text-[var(--text-secondary)] hover:text-[var(--text-primary)] hover:border-[var(--border-strong)]"
                              : "border-blue-500/30 bg-blue-500/10 text-blue-400 hover:bg-blue-500/20"
                          }`}
                        >
                          {acct.enabled ? "Disable" : "Enable"}
                        </button>

                        <button
                          type="button"
                          onClick={() => void onDeleteAccountConnection(acct.id, acct.email || acct.name)}
                          className="inline-flex items-center justify-center rounded-lg border border-transparent p-1.5 text-[var(--text-muted)] hover:border-rose-500/30 hover:bg-rose-500/10 hover:text-rose-400 transition-colors"
                          title="Remove account"
                          aria-label="Remove account"
                        >
                          <Trash2 className="h-3.5 w-3.5" />
                        </button>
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
                            const chipCaps = getModelCapabilities(mq.model, modelsEntryMap.get(mq.model.toLowerCase()));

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
                    {(part?.shared_warning || acct.last_error) && (
                      <div className="space-y-1.5 pt-1">
                        {part?.shared_warning && (
                          <div className="flex items-center gap-2 rounded-lg border border-amber-500/25 bg-amber-500/10 px-3 py-1.5 text-xs text-amber-400">
                            <AlertTriangle className="h-3.5 w-3.5 shrink-0" />
                            <span>Shared proxy IP — add more proxies for strict 1:1 isolation.</span>
                          </div>
                        )}
                        {acct.last_error && (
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
                        )}
                      </div>
                    )}
                  </article>
                );
              })}
            </div>
          )}
        </section>
      )}

      {isFreebuff && (
        <section className="space-y-3.5">
          <div className="tr-surface-card flex flex-wrap items-center justify-between gap-3 rounded-2xl px-5 py-3.5">
            <div className="min-w-0">
              <h3 className="text-[15px] font-semibold tracking-tight text-[var(--text-primary)]">
                Connected Freebuff Accounts ({freebuffAccts.length})
              </h3>
              <p className="mt-0.5 text-xs text-[var(--text-muted)]">
                Multi-account Freebuff pooling with 5 daily limited sessions per account and{" "}
                {currentRoutingStrategy} load balancing.
              </p>
            </div>
            <div className="flex flex-wrap items-center gap-2">
              <Button
                variant="secondary"
                size="sm"
                onClick={() => onOpenQuotaTracker("freebuff")}
              >
                <Gauge className="h-4 w-4" />
                Quota Tracker
              </Button>
              {onRefreshFreebuffQuotas && freebuffAccts.length > 0 && (
                <Button
                  variant="secondary"
                  size="sm"
                  onClick={() => void onRefreshFreebuffQuotas()}
                >
                  <RefreshCw className="h-4 w-4" />
                  Refresh Quotas
                </Button>
              )}
              <Button variant="primary" size="sm" onClick={openFreebuffConnectModal}>
                <Plus className="h-4 w-4" />
                Connect Account
              </Button>
            </div>
          </div>

          <div className="rounded-2xl border border-amber-500/35 bg-amber-500/10 px-4 py-3 text-xs leading-relaxed text-amber-200">
            <div className="flex items-start gap-2.5">
              <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0 text-amber-400" />
              <div>
                <span className="font-semibold text-amber-300">Official-client-only risk notice:</span>{" "}
                Freebuff restricts <strong>free mode</strong> to its official clients (CLI, Desktop, and freebuff.com)
                and issues account strikes for third-party clients, harnesses, or proxies — 5 strikes suspend the
                account. To protect your account, Tesie automatically pauses an account and returns HTTP 403 if
                upstream emits <code className="rounded bg-black/25 px-1 py-0.5 font-mono text-[11px]">third_party_client_warning</code>.
                For external coding CLIs, use Freebuff&apos;s official clients or paid API instead.
              </div>
            </div>
          </div>

          {freebuffAccts.length === 0 ? (
            <div className="tr-surface-card rounded-2xl p-6">
              <EmptyState
                icon={<Bot className="h-6 w-6" />}
                title="No Freebuff accounts connected yet"
                description="Sign in with freebuff.com via device-code OAuth or import an auth token to use DeepSeek V4.1, Solar, GPT-6, Muse Spark, and Claude Haiku models."
                action={
                  <Button variant="primary" size="md" onClick={openFreebuffConnectModal}>
                    <Plus className="h-4 w-4" />
                    Connect First Freebuff Account
                  </Button>
                }
              />
            </div>
          ) : (
            <div className="grid grid-cols-1 gap-3.5 xl:grid-cols-2">
              {freebuffAccts.map((acct) => {
                const cooling = acct.cooldown_until && acct.cooldown_until > nowMs;
                return (
                  <div
                    key={acct.id}
                    className="tr-surface-card relative flex flex-col justify-between gap-4 overflow-hidden rounded-2xl p-5 transition-colors"
                  >
                    {cooling && (
                      <div className="absolute top-0 right-0 z-10 flex items-center gap-1.5 rounded-bl-xl border-b border-l border-amber-500/35 bg-amber-500/15 px-3 py-1 font-mono text-[11px] font-semibold text-amber-400 shadow-sm">
                        <span className="h-1.5 w-1.5 rounded-full bg-amber-400 animate-pulse" />
                        <span>
                          Cooldown (<LiveCountdown targetMs={acct.cooldown_until} fallbackNowMs={nowMs} />)
                        </span>
                      </div>
                    )}
                    <div className="flex items-start justify-between gap-3">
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
                        className={`shrink-0 rounded-full border px-2 py-0.5 text-[11px] font-semibold ${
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
                        {acct.last_error}
                      </div>
                    )}
                    <div className="flex flex-wrap items-center justify-end gap-2">
                      {onRefreshSingleFreebuffQuota && (
                        <Button
                          variant="secondary"
                          size="sm"
                          onClick={() => void onRefreshSingleFreebuffQuota(acct.id)}
                        >
                          <RefreshCw className="h-3.5 w-3.5" />
                          Refresh
                        </Button>
                      )}
                      <Button
                        variant="secondary"
                        size="sm"
                        onClick={() =>
                          void onUpdateAccountConnection(acct.id, { enabled: !acct.enabled })
                        }
                      >
                        {acct.enabled ? "Disable" : "Enable"}
                      </Button>
                      {cooling && (
                        <Button
                          variant="secondary"
                          size="sm"
                          onClick={() =>
                            void onUpdateAccountConnection(acct.id, { reset_cooldown: true })
                          }
                        >
                          Reset Cooldown
                        </Button>
                      )}
                      <Button
                        variant="danger"
                        size="sm"
                        onClick={() => void onDeleteAccountConnection(acct.id, acct.name)}
                      >
                        Remove
                      </Button>
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </section>
      )}

      {isFreecode && (
        <section className="space-y-3.5">
          <div className="tr-surface-card flex flex-wrap items-center justify-between gap-3 rounded-2xl px-5 py-3.5">
            <div className="min-w-0">
              <h3 className="text-[15px] font-semibold tracking-tight text-[var(--text-primary)]">
                Connected FreeCode Accounts ({freecodeAccts.length})
              </h3>
              <p className="mt-0.5 text-xs text-[var(--text-muted)]">
                Multi-account FreeCode pooling with OAuth device login, DPoP proofs, and{" "}
                {currentRoutingStrategy} load balancing.
              </p>
            </div>
            <div className="flex flex-wrap items-center gap-2">
              <Button
                variant="secondary"
                size="sm"
                onClick={() => onOpenQuotaTracker("freecode")}
              >
                <Gauge className="h-4 w-4" />
                Quota Tracker
              </Button>
              {onRefreshFreecodeQuotas && freecodeAccts.length > 0 && (
                <Button
                  variant="secondary"
                  size="sm"
                  onClick={() => void onRefreshFreecodeQuotas()}
                >
                  <RefreshCw className="h-4 w-4" />
                  Refresh Quotas
                </Button>
              )}
              <Button variant="primary" size="sm" onClick={openFreecodeConnectModal}>
                <Plus className="h-4 w-4" />
                Connect Account
              </Button>
            </div>
          </div>

          {freecodeAccts.length === 0 ? (
            <div className="tr-surface-card rounded-2xl p-6">
              <EmptyState
                icon={<Bot className="h-6 w-6" />}
                title="No FreeCode accounts connected yet"
                description="Sign in with FreeCode via device-code OAuth, or import a desktop fcv3 credential (refresh token + DPoP key) to use free, gemini-neon, muse-ember, gpt-astra, and ergo models."
                action={
                  <Button variant="primary" size="md" onClick={openFreecodeConnectModal}>
                    <Plus className="h-4 w-4" />
                    Connect First FreeCode Account
                  </Button>
                }
              />
            </div>
          ) : (
            <div className="grid grid-cols-1 gap-3.5 xl:grid-cols-2">
              {freecodeAccts.map((acct) => {
                const cooling = acct.cooldown_until && acct.cooldown_until > nowMs;
                return (
                  <div
                    key={acct.id}
                    className="tr-surface-card relative flex flex-col justify-between gap-4 overflow-hidden rounded-2xl p-5 transition-colors"
                  >
                    {cooling && (
                      <div className="absolute top-0 right-0 z-10 flex items-center gap-1.5 rounded-bl-xl border-b border-l border-amber-500/35 bg-amber-500/15 px-3 py-1 font-mono text-[11px] font-semibold text-amber-400 shadow-sm">
                        <span className="h-1.5 w-1.5 rounded-full bg-amber-400 animate-pulse" />
                        <span>
                          Cooldown (<LiveCountdown targetMs={acct.cooldown_until} fallbackNowMs={nowMs} />)
                        </span>
                      </div>
                    )}
                    <div className="flex items-start justify-between gap-3">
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
                        className={`shrink-0 rounded-full border px-2 py-0.5 text-[11px] font-semibold ${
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
                        {acct.last_error}
                      </div>
                    )}
                    <div className="flex flex-wrap items-center justify-end gap-2">
                      {onRefreshSingleFreecodeQuota && (
                        <Button
                          variant="secondary"
                          size="sm"
                          onClick={() => void onRefreshSingleFreecodeQuota(acct.id)}
                        >
                          <RefreshCw className="h-3.5 w-3.5" />
                          Refresh
                        </Button>
                      )}
                      <Button
                        variant="secondary"
                        size="sm"
                        onClick={() =>
                          void onUpdateAccountConnection(acct.id, { enabled: !acct.enabled })
                        }
                      >
                        {acct.enabled ? "Disable" : "Enable"}
                      </Button>
                      {cooling && (
                        <Button
                          variant="secondary"
                          size="sm"
                          onClick={() =>
                            void onUpdateAccountConnection(acct.id, { reset_cooldown: true })
                          }
                        >
                          Reset Cooldown
                        </Button>
                      )}
                      <Button
                        variant="danger"
                        size="sm"
                        onClick={() => void onDeleteAccountConnection(acct.id, acct.name)}
                      >
                        Remove
                      </Button>
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </section>
      )}

      {isFreecode && (
        <section className="space-y-3.5">
          <div className="tr-surface-card flex flex-wrap items-center justify-between gap-3 rounded-2xl px-5 py-3.5">
            <div className="min-w-0">
              <h3 className="text-[15px] font-semibold tracking-tight text-[var(--text-primary)]">
                FreeCode Model Catalog
              </h3>
              <p className="mt-0.5 text-xs text-[var(--text-muted)]">
                Models are synced live from your account&apos;s <code className="font-mono">/api/workspace/funded-models</code> catalog (use Fetch /models above to refresh).
              </p>
            </div>
          </div>
        </section>
      )}

      {!isCustom && (
        <section className="space-y-3.5">
          <div className="tr-surface-card space-y-4 rounded-2xl p-5">
            <div className="flex flex-wrap items-start justify-between gap-3">
              <div className="min-w-0">
                <h3 className="text-[15px] font-semibold tracking-tight text-[var(--text-primary)]">
                  Custom Model IDs
                </h3>
                <p className="mt-0.5 text-xs text-[var(--text-muted)]">
                  Add upstream model IDs that aren&apos;t in this provider&apos;s live catalog. They are published as <code className="font-mono">{activeProvider.prefix}/&lt;model-id&gt;</code> and pass through verbatim.
                </p>
              </div>
            </div>

            {customError && (
              <div className="rounded-xl border border-rose-500/30 bg-rose-500/10 px-3 py-2 text-xs text-rose-300">
                {customError}
              </div>
            )}

            <form onSubmit={handleAddCustomModel} className="flex flex-wrap items-end gap-2">
              <div className="min-w-56 flex-1">
                <label className="mb-1 block text-xs text-[var(--text-muted)]">
                  Add custom upstream model ID
                </label>
                <input
                  type="text"
                  value={customModelInput}
                  onChange={(e) => setCustomModelInput(e.target.value)}
                  placeholder="e.g. exact upstream model id"
                  className={`${INPUT_CLASS} font-mono text-xs`}
                  autoComplete="off"
                />
              </div>
              <Button
                type="submit"
                variant="secondary"
                size="md"
                disabled={customBusy || !customModelInput.trim()}
              >
                <Plus className="h-4 w-4" />
                Add Model
              </Button>
            </form>

            {customModels.length > 0 && (
              <div className="flex flex-wrap items-center gap-2">
                {customModels.map((id) => (
                  <span
                    key={id}
                    className="inline-flex items-center gap-2 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-2.5 py-1 font-mono text-xs text-[var(--text-secondary)]"
                  >
                    {id}
                    <button
                      type="button"
                      disabled={customBusy}
                      onClick={() => void handleRemoveCustomModel(id)}
                      className="text-rose-400 hover:text-rose-300 disabled:opacity-50"
                      aria-label={`Remove ${id}`}
                    >
                      ✕
                    </button>
                  </span>
                ))}
              </div>
            )}
          </div>
        </section>
      )}

      {/* OpenAI Codex Connected ChatGPT Accounts & Failover Pool */}
      {isCodex && (
        <section className="space-y-3.5">
          <div className="tr-surface-card flex flex-wrap items-center justify-between gap-3 rounded-2xl px-5 py-3.5">
            <div className="min-w-0">
              <h3 className="text-[15px] font-semibold tracking-tight text-[var(--text-primary)]">
                Connected OpenAI Codex Accounts ({codexAccounts.length})
              </h3>
              <p className="mt-0.5 text-xs text-[var(--text-muted)]">
                Multi-account ChatGPT OAuth pooling with automatic token refresh, {currentRoutingStrategy} load balancing, and Responses SSE streaming.
              </p>
            </div>
            <div className="flex flex-wrap items-center gap-2">
              <Button
                variant="secondary"
                size="sm"
                onClick={() => onOpenQuotaTracker("codex")}
                title="View live 5h session and weekly rolling quotas in Quota Tracker"
              >
                <Gauge className="h-4 w-4" />
                Quota Tracker
              </Button>
              {onRefreshCodexQuotas && codexAccounts.length > 0 && (
                <Button
                  variant="secondary"
                  size="sm"
                  onClick={() => void onRefreshCodexQuotas()}
                  title="Sync live quotas for all connected ChatGPT accounts"
                >
                  <RefreshCw className="h-4 w-4" />
                  Sync Quotas
                </Button>
              )}
              <Button
                variant="primary"
                size="sm"
                onClick={openCodexConnectModal}
              >
                <Plus className="h-4 w-4" />
                Connect Account
              </Button>
            </div>
          </div>

          {codexAccounts.length === 0 ? (
            <div className="tr-surface-card rounded-2xl p-6">
              <EmptyState
                icon={<Bot className="h-6 w-6" />}
                title="No OpenAI Codex accounts connected yet"
                description="Sign in with your ChatGPT Plus / Team / Pro account via OAuth PKCE or import a refresh token to unlock GPT-6, GPT-5, and Codex reasoning models."
                action={
                  <Button
                    variant="primary"
                    size="md"
                    onClick={openCodexConnectModal}
                  >
                    <Plus className="h-4 w-4" />
                    Connect First ChatGPT Account
                  </Button>
                }
              />
            </div>
          ) : (
            <div className="grid grid-cols-1 gap-3.5 xl:grid-cols-2">
              {codexAccounts.map((acct, idx) => {
                const cooling = acct.cooldown_until && acct.cooldown_until > nowMs;

                return (
                  <div
                    key={acct.id}
                    className="tr-surface-card relative flex flex-col justify-between gap-4 overflow-hidden rounded-2xl p-5 transition-colors"
                  >
                    {cooling ? (
                      <div className="absolute top-0 right-0 z-10 flex items-center gap-1.5 rounded-bl-xl border-b border-l border-amber-500/35 bg-amber-500/15 px-3 py-1 font-mono text-[11px] font-semibold text-amber-400 shadow-sm">
                        <span className="h-1.5 w-1.5 rounded-full bg-amber-400 animate-pulse" />
                        <span>Cooldown (<LiveCountdown targetMs={acct.cooldown_until} fallbackNowMs={nowMs} />)</span>
                      </div>
                    ) : !acct.enabled ? (
                      <div className="absolute top-0 right-0 z-10 flex items-center gap-1.5 rounded-bl-xl border-b border-l border-zinc-500/35 bg-zinc-500/15 px-3 py-1 font-mono text-[11px] font-semibold text-zinc-400 shadow-sm">
                        <span className="h-1.5 w-1.5 rounded-full bg-zinc-400" />
                        <span>Disabled</span>
                      </div>
                    ) : (
                      <div className="absolute top-0 right-0 z-10 flex items-center gap-1.5 rounded-bl-xl border-b border-l border-emerald-500/35 bg-emerald-500/15 px-3 py-1 font-mono text-[11px] font-semibold text-emerald-400 shadow-sm">
                        <span className="h-1.5 w-1.5 rounded-full bg-emerald-400 shadow-[0_0_8px_rgba(52,211,153,0.6)]" />
                        <span>Active &amp; Ready</span>
                      </div>
                    )}

                    <div className="flex flex-col gap-2 min-w-0 pr-32">
                      <div className="flex items-center gap-2">
                        <span className="rounded-md bg-[var(--bg-elevated)] px-2 py-0.5 font-mono text-xs font-semibold text-[var(--text-muted)]">
                          #{idx + 1}
                        </span>
                        <span className="truncate text-[15px] font-semibold text-[var(--text-primary)]">
                          {acct.name}
                        </span>
                        {acct.plan_type && (
                          <span className="rounded-full bg-[var(--accent)]/15 px-2 py-0.5 font-mono text-[11px] font-semibold text-[var(--accent)] uppercase tracking-wider">
                            {acct.plan_type}
                          </span>
                        )}
                      </div>

                      <div className="flex flex-wrap items-center gap-2 font-mono text-xs text-[var(--text-muted)]">
                        {acct.email && (
                          <span className="flex items-center gap-1">
                            <Mail className="h-3.5 w-3.5" />
                            {acct.email}
                          </span>
                        )}
                        {acct.chatgpt_account_id && (
                          <span className="truncate text-[11px] text-[var(--text-subtle)]">
                            ID: {acct.chatgpt_account_id.slice(0, 16)}…
                          </span>
                        )}
                      </div>

                      {acct.last_error && (
                        <div className="rounded-lg border border-amber-500/20 bg-amber-500/10 px-2.5 py-1.5 text-xs text-amber-400">
                          {acct.last_error}
                        </div>
                      )}
                    </div>

                    {/* Quota Pools (5h Session Limit & Weekly Limit & Reset Credits) */}
                    <CodexPoolsGauges
                      acct={acct}
                      nowMs={nowMs}
                      onRedeemCredit={onRedeemCodexCredit}
                    />

                    <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
                      <span className="text-[11px] text-[var(--text-muted)]">
                        Added {formatTimeAgo(acct.created_at, nowMs)}
                      </span>
                      <div className="flex items-center gap-2">
                        {onRefreshSingleCodexQuota && (
                          <Button
                            variant="secondary"
                            size="sm"
                            onClick={() => void onRefreshSingleCodexQuota(acct.id)}
                            title="Sync live quota for this account"
                          >
                            <RefreshCw className="h-3 w-3" />
                          </Button>
                        )}
                        {cooling && (
                          <Button
                            variant="secondary"
                            size="sm"
                            onClick={() => void onUpdateAccountConnection(acct.id, { reset_cooldown: true })}
                            title="Reset cooldown immediately"
                          >
                            <RotateCw className="h-3 w-3" />
                            Reset Cooldown
                          </Button>
                        )}
                        <Button
                          variant="secondary"
                          size="sm"
                          onClick={() => void onUpdateAccountConnection(acct.id, { enabled: !acct.enabled })}
                        >
                          {acct.enabled ? "Disable" : "Enable"}
                        </Button>
                        <Button
                          variant="danger"
                          size="sm"
                          onClick={() => void onDeleteAccountConnection(acct.id, acct.name)}
                          title="Delete account connection"
                        >
                          <Trash2 className="h-3 w-3" />
                        </Button>
                      </div>
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </section>
      )}
      {isOpenAi && (
        <section className="space-y-3.5">
          <div className="tr-surface-card flex flex-wrap items-center justify-between gap-3 rounded-2xl px-5 py-3.5">
            <div className="min-w-0">
              <h3 className="text-[15px] font-semibold tracking-tight text-[var(--text-primary)]">
                OpenAI API Keys ({activeProvider.connections?.length ?? 0})
              </h3>
              <p className="mt-0.5 text-xs text-[var(--text-muted)]">
                Multi-key {currentRoutingStrategy} pooling with automatic 429 rate limit failover and proxy egress.
              </p>
            </div>
            <div className="flex flex-wrap items-center gap-2">
              <Button
                variant="primary"
                size="sm"
                onClick={() => {
                  setOpenAiKeyError(null);
                  setOpenAiKeyModalOpen(true);
                }}
              >
                <Plus className="h-4 w-4" />
                Add API Key
              </Button>
            </div>
          </div>

          {(activeProvider.connections?.length ?? 0) === 0 ? (
            <div className="tr-surface-card rounded-2xl p-6">
              <EmptyState
                icon={<KeyRound className="h-6 w-6" />}
                title="No OpenAI API keys added yet"
                description="Add your official OpenAI API key (or multiple keys for smart load balancing and failover) to route to GPT-4o, GPT-5, o1, and o3 models."
                action={
                  <Button
                    variant="primary"
                    size="md"
                    onClick={() => {
                      setOpenAiKeyError(null);
                      setOpenAiKeyModalOpen(true);
                    }}
                  >
                    <Plus className="h-4 w-4" />
                    Add First OpenAI API Key
                  </Button>
                }
              />
            </div>
          ) : (
            <div className="grid grid-cols-1 gap-3.5 xl:grid-cols-2">
              {activeProvider.connections?.map((conn, idx) => {
                const cooling = conn.cooldown_until && conn.cooldown_until > nowMs;
                const authData = conn.auth_data_json ? (() => {
                  try { return JSON.parse(conn.auth_data_json); } catch { return null; }
                })() : null;

                return (
                  <div
                    key={conn.id}
                    className="tr-surface-card relative flex flex-col justify-between gap-4 overflow-hidden rounded-2xl p-5 transition-colors"
                  >
                    {cooling ? (
                      <div className="absolute top-0 right-0 z-10 flex items-center gap-1.5 rounded-bl-xl border-b border-l border-amber-500/35 bg-amber-500/15 px-3 py-1 font-mono text-[11px] font-semibold text-amber-400 shadow-sm">
                        <span className="h-1.5 w-1.5 rounded-full bg-amber-400 animate-pulse" />
                        <span>Cooldown (<LiveCountdown targetMs={conn.cooldown_until} fallbackNowMs={nowMs} />)</span>
                      </div>
                    ) : !conn.enabled ? (
                      <div className="absolute top-0 right-0 z-10 flex items-center gap-1.5 rounded-bl-xl border-b border-l border-zinc-500/35 bg-zinc-500/15 px-3 py-1 font-mono text-[11px] font-semibold text-zinc-400 shadow-sm">
                        <span className="h-1.5 w-1.5 rounded-full bg-zinc-400" />
                        <span>Disabled</span>
                      </div>
                    ) : (
                      <div className="absolute top-0 right-0 z-10 flex items-center gap-1.5 rounded-bl-xl border-b border-l border-emerald-500/35 bg-emerald-500/15 px-3 py-1 font-mono text-[11px] font-semibold text-emerald-400 shadow-sm">
                        <span className="h-1.5 w-1.5 rounded-full bg-emerald-400 shadow-[0_0_8px_rgba(52,211,153,0.6)]" />
                        <span>Active &amp; Ready</span>
                      </div>
                    )}

                    <div className="flex flex-col gap-2 min-w-0 pr-32">
                      <div className="flex items-center gap-2">
                        <span className="rounded-md bg-[var(--bg-elevated)] px-2 py-0.5 font-mono text-xs font-semibold text-[var(--text-muted)]">
                          #{idx + 1}
                        </span>
                        <span className="truncate text-[15px] font-semibold text-[var(--text-primary)]">
                          {conn.name}
                        </span>
                      </div>

                      <div className="flex flex-wrap items-center gap-2 font-mono text-xs text-[var(--text-muted)]">
                        <span className="rounded bg-[var(--bg-elevated)] px-1.5 py-0.5 text-[var(--text-secondary)]">
                          {conn.api_key_preview || "sk-****"}
                        </span>
                        {authData?.base_url && (
                          <span className="truncate text-[11px] text-[var(--text-muted)]">
                            &middot; {authData.base_url}
                          </span>
                        )}
                        {conn.last_error && (
                          <span className="text-[11px] text-[var(--danger)]">
                            &middot; {conn.last_error}
                          </span>
                        )}
                      </div>
                    </div>

                    <div className="flex items-center justify-between pt-1 text-xs">
                      <div className="text-[var(--text-muted)]">
                        Added {formatTimeAgo(conn.created_at, nowMs)}
                      </div>
                      <div className="flex items-center gap-1.5">
                        {cooling && (
                          <button
                            type="button"
                            onClick={() => void onUpdateAccountConnection(conn.id, { reset_cooldown: true })}
                            className="inline-flex items-center gap-1 rounded-lg border border-amber-500/30 bg-amber-500/10 px-2 py-1 text-xs font-medium text-amber-400 hover:bg-amber-500/20"
                            title="Reset cooldown"
                          >
                            <RotateCcw className="h-3 w-3" />
                            <span>Reset</span>
                          </button>
                        )}
                        <button
                          type="button"
                          onClick={() => void onUpdateAccountConnection(conn.id, { enabled: !conn.enabled })}
                          className={`inline-flex items-center gap-1 rounded-lg border px-2.5 py-1 text-xs font-medium transition-colors ${
                            conn.enabled
                              ? "border-[var(--border-subtle)] bg-[var(--bg-elevated)] text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
                              : "border-blue-500/30 bg-blue-500/10 text-blue-400 hover:bg-blue-500/20"
                          }`}
                        >
                          {conn.enabled ? "Disable" : "Enable"}
                        </button>
                        <button
                          type="button"
                          onClick={() => void onDeleteAccountConnection(conn.id, conn.name)}
                          className="inline-flex items-center justify-center rounded-lg border border-transparent p-1.5 text-[var(--text-muted)] hover:border-rose-500/30 hover:bg-rose-500/10 hover:text-rose-400 transition-colors"
                          title="Delete API key"
                        >
                          <Trash2 className="h-3.5 w-3.5" />
                        </button>
                      </div>
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </section>
      )}

      {/* Provider Routing Strategy & Proxy Settings */}
      <Card
        title={`${activeProvider.name} Routing & Proxy Settings`}
        subtitle={`${routingStrategyLabel(currentRoutingStrategy)} · ${proxyModeLabel(
          activeProvider.config.proxy_mode,
          activeProvider.config.selected_proxy_ids?.length,
        )}`}
        actions={
          <div className="flex flex-wrap items-center gap-2">
            <button
              type="button"
              onClick={onOpenProxyPool}
              className="inline-flex items-center gap-1 text-xs font-medium text-[var(--accent)] hover:underline"
            >
              Manage Proxy Pool
              <ArrowRight className="h-3.5 w-3.5" />
            </button>
            <button
              type="button"
              onClick={toggleProxyRouting}
              className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)]/60 px-2.5 py-1 text-xs font-medium text-[var(--text-secondary)] hover:text-[var(--text-primary)] hover:bg-[var(--bg-elevated)] transition-colors select-none"
            >
              <span>{isProxyRoutingOpen ? "Collapse" : "Expand"}</span>
              {isProxyRoutingOpen ? (
                <ChevronUp className="h-3.5 w-3.5" />
              ) : (
                <ChevronDown className="h-3.5 w-3.5" />
              )}
            </button>
          </div>
        }
      >
        {!isProxyRoutingOpen ? (
          <div
            onClick={toggleProxyRouting}
            role="button"
            tabIndex={0}
            onKeyDown={(e) => {
              if (e.key === "Enter" || e.key === " ") {
                e.preventDefault();
                toggleProxyRouting();
              }
            }}
            className="group flex cursor-pointer items-center justify-between gap-3 p-4 text-xs text-[var(--text-muted)] hover:bg-[var(--bg-elevated)]/35 transition-colors rounded-xl"
          >
            <div className="flex flex-wrap items-center gap-2">
              <span className="font-semibold text-[var(--text-primary)]">
                {routingStrategyLabel(currentRoutingStrategy)}
              </span>
              <span className="text-[var(--text-muted)]">&middot;</span>
              <span className="text-[var(--text-secondary)]">
                {proxyModeLabel(
                  activeProvider.config.proxy_mode,
                  activeProvider.config.selected_proxy_ids?.length,
                )}
              </span>
              <span className="text-[var(--text-muted)]">&middot;</span>
              <span className="text-[11px] text-[var(--text-muted)]">
                {proxies.filter((p) => p.alive).length} healthy proxies available
              </span>
            </div>
            <span className="inline-flex items-center gap-1 text-xs font-medium text-[var(--accent)] group-hover:underline">
              Configure routing &amp; nodes
              <ChevronRight className="h-3.5 w-3.5 transition-transform group-hover:translate-x-0.5" />
            </span>
          </div>
        ) : (
        <form onSubmit={handleSaveConfig} className="space-y-4">
          <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl bg-[var(--bg-elevated)]/55 p-3.5">
            <div className="min-w-0">
              <div className="text-xs font-semibold text-[var(--text-primary)]">
                {isAntigravity
                  ? "Account Routing Strategy"
                  : isCodex
                    ? "ChatGPT Account Routing Strategy"
                    : isCustom
                      ? "Key & Proxy Routing Strategy"
                      : "Exit-IP Routing Strategy"}
              </div>
              <div className="mt-0.5 text-xs text-[var(--text-muted)]">
                {isAntigravity
                  ? "Controls how Tesie chooses among your enabled Google accounts (each keeps its disjoint proxy slice)."
                  : isCodex
                    ? "Controls how Tesie load balances and rotates requests across your connected ChatGPT accounts."
                    : isCustom
                      ? "Controls how Tesie selects API keys and healthy proxies across requests."
                      : "Controls how Tesie selects among healthy OpenCode exit IPs across requests."}
              </div>
            </div>
            <SegmentedControl<RoutingStrategy>
              size="sm"
              value={currentRoutingStrategy}
              onChange={(next) =>
                void onUpdateProviderConfig(activeProvider.id, { routing_strategy: next })
              }
              options={[
                { value: "fallback", label: "Fallback" },
                { value: "round-robin", label: "Round-Robin" },
                { value: "random", label: "Random" },
              ]}
            />
          </div>

          {currentRoutingStrategy === "round-robin" && (
            <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl bg-[var(--bg-elevated)]/55 p-3.5">
              <div className="min-w-0">
                <div className="text-xs font-semibold text-[var(--text-primary)]">
                  Sticky Requests per Node
                </div>
                <div className="mt-0.5 text-xs text-[var(--text-muted)]">
                  How many consecutive requests stay on one node before round-robin advances.
                  1 rotates on every request; 5 keeps each node busy for 5 requests.
                </div>
              </div>
              <input
                key={`${activeProvider.id}:${currentStickyRequests}`}
                type="number"
                min={1}
                max={1000}
                defaultValue={currentStickyRequests}
                onBlur={(e) => {
                  const next = Math.max(1, Math.min(1000, Number(e.target.value) || 1));
                  if (next !== currentStickyRequests) {
                    void onUpdateProviderConfig(activeProvider.id, {
                      routing_sticky_requests: next,
                    });
                  }
                }}
                className="tr-surface-input w-24 rounded-lg border border-[var(--border)] bg-[var(--bg-surface)] px-2.5 py-1.5 text-xs text-[var(--text-primary)] tabular-nums"
              />
            </div>
          )}

          <ProviderProxySelector
            proxies={proxies}
            value={proxySelection}
            onChange={setProxySelection}
            strategyHint={
              isAntigravity
                ? `Disjoint proxy slices across accounts · ${routingStrategyLabel(currentRoutingStrategy)}`
                : `${routingStrategyLabel(currentRoutingStrategy)} across healthy selected nodes`
            }
            onOpenProxyPool={onOpenProxyPool}
            warpPoolSlice={activeProvider.config.warp_pool_slice ?? null}
            onWarpPoolSliceChange={(next) => {
              void onUpdateProviderConfig(activeProvider.id, {
                warp_pool_size: next,
              });
            }}
          />

          {!isAntigravity && !isCustom && !isOpenAi && !isCodex && (
            <details className="group rounded-xl bg-[var(--bg-elevated)]/45 px-3.5 py-2.5">
              <summary className="flex cursor-pointer list-none items-center justify-between gap-2 text-xs font-medium text-[var(--text-secondary)] select-none hover:text-[var(--text-primary)]">
                <span className="inline-flex items-center gap-1.5">
                  <ChevronRight className="h-3.5 w-3.5 transition-transform group-open:rotate-90" />
                  Advanced per-IP window &amp; soft caps
                </span>
                <span className="font-mono text-[11px] text-[var(--text-muted)] tabular-nums">
                  {winMinutes}m window &middot; {sessionTtlHours}h TTL &middot;{" "}
                  {maxReqs.trim() || "Unlimited"} req &middot; {maxToks.trim() || "Unlimited"} tok &middot;{" "}
                  {maxAttempts.trim() || "5"} tries
                </span>
              </summary>

              <div className="mt-3 grid grid-cols-1 gap-3 pt-1 sm:grid-cols-2 lg:grid-cols-4">
                <div>
                  <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
                    Per-IP window (min)
                  </label>
                  <input
                    type="number"
                    min={1}
                    value={winMinutes}
                    onChange={(e) => setWinMinutes(e.target.value)}
                    className={`${INPUT_CLASS} font-mono`}
                  />
                </div>
                <div>
                  <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
                    Sticky session TTL (hrs)
                  </label>
                  <input
                    type="number"
                    min={1}
                    value={sessionTtlHours}
                    onChange={(e) => setSessionTtlHours(e.target.value)}
                    className={`${INPUT_CLASS} font-mono`}
                  />
                </div>
                <div>
                  <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
                    Soft req cap / IP
                  </label>
                  <input
                    type="number"
                    min={0}
                    placeholder="Unlimited"
                    value={maxReqs}
                    onChange={(e) => setMaxReqs(e.target.value)}
                    className={`${INPUT_CLASS} font-mono`}
                  />
                </div>
                <div>
                  <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
                    Soft token cap / IP
                  </label>
                  <input
                    type="number"
                    min={0}
                    placeholder="Unlimited"
                    value={maxToks}
                    onChange={(e) => setMaxToks(e.target.value)}
                    className={`${INPUT_CLASS} font-mono`}
                  />
                </div>
                <div>
                  <label
                    className="mb-1 block text-xs font-medium text-[var(--text-secondary)]"
                    title="Relay attempts per request before failing over to the next provider/exit. Empty = engine default (5)."
                  >
                    Max attempts
                  </label>
                  <input
                    type="number"
                    min={1}
                    placeholder="Default (5)"
                    value={maxAttempts}
                    onChange={(e) => setMaxAttempts(e.target.value)}
                    className={`${INPUT_CLASS} font-mono`}
                  />
                </div>
              </div>
            </details>
          )}

          <div className="flex flex-wrap items-center justify-end gap-3 pt-1">
            <Button type="submit" variant="primary" size="md" disabled={savingCfg}>
              <Save className="h-3.5 w-3.5" />
              {savingCfg ? "Saving…" : "Save proxy settings"}
            </Button>
          </div>
        </form>
        )}
      </Card>

      {/* Provider Model Catalog — Separate Individual Model Cards (4/line Table | 2/line List) */}
      <Card
        noPadding
        title={`Available Models (${filteredModels.length})`}
        actions={
          <div className="flex flex-wrap items-center gap-2">
            <div className="relative w-52 sm:w-64">
              <Search className="pointer-events-none absolute top-2.5 left-3 h-4 w-4 text-[var(--text-muted)]" />
              <input
                type="text"
                placeholder="Filter models…"
                value={search}
                onChange={(e) => setSearch(e.target.value)}
                className={`${INPUT_CLASS} py-1.5 pl-9 text-[13px]`}
              />
            </div>

            <SegmentedControl<"table" | "card">
              size="sm"
              ariaLabel="Models layout view"
              value={modelsViewMode}
              onChange={handleChangeModelsView}
              options={[
                {
                  value: "table",
                  label: "Table",
                  icon: <Table className="h-4 w-4" />,
                  title: "Table view (Compact single-line rows)",
                },
                {
                  value: "card",
                  label: "Cards",
                  icon: <LayoutGrid className="h-4 w-4" />,
                  title: "Card view (Grid cards)",
                },
              ]}
            />
          </div>
        }
      >
        <SwitchPanel transitionKey={modelsViewMode}>
        {filteredModels.length === 0 ? (
          <div className="bg-[var(--bg-elevated)]/25 p-8 text-center text-xs text-[var(--text-muted)] italic">
            No models match &ldquo;{search}&rdquo;
          </div>
        ) : modelsViewMode === "table" ? (
          <div className="overflow-x-auto px-4 pb-4">
            <table className="w-full text-left text-xs border-collapse">
              <thead>
                <tr className="rounded-lg bg-[var(--bg-elevated)]/90 text-[11px] font-semibold text-[var(--text-muted)] uppercase tracking-wider">
                  <th className="py-2 px-3 first:rounded-l-lg">Model</th>
                  <th className="py-2 px-3">Capabilities</th>
                  <th className="py-2 px-3">Context & Limits</th>
                  {isAntigravity && <th className="py-2 px-3">Quota</th>}
                  <th className="py-2 px-3 text-right last:rounded-r-lg">Actions</th>
                </tr>
              </thead>
              <tbody className="font-mono">
                {filteredModels.map((fullSpec, idx) => {
                  const slashIdx = fullSpec.indexOf("/");
                  const prefix = slashIdx >= 0 ? fullSpec.slice(0, slashIdx + 1) : "";
                  const modelSlug = slashIdx >= 0 ? fullSpec.slice(slashIdx + 1) : fullSpec;
                  const agState = isAntigravity
                    ? agModelStateMap.get(modelSlug.toLowerCase())
                    : undefined;
                  const isLockedForUser = Boolean(isAntigravity && agState && !agState.unlocked);
                  const modelEntry =
                    modelsEntryMap.get(fullSpec.toLowerCase()) ||
                    modelsEntryMap.get(modelSlug.toLowerCase());
                  const displayName = modelEntry?.display_name?.trim() || modelSlug;
                  const caps = getModelCapabilities(fullSpec, modelEntry);
                  const limits = getModelLimits(fullSpec, modelEntry);

                  return (
                    <tr
                      key={fullSpec}
                      className={`cv-row group hover:bg-[var(--bg-hover)]/70 transition-colors ${
                        idx % 2 === 1 ? "bg-[var(--bg-elevated)]/45" : ""
                      } ${isLockedForUser ? "opacity-45 grayscale" : ""}`}
                    >
                      {/* Model Spec */}
                      <td className="py-2 px-3 whitespace-nowrap first:rounded-l-lg">
                        <div className="min-w-0">
                          <div className="flex items-center gap-1.5 min-w-0">
                            <span className="font-sans font-semibold text-[var(--text-primary)] truncate">
                              {displayName}
                            </span>
                            {(modelEntry?.is_overridden || overrideByModelMap.has(fullSpec.toLowerCase()) || overrideByModelMap.has(modelSlug.toLowerCase())) && (
                              <span className="shrink-0 rounded bg-[var(--accent-soft)] px-1.5 py-0.5 font-sans text-[10px] font-medium text-[var(--accent)]">
                                Custom
                              </span>
                            )}
                          </div>
                          <div className="font-mono text-[11px] text-[var(--text-muted)] truncate">
                            {prefix}{modelSlug}
                          </div>
                        </div>
                      </td>

                      {/* Capabilities */}
                      <td className="py-1.5 px-3 whitespace-nowrap">
                        <ModelCapabilityBadges caps={caps} compact />
                      </td>

                      {/* Context & Limits */}
                      <td className="py-1.5 px-3 whitespace-nowrap font-sans">
                        <ModelLimitBadge limits={limits} compact />
                      </td>

                      {/* Quota (if Antigravity) */}
                      {isAntigravity && (
                        <td className="py-1.5 px-3 whitespace-nowrap text-[11px]">
                          {isLockedForUser ? (
                            <span className="inline-flex items-center gap-1 text-[var(--text-muted)]">
                              <Lock className="h-3 w-3" />
                              Not unlocked
                            </span>
                          ) : agState ? (
                            <span className="font-mono text-[var(--success)] font-medium tabular-nums">
                              {Math.round(agState.maxRemaining)}% left
                            </span>
                          ) : (
                            <span className="text-[var(--text-muted)]">—</span>
                          )}
                        </td>
                      )}

                      {/* Actions */}
                      <td className="py-2 px-3 whitespace-nowrap text-right font-sans last:rounded-r-lg">
                        <div className="inline-flex items-center justify-end gap-1">
                          <button
                            type="button"
                            onClick={() => setEditingModelSpec(fullSpec)}
                            className="rounded p-1 text-[var(--text-muted)] hover:bg-[var(--bg-elevated)] hover:text-[var(--accent)] transition-colors"
                            title={`Edit ${fullSpec} attributes (context window, capabilities)`}
                            aria-label={`Edit ${fullSpec} attributes`}
                          >
                            <SlidersHorizontal className="h-3.5 w-3.5" />
                          </button>
                          <button
                            type="button"
                            onClick={() => copyText(fullSpec, fullSpec)}
                            className="rounded p-1 text-[var(--text-muted)] hover:bg-[var(--bg-elevated)] hover:text-[var(--text-primary)] transition-colors"
                            title="Copy model ID"
                            aria-label={`Copy ${fullSpec}`}
                          >
                            {copiedId === fullSpec ? (
                              <Check className="h-3.5 w-3.5 text-[var(--success)]" />
                            ) : (
                              <Copy className="h-3.5 w-3.5" />
                            )}
                          </button>
                          <button
                            type="button"
                            disabled={isLockedForUser}
                            onClick={() => onTestModel(fullSpec)}
                            className="inline-flex items-center gap-1 rounded-md bg-[var(--bg-elevated)]/70 px-2 py-0.5 text-xs font-medium text-[var(--text-secondary)] hover:bg-[var(--accent-soft)] hover:text-[var(--accent)] transition-colors disabled:opacity-40"
                            title={`Test ${fullSpec} in Playground`}
                          >
                            <Play className="h-3 w-3" />
                            <span>Test</span>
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
          <div className="bg-[var(--bg-elevated)]/25 p-3 sm:p-4">
            <div className="grid grid-cols-2 sm:grid-cols-2 md:grid-cols-3 lg:grid-cols-4 gap-2 sm:gap-2.5">
              {filteredModels.map((fullSpec) => {
                const slashIdx = fullSpec.indexOf("/");
                const prefix = slashIdx >= 0 ? fullSpec.slice(0, slashIdx + 1) : "";
                const modelSlug = slashIdx >= 0 ? fullSpec.slice(slashIdx + 1) : fullSpec;
                const agState = isAntigravity
                  ? agModelStateMap.get(modelSlug.toLowerCase())
                  : undefined;
                const isLockedForUser = Boolean(isAntigravity && agState && !agState.unlocked);
                const modelEntry =
                  modelsEntryMap.get(fullSpec.toLowerCase()) ||
                  modelsEntryMap.get(modelSlug.toLowerCase());
                const displayName = modelEntry?.display_name?.trim() || modelSlug;
                const caps = getModelCapabilities(fullSpec, modelEntry);
                const limits = getModelLimits(fullSpec, modelEntry);
                const cardAccents = getModelCardClasses(caps);

                return (
                  <div
                    key={fullSpec}
                    className={`cv-card group relative overflow-hidden flex flex-col justify-between gap-1.5 rounded-xl p-2.5 sm:p-3 transition-[border-color,background-color,box-shadow] duration-150 ${cardAccents} ${
                      isLockedForUser
                        ? "opacity-45 grayscale"
                        : ""
                    }`}
                    title={
                      isLockedForUser
                        ? `${displayName} (${fullSpec}) is not unlocked on your connected Antigravity account(s)`
                        : limits?.tooltip
                        ? `${displayName} (${fullSpec}) — ${limits.tooltip}`
                        : `${displayName} (${fullSpec})`
                    }
                  >
                    {/* Top Row: Display Name + Model ID + Capability Icons + Copy Button */}
                    <div className="flex items-start justify-between gap-1 min-w-0">
                      <div className="min-w-0 flex-1" title={`${displayName} (${fullSpec})`}>
                        <span className="font-sans font-semibold text-xs sm:text-[13px] text-[var(--text-primary)] truncate block leading-tight">
                          {displayName}
                        </span>
                        <span className="font-mono text-[11px] text-[var(--text-muted)] truncate block leading-tight mt-0.5">
                          {prefix}{modelSlug}
                        </span>
                      </div>
                      <div className="flex items-center gap-0.5 shrink-0">
                        <ModelCapabilityIcons caps={caps} />
                        <button
                          type="button"
                          onClick={() => setEditingModelSpec(fullSpec)}
                          className="rounded p-1 text-[var(--text-muted)] hover:bg-[var(--bg-elevated)] hover:text-[var(--accent)] transition-colors opacity-0 group-hover:opacity-100 group-focus-within:opacity-100"
                          title={`Edit ${fullSpec} attributes`}
                          aria-label={`Edit ${fullSpec} attributes`}
                        >
                          <SlidersHorizontal className="h-3 w-3" />
                        </button>
                        <button
                          type="button"
                          onClick={() => copyText(fullSpec, fullSpec)}
                          className="rounded p-1 text-[var(--text-muted)] hover:bg-[var(--bg-elevated)] hover:text-[var(--text-primary)] transition-colors opacity-0 group-hover:opacity-100 group-focus-within:opacity-100"
                          title="Copy model ID"
                          aria-label={`Copy ${fullSpec}`}
                        >
                          {copiedId === fullSpec ? (
                            <Check className="h-3 w-3 text-[var(--success)]" />
                          ) : (
                            <Copy className="h-3 w-3" />
                          )}
                        </button>
                      </div>
                    </div>

                    {/* Bottom Row: Limits / Quota on left, Test action on right */}
                    <div className="flex items-center justify-between gap-1 pt-0.5 min-w-0">
                      <div className="flex items-center gap-1 min-w-0 flex-nowrap overflow-hidden">
                        <ModelLimitBadge limits={limits} compact />
                        {(modelEntry?.is_overridden || overrideByModelMap.has(fullSpec.toLowerCase()) || overrideByModelMap.has(modelSlug.toLowerCase())) && (
                          <span className="shrink-0 rounded bg-[var(--accent-soft)] px-1 py-0.5 font-sans text-[9.5px] font-medium text-[var(--accent)]">
                            Custom
                          </span>
                        )}
                        {(isLockedForUser || agState) && (
                          <span className="text-[10px] shrink-0 font-mono">
                            {isLockedForUser ? (
                              <span className="inline-flex items-center gap-0.5 text-[var(--text-muted)]">
                                <Lock className="h-2.5 w-2.5" />
                                Locked
                              </span>
                            ) : agState ? (
                              <span className="font-mono text-[var(--success)] font-medium tabular-nums">
                                {Math.round(agState.maxRemaining)}%
                              </span>
                            ) : null}
                          </span>
                        )}
                      </div>

                      <button
                        type="button"
                        disabled={isLockedForUser}
                        onClick={() => onTestModel(fullSpec)}
                        className="inline-flex items-center gap-1 shrink-0 rounded px-1.5 py-0.5 text-[11px] font-medium text-[var(--text-secondary)] hover:bg-[var(--bg-elevated)] hover:text-[var(--accent)] border border-[var(--border-subtle)]/40 hover:border-[var(--border-strong)] transition-colors disabled:opacity-40"
                        title={`Test ${fullSpec} in Playground`}
                        aria-label={`Test ${fullSpec} in Playground`}
                      >
                        <Play className="h-2.5 w-2.5" />
                        <span className="hidden sm:inline">Test</span>
                      </button>
                    </div>
                  </div>
                );
              })}
            </div>
          </div>
        )}
        </SwitchPanel>
      </Card>

      {/* Connect Antigravity Google Account Modal */}
      <Modal
        open={connectOpen}
        title="Connect Antigravity Google Account"
        maxWidth="max-w-xl"
        onClose={() => {
          setConnectOpen(false);
          setOauthPolling(false);
        }}
      >
        <div className="space-y-4">
          <SegmentedControl<ConnectTab>
            value={connectTab}
            onChange={(next) => {
              setConnectTab(next);
              setOauthError(null);
            }}
            options={[
              {
                value: "browser",
                label: "Browser Sign-In",
                icon: <ExternalLink className="h-3.5 w-3.5" />,
              },
              {
                value: "callback",
                label: "Paste Callback URL",
                icon: <Link2 className="h-3.5 w-3.5" />,
              },
              {
                value: "token",
                label: "Import Refresh Token",
                icon: <KeyRound className="h-3.5 w-3.5" />,
              },
            ]}
          />

          {oauthError && (
            <div className="rounded-xl border border-[color-mix(in_srgb,var(--danger)_35%,transparent)] bg-[var(--danger-soft)] px-3.5 py-2.5 text-xs text-[var(--danger)]">
              {oauthError}
            </div>
          )}

          {connectTab === "browser" && (
            <div className="space-y-4">
              <div className="rounded-xl bg-[var(--bg-elevated)] p-3.5 text-xs text-[var(--text-secondary)] space-y-2">
                <p>
                  Sign in with Google OAuth to authorize Cloud Code / Antigravity. Tesie opens a
                  temporary local callback listener and automatically assigns a dedicated proxy
                  slice to the new account.
                </p>
                <div className="flex flex-wrap items-center gap-2 pt-1">
                  <Button
                    variant="primary"
                    size="md"
                    onClick={() => void handleStartBrowserOAuth()}
                  >
                    <ExternalLink className="h-3.5 w-3.5" />
                    {oauthSession ? "Re-open Google Sign-In" : "Sign in with Google"}
                  </Button>
                  {oauthSession && (
                    <Button
                      variant="secondary"
                      size="md"
                      onClick={() => copyText("oauth-url", oauthSession.auth_url)}
                    >
                      {copiedId === "oauth-url" ? (
                        <CheckCircle2 className="h-3.5 w-3.5 text-[var(--success)]" />
                      ) : (
                        <Copy className="h-3.5 w-3.5" />
                      )}
                      Copy Auth URL
                    </Button>
                  )}
                </div>
              </div>

              {oauthSession && (
                <div className="space-y-3 rounded-xl bg-[var(--bg-elevated)]/65 p-3.5">
                  <div className="flex items-center gap-2 text-xs text-[var(--accent)]">
                    <Loader2 className="h-3.5 w-3.5 animate-spin" />
                    <span className="font-medium">
                      Waiting for Google OAuth callback on {oauthSession.redirect_uri}…
                    </span>
                  </div>

                  <form onSubmit={handleCompleteManualCallback} className="space-y-2 pt-1">
                    <label className="block text-[11px] text-[var(--text-muted)]">
                      Signed in on another browser/machine? Paste the redirected{" "}
                      <code className="font-mono">http://localhost:.../callback?code=...</code> URL
                      here:
                    </label>
                    <div className="flex gap-2">
                      <input
                        type="text"
                        placeholder="http://localhost:.../callback?code=4/0A...&state=..."
                        value={callbackInput}
                        onChange={(e) => setCallbackInput(e.target.value)}
                        className={`${INPUT_CLASS} font-mono`}
                      />
                      <Button
                        type="submit"
                        variant="secondary"
                        size="md"
                        disabled={!callbackInput.trim() || completingCallback}
                      >
                        {completingCallback ? "Verifying…" : "Complete"}
                      </Button>
                    </div>
                  </form>
                </div>
              )}
            </div>
          )}

          {connectTab === "callback" && (
            <form onSubmit={handleCompleteManualCallback} className="space-y-3">
              <p className="text-xs text-[var(--text-muted)]">
                Paste the full Google OAuth callback URL (including{" "}
                <code className="font-mono">code=</code> and{" "}
                <code className="font-mono">state=</code>) to complete token exchange through
                Tesie&apos;s smart proxy pool.
              </p>
              <div>
                <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
                  Callback URL or Authorization Code
                </label>
                <input
                  type="text"
                  required
                  placeholder="http://localhost:54321/callback?code=4/0A...&state=..."
                  value={callbackInput}
                  onChange={(e) => setCallbackInput(e.target.value)}
                  className={`${INPUT_CLASS} font-mono`}
                />
              </div>
              <div className="flex justify-end gap-2 pt-2">
                <Button variant="secondary" size="md" onClick={() => setConnectOpen(false)}>
                  Cancel
                </Button>
                <Button
                  type="submit"
                  variant="primary"
                  size="md"
                  disabled={!callbackInput.trim() || completingCallback}
                >
                  {completingCallback ? "Completing…" : "Exchange & Connect"}
                </Button>
              </div>
            </form>
          )}

          {connectTab === "token" && (
            <form onSubmit={handleImportTokenSubmit} className="space-y-3">
              <p className="text-xs text-[var(--text-muted)]">
                Import an existing Antigravity / Cloud Code Google OAuth{" "}
                <code className="font-mono">refresh_token</code> (e.g. from{" "}
                <code className="font-mono">9router</code>). Tesie will refresh the token,
                discover the Cloud Code project, and assign its dedicated proxy slice.
              </p>
              <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                <div>
                  <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
                    Account Label (optional)
                  </label>
                  <input
                    type="text"
                    placeholder="Account 1"
                    value={importName}
                    onChange={(e) => setImportName(e.target.value)}
                    className={INPUT_CLASS}
                  />
                </div>
                <div>
                  <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
                    Email hint (optional)
                  </label>
                  <input
                    type="email"
                    placeholder="user@gmail.com"
                    value={importEmail}
                    onChange={(e) => setImportEmail(e.target.value)}
                    className={INPUT_CLASS}
                  />
                </div>
              </div>
              <div>
                <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
                  Google OAuth Refresh Token
                </label>
                <input
                  type="password"
                  required
                  placeholder="1//0g..."
                  value={importRefreshToken}
                  onChange={(e) => setImportRefreshToken(e.target.value)}
                  className={`${INPUT_CLASS} font-mono`}
                />
              </div>
              <div>
                <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
                  Cloud Code Project ID (optional — auto-discovered if blank)
                </label>
                <input
                  type="text"
                  placeholder="Auto-discover via loadCodeAssist"
                  value={importProjectId}
                  onChange={(e) => setImportProjectId(e.target.value)}
                  className={`${INPUT_CLASS} font-mono`}
                />
              </div>
              <div className="flex justify-end gap-2 pt-2">
                <Button variant="secondary" size="md" onClick={() => setConnectOpen(false)}>
                  Cancel
                </Button>
                <Button
                  type="submit"
                  variant="primary"
                  size="md"
                  disabled={!importRefreshToken.trim() || importingToken}
                >
                  {importingToken ? "Importing…" : "Import Account"}
                </Button>
              </div>
            </form>
          )}
        </div>
      </Modal>

      {customProviderModal}
      {openAiKeyModal}
      {codexConnectModal}
        {freebuffConnectModal}
        {freecodeConnectModal}
      {(() => {
        const spec = editingModelSpec;
        const slug = spec && spec.includes("/") ? spec.slice(spec.indexOf("/") + 1) : spec;
        const entry = spec
          ? modelsEntryMap.get(spec.toLowerCase()) ||
            (slug ? modelsEntryMap.get(slug.toLowerCase()) : undefined)
          : undefined;
        const existingOv = spec
          ? overrideByModelMap.get(spec.toLowerCase()) ||
            (slug ? overrideByModelMap.get(slug.toLowerCase()) : undefined)
          : undefined;
        return (
          <ModelOverrideModal
            open={Boolean(spec)}
            providerId={activeProvider.id}
            providerName={activeProvider.name}
            modelSpec={spec}
            modelEntry={entry}
            existingOverride={existingOv}
            onClose={() => setEditingModelSpec(null)}
            onSaved={async () => {
              const list = await api.getProviderModelOverrides(activeProvider.id);
              setProviderOverrides(list);
              if (onModelsChanged) {
                await onModelsChanged();
              }
            }}
          />
        );
      })()}
    </div>
  );
});

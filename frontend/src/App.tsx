import { Suspense, lazy, startTransition, useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { Dispatch, MouseEvent, SetStateAction } from "react";
import { flushSync } from "react-dom";
import {
  AlertCircle,
  CheckCircle2,
  Menu,
} from "lucide-react";
import { ApiError, api, getStoredAdminToken, setStoredAdminToken } from "./api";
import { NAV_GROUPS, Sidebar, type RoutePath } from "./components/Sidebar";
import { DashboardSkeleton } from "./components/Skeleton";
import { ThemeSwitch } from "./components/ThemeSwitch";
import { Button, INPUT_CLASS, Modal } from "./components/UiPrimitives";
import { UpdatePromptModal } from "./components/UpdatePromptModal";
import { isUpdatePromptDismissedToday } from "./utils/updatePrompt";
import type {
  AntigravityAccountView,
  ApiKeyView,
  ApplyClaudeCliPayload,
  ApplyCodexCliPayload,
  ApplyOpenCodeCliPayload,
  CliToolsStatusMap,
  CodexAccountView,
  FreebuffAccountView,
  FreecodeAccountView,
  ComboRecord,
  CreateApiKeyPayload,
  CreateComboPayload,
  CreateCustomProviderPayload,
  CreatedApiKeyResponse,
  CreateProxyPayload,
  IpQuotaWithProxies,
  OAuthSessionPollStatus,
  OpenAiModelEntry,
  ProviderCatalogItem,
  ProviderQuotaSummary,
  ProviderTestResult,
  ProxyBrief,
  QuotaProbeStatus,
  StartedOAuthFlow,
  StatusResponse,
  TopologyResponse,
  UpdateApiKeyPayload,
  UpdateCheckResponse,
  UpdateComboPayload,
  UpdateCustomProviderPayload,
  UpdateIpQuotaLimitsPayload,
  UpdateProviderConfigPayload,
  UpdateProxyPayload,
  UsagePeriod,
  UsageSummary,
} from "./types";
const ROUTE_LOADERS = {
  "/": () => import("./views/DashboardView"),
  "/logs": () => import("./views/LogsView"),
  "/console": () => import("./views/ConsoleView"),
  "/providers": () => import("./views/ProvidersModelsView"),
  "/combos": () => import("./views/CombosView"),
  "/token-saver": () => import("./views/TokenSaverView"),
  "/bridge": () => import("./views/MultimodalBridgeView"),
  "/quotas": () => import("./views/QuotaTrackerView"),
  "/proxies": () => import("./views/ProxyPoolView"),
  "/cli-tools": () => import("./views/CliToolsView"),
  "/endpoint": () => import("./views/EndpointKeysView"),
  "/playground": () => import("./views/PlaygroundView"),
  "/settings": () => import("./views/SettingsView"),
} as const;

const prefetchedRoutes = new Set<string>();
function prefetchRoute(path: RoutePath) {
  if (prefetchedRoutes.has(path)) return;
  prefetchedRoutes.add(path);
  void ROUTE_LOADERS[path]();
}

const CliToolsView = lazy(() =>
  ROUTE_LOADERS["/cli-tools"]().then((m) => ({ default: m.CliToolsView })),
);
const CombosView = lazy(() =>
  ROUTE_LOADERS["/combos"]().then((m) => ({ default: m.CombosView })),
);
const DashboardView = lazy(() =>
  ROUTE_LOADERS["/"]().then((m) => ({ default: m.DashboardView })),
);
const EndpointKeysView = lazy(() =>
  ROUTE_LOADERS["/endpoint"]().then((m) => ({ default: m.EndpointKeysView })),
);
const LogsView = lazy(() =>
  ROUTE_LOADERS["/logs"]().then((m) => ({ default: m.LogsView })),
);
const ConsoleView = lazy(() =>
  ROUTE_LOADERS["/console"]().then((m) => ({ default: m.ConsoleView })),
);
const PlaygroundView = lazy(() =>
  ROUTE_LOADERS["/playground"]().then((m) => ({ default: m.PlaygroundView })),
);
const ProvidersModelsView = lazy(() =>
  ROUTE_LOADERS["/providers"]().then((m) => ({ default: m.ProvidersModelsView })),
);
const ProxyPoolView = lazy(() =>
  ROUTE_LOADERS["/proxies"]().then((m) => ({ default: m.ProxyPoolView })),
);
const QuotaTrackerView = lazy(() =>
  ROUTE_LOADERS["/quotas"]().then((m) => ({ default: m.QuotaTrackerView })),
);
const SettingsView = lazy(() =>
  ROUTE_LOADERS["/settings"]().then((m) => ({ default: m.SettingsView })),
);
const TokenSaverView = lazy(() =>
  ROUTE_LOADERS["/token-saver"]().then((m) => ({ default: m.TokenSaverView })),
);
const MultimodalBridgeView = lazy(() =>
  ROUTE_LOADERS["/bridge"]().then((m) => ({ default: m.MultimodalBridgeView })),
);

type ThemeMode = "light" | "dark";

function deepEqual(a: unknown, b: unknown): boolean {
  if (Object.is(a, b)) return true;
  if (a === null || b === null || typeof a !== "object" || typeof b !== "object") {
    return false;
  }
  if (Array.isArray(a)) {
    if (!Array.isArray(b) || a.length !== b.length) return false;
    for (let i = 0; i < a.length; i += 1) {
      if (!deepEqual(a[i], b[i])) return false;
    }
    return true;
  }
  if (Array.isArray(b)) return false;

  const objA = a as Record<string, unknown>;
  const objB = b as Record<string, unknown>;
  const keysA = Object.keys(objA);
  const keysB = Object.keys(objB);
  if (keysA.length !== keysB.length) return false;

  for (let i = 0; i < keysA.length; i += 1) {
    const key = keysA[i];
    if (!Object.prototype.hasOwnProperty.call(objB, key)) return false;
    if (!deepEqual(objA[key], objB[key])) return false;
  }
  return true;
}

function setIfChanged<S, T extends S>(setter: Dispatch<SetStateAction<S>>, next: T) {
  setter((prev) => (deepEqual(prev, next) ? prev : next));
}

const THEME_STORAGE_KEY = "tesie_theme";
const LEGACY_THEME_STORAGE_KEY = "tesroute_theme";
const SIDEBAR_COLLAPSED_STORAGE_KEY = "tesie_sidebar_collapsed";

function readInitialSidebarCollapsed(): boolean {
  try {
    return localStorage.getItem(SIDEBAR_COLLAPSED_STORAGE_KEY) === "true";
  } catch {
    return false;
  }
}

function normalizeRoutePath(pathname: string): RoutePath {
  const clean = pathname.replace(/\/+$/, "") || "/";
  if (clean === "/keys") return "/endpoint";
  const valid: RoutePath[] = [
    "/",
    "/logs",
    "/console",
    "/providers",
    "/combos",
    "/token-saver",
    "/bridge",
    "/quotas",
    "/proxies",
    "/cli-tools",
    "/endpoint",
    "/playground",
    "/settings",
  ];
  return valid.includes(clean as RoutePath) ? (clean as RoutePath) : "/";
}

function readInitialTheme(): ThemeMode {
  try {
    const saved =
      localStorage.getItem(THEME_STORAGE_KEY) ||
      localStorage.getItem(LEGACY_THEME_STORAGE_KEY);
    if (saved === "light" || saved === "dark") {
      document.documentElement.classList.toggle("dark", saved === "dark");
      return saved;
    }
  } catch {
    // ignore
  }
  const prefersDark =
    typeof window !== "undefined" &&
    window.matchMedia?.("(prefers-color-scheme: light)").matches === false;
  document.documentElement.classList.toggle("dark", prefersDark);
  return prefersDark ? "dark" : "light";
}

export function App() {
  const [route, setRoute] = useState<RoutePath>(() =>
    normalizeRoutePath(window.location.pathname),
  );
  const routeRef = useRef<RoutePath>(route);
  routeRef.current = route;
  const [theme, setTheme] = useState<ThemeMode>(() => readInitialTheme());
  const [sidebarCollapsed, setSidebarCollapsed] = useState<boolean>(() =>
    readInitialSidebarCollapsed(),
  );
  const [mobileNavOpen, setMobileNavOpen] = useState(false);

  const [period, setPeriod] = useState<UsagePeriod>("today");
  const [selectedProviderId, setSelectedProviderId] = useState<string | null>(() => {
    try {
      return new URLSearchParams(window.location.search).get("provider") || null;
    } catch {
      return null;
    }
  });
  const [selectedQuotaProviderId, setSelectedQuotaProviderId] = useState<string>("opencode");

  // Core gateway state
  const [loading, setLoading] = useState(true);
  const [logsRefreshSignal, setLogsRefreshSignal] = useState(0);
  const pollInFlightRef = useRef(false);
  const initialBootRef = useRef(false);
  const briefLoadedRef = useRef(false);
  const lastRoutePollRef = useRef<Record<string, number>>({});
  // Polls run every few seconds; without throttling a persistently failing
  // backend would notify on every tick.
  const lastPollErrorRef = useRef<{ at: number; message: string }>({ at: 0, message: "" });

  const [status, setStatus] = useState<StatusResponse | null>(null);
  const [topology, setTopology] = useState<TopologyResponse | null>(null);
  const [providersCatalog, setProvidersCatalog] = useState<ProviderCatalogItem[]>([]);
  const providersCatalogRef = useRef<ProviderCatalogItem[]>(providersCatalog);
  providersCatalogRef.current = providersCatalog;
  const [antigravityAccounts, setAntigravityAccounts] = useState<AntigravityAccountView[]>([]);
  const [codexAccounts, setCodexAccounts] = useState<CodexAccountView[]>([]);
  const [freebuffAccounts, setFreebuffAccounts] = useState<FreebuffAccountView[]>([]);
  const [freecodeAccounts, setFreecodeAccounts] = useState<FreecodeAccountView[]>([]);
  const [combos, setCombos] = useState<ComboRecord[]>([]);
  const [cliStatus, setCliStatus] = useState<CliToolsStatusMap | null>(null);
  const [proxies, setProxies] = useState<ProxyBrief[]>([]);
  const [proxyTestIntervalSec, setProxyTestIntervalSec] = useState<number>(15);
  const [lastAutoTestAt, setLastAutoTestAt] = useState<number | null>(null);
  const [ipQuotas, setIpQuotas] = useState<IpQuotaWithProxies[]>([]);
  const [providerQuotas, setProviderQuotas] = useState<ProviderQuotaSummary[]>([]);
  const [lastQuotaSyncAt, setLastQuotaSyncAt] = useState<number>(() => Date.now());
  const [quotaProbeStatus, setQuotaProbeStatus] = useState<QuotaProbeStatus | null>(null);
  const [probingQuotas, setProbingQuotas] = useState(false);
  const [usage, setUsage] = useState<UsageSummary | null>(null);
  const [keys, setKeys] = useState<ApiKeyView[]>([]);
  const [models, setModels] = useState<OpenAiModelEntry[]>([]);

  const [testingAllProxies, setTestingAllProxies] = useState(false);
  const [playgroundModel, setPlaygroundModel] = useState("oc/deepseek-v4.1-flash-free");

  // Toast feedback
  const [toast, setToast] = useState<{ text: string; isError: boolean } | null>(null);

  // Optional ADMIN_TOKEN unlock dialog
  const [authModalOpen, setAuthModalOpen] = useState(false);
  const [adminTokenInput, setAdminTokenInput] = useState(() => getStoredAdminToken());

  // Once-per-day new-tab update check popup
  const [updatePromptInfo, setUpdatePromptInfo] = useState<UpdateCheckResponse | null>(null);
  const updatePromptCheckedRef = useRef(false);

  const notify = useCallback((text: string, isError = false) => {
    setToast({ text, isError });
    setTimeout(() => {
      setToast((cur) => (cur?.text === text ? null : cur));
    }, 3600);
  }, []);

  useEffect(() => {
    document.documentElement.classList.toggle("dark", theme === "dark");
    const meta = document.querySelector<HTMLMetaElement>('meta[name="color-scheme"]');
    if (meta) {
      meta.content = theme;
    }
    try {
      localStorage.setItem(THEME_STORAGE_KEY, theme);
    } catch {
      // ignore
    }
  }, [theme]);

  useEffect(() => {
    const onStorage = (e: StorageEvent) => {
      if (e.key === THEME_STORAGE_KEY && (e.newValue === "light" || e.newValue === "dark")) {
        setTheme(e.newValue);
      }
    };
    window.addEventListener("storage", onStorage);
    return () => window.removeEventListener("storage", onStorage);
  }, []);

  const handleToggleTheme = useCallback(
    (e?: MouseEvent<HTMLButtonElement>) => {
      const nextTheme: ThemeMode = theme === "dark" ? "light" : "dark";
      const applyTheme = (target: ThemeMode) => {
        document.documentElement.classList.toggle("dark", target === "dark");
        const meta = document.querySelector<HTMLMetaElement>('meta[name="color-scheme"]');
        if (meta) {
          meta.content = target;
        }
        try {
          localStorage.setItem(THEME_STORAGE_KEY, target);
        } catch {
          // ignore
        }
        flushSync(() => setTheme(target));
      };

      const prefersReducedMotion =
        typeof window !== "undefined" &&
        window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;
      const doc = document as Document & {
        startViewTransition?: (cb: () => void) => {
          ready: Promise<void>;
          finished: Promise<void>;
        };
      };
      const startViewTransition = doc.startViewTransition?.bind(document);

      if (!startViewTransition || prefersReducedMotion) {
        applyTheme(nextTheme);
        return;
      }

      let x = window.innerWidth - 36;
      let y = 32;
      if (e) {
        if (e.clientX > 0 || e.clientY > 0) {
          x = e.clientX;
          y = e.clientY;
        } else {
          const rect = e.currentTarget.getBoundingClientRect();
          x = rect.left + rect.width / 2;
          y = rect.top + rect.height / 2;
        }
      }
      const endRadius = Math.hypot(
        Math.max(x, window.innerWidth - x),
        Math.max(y, window.innerHeight - y),
      );

      document.documentElement.classList.add("theme-transitioning");
      const transition = startViewTransition(() => {
        applyTheme(nextTheme);
      });

      transition.ready
        .then(() => {
          document.documentElement.animate(
            {
              clipPath: [
                `circle(0px at ${x}px ${y}px)`,
                `circle(${endRadius}px at ${x}px ${y}px)`,
              ],
            },
            {
              duration: 500,
              easing: "cubic-bezier(0.22, 1, 0.36, 1)",
              pseudoElement: "::view-transition-new(root)",
            },
          );
        })
        .catch(() => {
          // ignore interrupted transition
        });

      transition.finished.finally(() => {
        document.documentElement.classList.remove("theme-transitioning");
      });
    },
    [theme],
  );

  const handleToggleSidebarCollapse = useCallback(() => {
    setSidebarCollapsed((prev) => {
      const next = !prev;
      try {
        localStorage.setItem(SIDEBAR_COLLAPSED_STORAGE_KEY, String(next));
      } catch {
        // ignore
      }
      return next;
    });
  }, []);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "b") {
        const target = e.target as HTMLElement | null;
        if (
          target &&
          (target.tagName === "INPUT" ||
            target.tagName === "TEXTAREA" ||
            target.tagName === "SELECT" ||
            target.isContentEditable)
        ) {
          return;
        }
        e.preventDefault();
        handleToggleSidebarCollapse();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [handleToggleSidebarCollapse]);

  useEffect(() => {
    const onPopState = () => {
      startTransition(() => {
        setRoute(normalizeRoutePath(window.location.pathname));
      });
      try {
        setSelectedProviderId(new URLSearchParams(window.location.search).get("provider") || null);
      } catch {
        setSelectedProviderId(null);
      }
    };
    window.addEventListener("popstate", onPopState);
    return () => window.removeEventListener("popstate", onPopState);
  }, []);

  const navigate = useCallback((targetPath: RoutePath, query?: Record<string, string>) => {
    let url: string = targetPath;
    if (query && Object.keys(query).length > 0) {
      const sp = new URLSearchParams(query);
      url = `${targetPath}?${sp.toString()}`;
    }
    if (targetPath === "/providers") {
      setSelectedProviderId(query?.provider ?? null);
    }
    if (window.location.pathname + window.location.search !== url) {
      window.history.pushState({}, "", url);
    }
    startTransition(() => {
      setRoute(targetPath);
    });
    setMobileNavOpen(false);
    window.scrollTo({ top: 0, behavior: "auto" });
  }, []);

  const refreshLiveQuotas = useCallback(async () => {
    try {
      const [ipRes, pqRes, provCat] = await Promise.all([
        api.getIpQuotasWithMeta(),
        api.getProviderQuotasWithAccounts(),
        api.getProviders(),
      ]);
      setIfChanged(setIpQuotas, ipRes.ip_quotas);
      setIfChanged(setProviderQuotas, pqRes.providers);
      setIfChanged(setAntigravityAccounts, pqRes.antigravity_accounts);
      setIfChanged(setCodexAccounts, pqRes.codex_accounts);
      setIfChanged(setFreebuffAccounts, pqRes.freebuff_accounts);
      setIfChanged(setFreecodeAccounts, pqRes.freecode_accounts);
      setIfChanged(setProvidersCatalog, provCat);
      if (ipRes.probe_status) {
        setIfChanged(setQuotaProbeStatus, ipRes.probe_status);
      }
      setLastQuotaSyncAt(
        ipRes.probe_status?.last_probe_at || ipRes.refreshed_at || Date.now(),
      );
    } catch {
      // handled silently on background tick
    }
  }, []);

  const loadAll = useCallback(
    async (opts?: { silent?: boolean; periodOverride?: UsagePeriod }) => {
      const targetPeriod = opts?.periodOverride ?? period;
      try {
        const [st, topo, provCat, cmbs, cliSt, pxMeta, ipMeta, pqWithAccounts, usg, ks, mdls] =
          await Promise.all([
            api.getStatus(),
            api.getTopology(),
            api.getProviders(),
            api.getCombos(),
            api.getCliToolsStatus(),
            api.getProxiesBrief(),
            api.getIpQuotasWithMeta(),
            api.getProviderQuotasWithAccounts(),
            api.getUsage(targetPeriod, 50),
            api.getKeys(),
            api.getModels(),
          ]);
        initialBootRef.current = true;
        setIfChanged(setStatus, st);
        setIfChanged(setTopology, topo);
        setIfChanged(setProvidersCatalog, provCat);
        setIfChanged(setCombos, cmbs);
        setIfChanged(setCliStatus, cliSt);
        setIfChanged(setProxies, pxMeta.proxies);
        setProxyTestIntervalSec(pxMeta.test_interval_sec);
        setLastAutoTestAt(pxMeta.last_auto_test_at);
        setIfChanged(setIpQuotas, ipMeta.ip_quotas);
        if (ipMeta.probe_status) {
          setIfChanged(setQuotaProbeStatus, ipMeta.probe_status);
        }
        if (ipMeta.probe_status?.last_probe_at) {
          setLastQuotaSyncAt(ipMeta.probe_status.last_probe_at);
        } else if (!opts?.silent) {
          setLastQuotaSyncAt(ipMeta.refreshed_at);
        }
        setIfChanged(setProviderQuotas, pqWithAccounts.providers);
        setIfChanged(setAntigravityAccounts, pqWithAccounts.antigravity_accounts);
        setIfChanged(setCodexAccounts, pqWithAccounts.codex_accounts);
        setIfChanged(setFreebuffAccounts, pqWithAccounts.freebuff_accounts);
        setIfChanged(setFreecodeAccounts, pqWithAccounts.freecode_accounts);
        setIfChanged(setUsage, usg);
        setIfChanged(setKeys, ks);
        setIfChanged(setModels, mdls);
      } catch (err) {
        if (err instanceof ApiError && err.status === 401) {
          setAuthModalOpen(true);
        } else if (!opts?.silent) {
          notify(err instanceof Error ? err.message : "Failed to load gateway data", true);
        }
      } finally {
        setLoading(false);
      }
    },
    [notify, period],
  );

  const pollForRoute = useCallback(
    async (targetRoute: RoutePath) => {
      if (authModalOpen || pollInFlightRef.current) return;
      pollInFlightRef.current = true;
      lastRoutePollRef.current[targetRoute] = Date.now();
      try {
          if (targetRoute === "/") {
          const [st, topo, usg, pxMeta] = await Promise.all([
            api.getStatus(),
            api.getTopology(),
            api.getUsage(period, 50),
            api.getProxiesBrief(),
          ]);
          briefLoadedRef.current = true;
          setIfChanged(setStatus, st);
          setIfChanged(setTopology, topo);
          setIfChanged(setUsage, usg);
          setIfChanged(setProxies, pxMeta.proxies);
          setProxyTestIntervalSec(pxMeta.test_interval_sec);
          setLastAutoTestAt(pxMeta.last_auto_test_at);
        } else if (targetRoute === "/proxies") {
          // The pool table paginates and polls itself; loading the pool here
          // only duplicated a large request on every tick, so fetch brief metadata once on boot.
          if (!briefLoadedRef.current) {
            briefLoadedRef.current = true;
            const [st, pxMeta] = await Promise.all([api.getStatus(), api.getProxiesBrief()]);
            setIfChanged(setStatus, st);
            setIfChanged(setProxies, pxMeta.proxies);
            setProxyTestIntervalSec(pxMeta.test_interval_sec);
            setLastAutoTestAt(pxMeta.last_auto_test_at);
          } else {
            const st = await api.getStatus();
            setIfChanged(setStatus, st);
          }
        } else if (targetRoute === "/logs") {
          const [st, pxMeta] = await Promise.all([api.getStatus(), api.getProxiesBrief()]);
          briefLoadedRef.current = true;
          setIfChanged(setStatus, st);
          setIfChanged(setProxies, pxMeta.proxies);
          setProxyTestIntervalSec(pxMeta.test_interval_sec);
          setLastAutoTestAt(pxMeta.last_auto_test_at);
        } else if (targetRoute === "/console") {
          const st = await api.getStatus();
          setIfChanged(setStatus, st);
        } else if (targetRoute === "/quotas") {
          const [st, pxMeta, ipRes, pqRes, provCat] = await Promise.all([
            api.getStatus(),
            api.getProxiesBrief(),
            api.getIpQuotasWithMeta(),
            api.getProviderQuotasWithAccounts(),
            api.getProviders(),
          ]);
          briefLoadedRef.current = true;
          setIfChanged(setStatus, st);
          setIfChanged(setProxies, pxMeta.proxies);
          setProxyTestIntervalSec(pxMeta.test_interval_sec);
          setLastAutoTestAt(pxMeta.last_auto_test_at);
          setIfChanged(setIpQuotas, ipRes.ip_quotas);
          setIfChanged(setProviderQuotas, pqRes.providers);
          setIfChanged(setAntigravityAccounts, pqRes.antigravity_accounts);
          setIfChanged(setCodexAccounts, pqRes.codex_accounts);
          setIfChanged(setFreebuffAccounts, pqRes.freebuff_accounts);
      setIfChanged(setFreecodeAccounts, pqRes.freecode_accounts);
          setIfChanged(setProvidersCatalog, provCat);
          if (ipRes.probe_status) {
            setIfChanged(setQuotaProbeStatus, ipRes.probe_status);
          }
          setLastQuotaSyncAt(
            ipRes.probe_status?.last_probe_at || ipRes.refreshed_at || Date.now(),
          );
        } else if (targetRoute === "/providers") {
          const [st, pxMeta, provCat, ipRes, pqRes, mdls] = await Promise.all([
            api.getStatus(),
            api.getProxiesBrief(),
            api.getProviders(),
            api.getIpQuotasWithMeta(),
            api.getProviderQuotasWithAccounts(),
            api.getModels(),
          ]);
          briefLoadedRef.current = true;
          setIfChanged(setStatus, st);
          setIfChanged(setProxies, pxMeta.proxies);
          setProxyTestIntervalSec(pxMeta.test_interval_sec);
          setLastAutoTestAt(pxMeta.last_auto_test_at);
          setIfChanged(setProvidersCatalog, provCat);
          setIfChanged(setIpQuotas, ipRes.ip_quotas);
          setIfChanged(setProviderQuotas, pqRes.providers);
          setIfChanged(setAntigravityAccounts, pqRes.antigravity_accounts);
          setIfChanged(setCodexAccounts, pqRes.codex_accounts);
          setIfChanged(setFreebuffAccounts, pqRes.freebuff_accounts);
          setIfChanged(setFreecodeAccounts, pqRes.freecode_accounts);
          if (ipRes.probe_status) {
            setIfChanged(setQuotaProbeStatus, ipRes.probe_status);
          }
          setLastQuotaSyncAt(
            ipRes.probe_status?.last_probe_at || ipRes.refreshed_at || Date.now(),
          );
          setIfChanged(setModels, mdls);
        } else if (targetRoute === "/combos") {
          const [st, cmbs, provCat, mdls] = await Promise.all([
            api.getStatus(),
            api.getCombos(),
            api.getProviders(),
            api.getModels(),
          ]);
          setIfChanged(setStatus, st);
          setIfChanged(setCombos, cmbs);
          setIfChanged(setProvidersCatalog, provCat);
          setIfChanged(setModels, mdls);
        } else if (targetRoute === "/cli-tools") {
          const [st, cliSt, mdls, cmbs, ks] = await Promise.all([
            api.getStatus(),
            api.getCliToolsStatus(),
            api.getModels(),
            api.getCombos(),
            api.getKeys(),
          ]);
          setIfChanged(setStatus, st);
          setIfChanged(setCliStatus, cliSt);
          setIfChanged(setModels, mdls);
          setIfChanged(setCombos, cmbs);
          setIfChanged(setKeys, ks);
        } else if (targetRoute === "/endpoint") {
          const [st, ks, cmbs] = await Promise.all([
            api.getStatus(),
            api.getKeys(),
            api.getCombos(),
          ]);
          setIfChanged(setStatus, st);
          setIfChanged(setKeys, ks);
          setIfChanged(setCombos, cmbs);
        } else if (targetRoute === "/playground") {
          const [st, mdls, ks] = await Promise.all([
            api.getStatus(),
            api.getModels(),
            api.getKeys(),
          ]);
          setIfChanged(setStatus, st);
          setIfChanged(setModels, mdls);
          setIfChanged(setKeys, ks);
        } else if (targetRoute === "/bridge") {
          const [st, mdls] = await Promise.all([api.getStatus(), api.getModels()]);
          setIfChanged(setStatus, st);
          setIfChanged(setModels, mdls);
        } else {
          const st = await api.getStatus();
          setIfChanged(setStatus, st);
        }
      } catch (err) {
        if (err instanceof ApiError && err.status === 401) {
          setAuthModalOpen(true);
        } else {
          // Surface the failure: silently keeping the previous (or empty) data
          // makes a stuck backend look like "0 proxies, 0 requests".
          const message = err instanceof Error ? err.message : "Failed to refresh data";
          const now = Date.now();
          const last = lastPollErrorRef.current;
          if (message !== last.message || now - last.at > 60_000) {
            lastPollErrorRef.current = { at: now, message };
            notify(message, true);
          }
        }
      } finally {
        pollInFlightRef.current = false;
      }
    },
    [authModalOpen, notify, period],
  );

  // Initial route-scoped bootstrap load (other routes fetch lazily on visit)
  useEffect(() => {
    if (!initialBootRef.current) {
      initialBootRef.current = true;
      void pollForRoute(routeRef.current).finally(() => setLoading(false));
    }
  }, [pollForRoute]);

  // Check once per new tab load for an upstream release, respecting daily dismissal
  useEffect(() => {
    if (loading || authModalOpen || updatePromptCheckedRef.current) return;
    updatePromptCheckedRef.current = true;
    let cancelled = false;
    api
      .checkUpdate()
      .then((res) => {
        if (
          !cancelled &&
          res.update_available &&
          !isUpdatePromptDismissedToday(res.latest_version)
        ) {
          setUpdatePromptInfo(res);
        }
      })
      .catch(() => {
        // Silent background check: failures should never interrupt dashboard use
      });
    return () => {
      cancelled = true;
    };
  }, [loading, authModalOpen]);

  // Route-scoped, visibility-aware smart polling
  useEffect(() => {
    if (authModalOpen) return;

    const intervalMs =
      route === "/" || route === "/proxies"
        ? 5000
        : route === "/quotas" || route === "/providers" || route === "/logs" || route === "/console"
          ? 10_000
          : route === "/combos" || route === "/cli-tools" || route === "/endpoint"
            ? 15_000
            : 30_000;

    if (
      initialBootRef.current &&
      !document.hidden &&
      Date.now() - (lastRoutePollRef.current[route] ?? 0) > 4000
    ) {
      void pollForRoute(route);
    }

    const pollId = window.setInterval(() => {
      if (!document.hidden) {
        void pollForRoute(route);
      }
    }, intervalMs);

    const onVisibility = () => {
      if (!document.hidden && !authModalOpen) {
        void pollForRoute(route);
      }
    };
    document.addEventListener("visibilitychange", onVisibility);

    return () => {
      window.clearInterval(pollId);
      document.removeEventListener("visibilitychange", onVisibility);
    };
  }, [authModalOpen, pollForRoute, route]);

  // Dedicated 30-second live per-IP quota check loop (only on Overview; /providers & /quotas poll every 10s)
  useEffect(() => {
    if (authModalOpen) return;
    if (route !== "/") return;

    const quotaId = window.setInterval(() => {
      if (!document.hidden) {
        void refreshLiveQuotas();
      }
    }, 30_000);
    return () => window.clearInterval(quotaId);
  }, [authModalOpen, refreshLiveQuotas, route]);

  const refreshActiveRoute = useCallback(async () => {
    await pollForRoute(routeRef.current);
  }, [pollForRoute]);

  const handleChangePeriod = useCallback(
    (next: UsagePeriod) => {
      setPeriod(next);
      void (async () => {
        try {
          const nextUsage = await api.getUsage(next, 50);
          setUsage(nextUsage);
        } catch (err) {
          notify(err instanceof Error ? err.message : "Failed to switch period", true);
        }
      })();
    },
    [notify],
  );

  // Proxy pool actions (TesieCore built-in latency test, edit, batch delete & NODE - N naming)
  const handleCreateProxy = useCallback(
    async (payload: CreateProxyPayload) => {
      try {
        const created = await api.createProxy(payload);
        notify(`Added "${created.name}" to TesieCore pool`);
        await refreshActiveRoute();
      } catch (err) {
        notify(err instanceof Error ? err.message : "Failed to add proxy", true);
        throw err;
      }
    },
    [notify, refreshActiveRoute],
  );

  const handleUpdateProxy = useCallback(
    async (id: string, payload: UpdateProxyPayload) => {
      try {
        const updated = await api.updateProxy(id, payload);
        notify(`Updated proxy "${updated.name}"`);
        await refreshActiveRoute();
      } catch (err) {
        notify(err instanceof Error ? err.message : "Failed to update proxy", true);
        throw err;
      }
    },
    [notify, refreshActiveRoute],
  );

  const handleImportProxies = useCallback(
    async (urlsText: string) => {
      try {
        const res = await api.importProxies(urlsText);
        notify(`Imported ${res.imported} proxies with sequential NODE naming`);
        await refreshActiveRoute();
      } catch (err) {
        notify(err instanceof Error ? err.message : "Bulk import failed", true);
        throw err;
      }
    },
    [notify, refreshActiveRoute],
  );

  const handleDeleteProxy = useCallback(
    async (id: string, name: string) => {
      if (!window.confirm(`Remove "${name}" from the global proxy pool?`)) return;
      try {
        await api.deleteProxy(id);
        notify(`Removed "${name}" from pool`);
        await refreshActiveRoute();
      } catch (err) {
        notify(err instanceof Error ? err.message : "Failed to delete proxy", true);
      }
    },
    [notify, refreshActiveRoute],
  );

  const handleBatchDeleteProxies = useCallback(
    async (ids: string[]) => {
      if (ids.length === 0) return;
      try {
        const res = await api.batchDeleteProxies(ids);
        notify(`Deleted ${res.deleted} selected ${res.deleted === 1 ? "proxy" : "proxies"}`);
        await refreshActiveRoute();
      } catch (err) {
        notify(err instanceof Error ? err.message : "Batch delete failed", true);
        throw err;
      }
    },
    [notify, refreshActiveRoute],
  );

  const handleNormalizeProxyNames = useCallback(async () => {
    try {
      const res = await api.normalizeProxyNames();
      notify(
        res.renamed > 0
          ? `Standardized ${res.renamed} proxies to NODE - 1..N`
          : "All proxies already follow NODE - 1..N naming",
      );
      await refreshActiveRoute();
    } catch (err) {
      notify(err instanceof Error ? err.message : "Failed to normalize proxy names", true);
    }
  }, [notify, refreshActiveRoute]);

  const handleTestAllProxies = useCallback(async () => {
    setTestingAllProxies(true);
    try {
      const res = await api.testAllProxies();
      const healthy = res.tested.filter((t) => t.alive).length;
      notify(`TesieCore tested ${res.tested.length} proxies (${healthy} healthy)`);
      await refreshActiveRoute();
    } catch (err) {
      notify(err instanceof Error ? err.message : "TesieCore delay test failed", true);
    } finally {
      setTestingAllProxies(false);
    }
  }, [notify, refreshActiveRoute]);

  const handleTestSingleProxy = useCallback(
    async (id: string) => {
      try {
        const res = await api.testSingleProxy(id);
        if (res.alive && res.latency_ms !== null) {
          notify(`${res.proxy.name}: ${res.latency_ms}ms (healthy)`);
        } else {
          notify(`${res.proxy.name}: timed out in TesieCore`, true);
        }
        await refreshActiveRoute();
      } catch (err) {
        notify(err instanceof Error ? err.message : "Proxy test failed", true);
        throw err;
      }
    },
    [notify, refreshActiveRoute],
  );

  const handleUpdateTestInterval = useCallback(
    async (seconds: number) => {
      try {
        const res = await api.updateProxyTestInterval(seconds);
        setProxyTestIntervalSec(res.test_interval_sec);
        notify(`TesieCore auto-test interval set to ${res.test_interval_sec}s`);
      } catch (err) {
        notify(err instanceof Error ? err.message : "Failed to update test interval", true);
        throw err;
      }
    },
    [notify],
  );

  const handleUpdateTestConfig = useCallback(
    async (payload: { test_interval_sec?: number; test_url?: string }) => {
      try {
        const res = await api.updateProxyTestConfig(payload);
        setProxyTestIntervalSec(res.test_interval_sec);
        notify(
          res.test_url
            ? `Pool test settings updated (${res.test_interval_sec}s)`
            : `TesieCore auto-test interval set to ${res.test_interval_sec}s`,
        );
        return res;
      } catch (err) {
        notify(err instanceof Error ? err.message : "Failed to update pool test settings", true);
        throw err;
      }
    },
    [notify],
  );

  // Quota actions — live-verified upstream availability check before clearing cooldown
  const handleResetIpQuota = useCallback(
    async (ipKey: string) => {
      try {
        const res = await api.resetIpQuota(ipKey);
        notify(res.message, !res.reset);
        await refreshLiveQuotas();
      } catch (err) {
        notify(err instanceof Error ? err.message : "Failed to verify & reset IP quota", true);
      }
    },
    [notify, refreshLiveQuotas],
  );

  const handleResetAllCoolingQuotas = useCallback(async () => {
    try {
      const res = await api.resetAllCoolingIpQuotas();
      if (res.reset > 0) {
        notify(
          `Verified live: reset ${res.reset} ready IP${res.reset === 1 ? "" : "s"}${
            res.still_cooling > 0 ? ` (${res.still_cooling} still rate-limited)` : ""
          }`,
        );
      } else {
        notify(
          `Checked ${res.checked} cooling IP${res.checked === 1 ? "" : "s"} — upstream usage not yet available (${res.still_cooling} kept in cooldown)`,
          true,
        );
      }
      await refreshActiveRoute();
    } catch (err) {
      notify(err instanceof Error ? err.message : "Failed to verify cooling IPs", true);
    }
  }, [notify, refreshActiveRoute]);

  const handleProbeQuotasNow = useCallback(async () => {
    setProbingQuotas(true);
    try {
      const res = await api.probeIpQuotasNow();
      setIpQuotas(res.ip_quotas);
      setQuotaProbeStatus(res.probe_status);
      setLastQuotaSyncAt(res.probe_status.last_probe_at || res.summary.checked_at || Date.now());
      notify(
        `Probed ${res.summary.checked} IPs via minimal OpenCode request (${res.summary.ready} ready, ${res.summary.cooling} cooling)`,
      );
      await refreshActiveRoute();
    } catch (err) {
      notify(err instanceof Error ? err.message : "Live quota probe failed", true);
    } finally {
      setProbingQuotas(false);
    }
  }, [notify, refreshActiveRoute]);

  const handleUpdateIpQuotaLimits = useCallback(
    async (ipKey: string, payload: UpdateIpQuotaLimitsPayload) => {
      try {
        await api.updateIpQuotaLimits(ipKey, payload);
        notify(`Saved limits for ${ipKey}`);
        await refreshLiveQuotas();
      } catch (err) {
        notify(err instanceof Error ? err.message : "Failed to save IP limits", true);
        throw err;
      }
    },
    [notify, refreshLiveQuotas],
  );

  // Provider config & test actions
  const handleUpdateProviderConfig = useCallback(
    async (id: string, payload: UpdateProviderConfigPayload) => {
      const provLabel =
        providersCatalogRef.current.find((p) => p.id === id)?.name ||
        (id === "antigravity" ? "Antigravity" : id === "opencode" ? "OpenCode" : id);
      try {
        await api.updateProviderConfig(id, payload);
        if (payload.enabled !== undefined) {
          notify(payload.enabled ? `Enabled ${provLabel}` : `Disabled ${provLabel}`);
        } else if (payload.thinking_level !== undefined) {
          notify(`OpenCode thinking level set to ${payload.thinking_level}`);
        } else if (payload.routing_strategy !== undefined) {
          notify(`Set ${provLabel} routing strategy to ${payload.routing_strategy}`);
        } else if (payload.routing_sticky_requests !== undefined) {
          notify(
            `Set ${provLabel} sticky requests to ${payload.routing_sticky_requests} per node`,
          );
        } else if (payload.probe_interval_sec !== undefined) {
          notify(`Auto-saved ${provLabel} probe interval (${payload.probe_interval_sec}s)`);
        } else if (payload.probe_enabled !== undefined) {
          notify(
            payload.probe_enabled
              ? `Enabled ${provLabel} quota probes`
              : `Disabled ${provLabel} quota probes`,
          );
        } else {
          notify(`Saved ${provLabel} proxy & routing settings`);
        }
        await refreshActiveRoute();
      } catch (err) {
        notify(err instanceof Error ? err.message : "Failed to update provider settings", true);
        throw err;
      }
    },
    [notify, refreshActiveRoute],
  );

  const handleCreateCustomProvider = useCallback(
    async (payload: CreateCustomProviderPayload): Promise<string> => {
      try {
        const created = await api.createCustomProvider(payload);
        notify(`Created custom provider "${created.name}" (${created.prefix}/*)`);
        await refreshActiveRoute();
        return created.id;
      } catch (err) {
        notify(err instanceof Error ? err.message : "Failed to create custom provider", true);
        throw err;
      }
    },
    [notify, refreshActiveRoute],
  );

  const handleUpdateCustomProvider = useCallback(
    async (id: string, payload: UpdateCustomProviderPayload) => {
      try {
        const updated = await api.updateCustomProvider(id, payload);
        notify(`Saved custom provider "${updated.name}"`);
        await refreshActiveRoute();
      } catch (err) {
        notify(err instanceof Error ? err.message : "Failed to update custom provider", true);
        throw err;
      }
    },
    [notify, refreshActiveRoute],
  );

  const handleDeleteCustomProvider = useCallback(
    async (id: string, name: string) => {
      try {
        await api.deleteCustomProvider(id);
        notify(`Removed custom provider "${name}"`);
        await refreshActiveRoute();
      } catch (err) {
        notify(err instanceof Error ? err.message : "Failed to delete custom provider", true);
        throw err;
      }
    },
    [notify, refreshActiveRoute],
  );

  const handleRefreshCustomFavicon = useCallback(
    async (id: string) => {
      try {
        const res = await api.refreshCustomProviderFavicon(id);
        notify(
          res.favicon_url
            ? `Refreshed website icon for ${res.custom_provider.name}`
            : `No website icon found on ${res.custom_provider.base_url}`,
          !res.favicon_url,
        );
        await refreshActiveRoute();
      } catch (err) {
        notify(err instanceof Error ? err.message : "Failed to refresh favicon", true);
      }
    },
    [notify, refreshActiveRoute],
  );

  const handleFetchCustomModels = useCallback(
    async (id: string) => {
      try {
        if (id === "opencode" || id === "ovh" || id === "kilocode" || id === "freecode") {
          const res = await api.fetchProviderModels(id);
          notify(`Synced ${res.count ?? 0} live model(s) from ${res.name || id}`);
          await refreshActiveRoute();
        } else {
          const res = await api.fetchCustomProviderModels(id, true);
          notify(
            `Synced ${res.models.length} model(s) from ${res.custom_provider.name}`,
          );
          await refreshActiveRoute();
        }
      } catch (err) {
        notify(err instanceof Error ? err.message : "Failed to fetch upstream /models", true);
      }
    },
    [notify, refreshActiveRoute],
  );

  const handleTestProvider = useCallback(
    async (id: string): Promise<ProviderTestResult> => {
      const res = await api.testProvider(id);
      if (res.ok) {
        notify(`${id}: ${res.message}`);
      } else {
        notify(`${id}: ${res.message}`, true);
      }
      return res;
    },
    [notify],
  );

  // Antigravity OAuth & Account Management actions
  const handleStartAntigravityOAuth = useCallback((): Promise<StartedOAuthFlow> => {
    return api.startAntigravityOAuth();
  }, []);

  const handlePollAntigravityOAuth = useCallback(
    async (state: string): Promise<OAuthSessionPollStatus> => {
      const res = await api.pollAntigravityOAuth(state);
      if (res.status === "completed") {
        notify(`Connected Antigravity Google account ${res.email || ""}`.trim());
        await refreshActiveRoute();
      }
      return res;
    },
    [notify, refreshActiveRoute],
  );

  const handleCompleteAntigravityOAuth = useCallback(
    async (payload: { callback_url: string; redirect_uri?: string }) => {
      const res = await api.completeAntigravityOAuth(payload);
      setAntigravityAccounts(res.accounts);
      notify("Connected Antigravity Google account");
      await refreshActiveRoute();
    },
    [notify, refreshActiveRoute],
  );

  const handleImportAntigravityAccount = useCallback(
    async (payload: {
      name?: string;
      email?: string;
      refresh_token: string;
      project_id?: string;
    }) => {
      const res = await api.importAntigravityAccount(payload);
      setAntigravityAccounts(res.accounts);
      notify("Imported Antigravity Google account & synced Cloud Code quotas");
      await refreshActiveRoute();
    },
    [notify, refreshActiveRoute],
  );

  const handleRefreshAntigravityQuotas = useCallback(async () => {
    try {
      const res = await api.refreshAntigravityQuotas();
      setAntigravityAccounts(res.accounts);
      notify(`Refreshed Cloud Code quotas for ${res.refreshed} Antigravity account(s)`);
      await refreshActiveRoute();
    } catch (err) {
      notify(err instanceof Error ? err.message : "Failed to refresh Antigravity quotas", true);
    }
  }, [notify, refreshActiveRoute]);

  const handleRefreshSingleAntigravityQuota = useCallback(
    async (id: string) => {
      try {
        const res = await api.refreshSingleAntigravityQuota(id);
        setAntigravityAccounts(res.accounts);
        notify("Synced Cloud Code model quotas");
        await refreshActiveRoute();
      } catch (err) {
        notify(err instanceof Error ? err.message : "Failed to sync account quota", true);
      }
    },
    [notify, refreshActiveRoute],
  );

  const handleCompleteCodexOAuth = useCallback(
    async (payload: {
      callback_url: string;
      redirect_uri?: string;
      code_verifier?: string;
    }) => {
      const res = await api.completeCodexOAuth(payload);
      setCodexAccounts(res.accounts);
      notify("Connected OpenAI Codex account & synced rolling quotas");
      await refreshActiveRoute();
    },
    [notify, refreshActiveRoute],
  );

  const handleImportCodexAccount = useCallback(
    async (payload: { label?: string; email_hint?: string; refresh_token: string }) => {
      const res = await api.importCodexAccount(payload);
      setCodexAccounts(res.accounts);
      notify("Imported OpenAI Codex account & synced rolling quotas");
      await refreshActiveRoute();
    },
    [notify, refreshActiveRoute],
  );

  const handleRefreshCodexQuotas = useCallback(async () => {
    try {
      const res = await api.refreshCodexQuotas();
      setCodexAccounts(res.accounts);
      notify(`Refreshed rolling quotas for ${res.refreshed} OpenAI Codex account(s)`);
      await refreshActiveRoute();
    } catch (err) {
      notify(err instanceof Error ? err.message : "Failed to refresh Codex quotas", true);
    }
  }, [notify, refreshActiveRoute]);

  const handleRefreshSingleCodexQuota = useCallback(
    async (id: string) => {
      try {
        const res = await api.refreshSingleCodexQuota(id);
        setCodexAccounts(res.accounts);
        notify("Synced OpenAI Codex rolling limits");
        await refreshActiveRoute();
      } catch (err) {
        notify(err instanceof Error ? err.message : "Failed to sync Codex quota", true);
      }
    },
    [notify, refreshActiveRoute],
  );

  const handleImportFreebuffAccount = useCallback(
    async (payload: { label?: string; email_hint?: string; auth_token: string }) => {
      const res = await api.importFreebuffAccount(payload);
      setFreebuffAccounts(res.accounts);
      notify("Imported Freebuff account");
      await refreshActiveRoute();
    },
    [notify, refreshActiveRoute],
  );

  const handleRefreshFreebuffQuotas = useCallback(async () => {
    try {
      const res = await api.refreshFreebuffQuotas();
      setFreebuffAccounts(res.accounts);
      notify(`Refreshed quota snapshots for ${res.refreshed} Freebuff account(s)`);
      await refreshActiveRoute();
    } catch (err) {
      notify(err instanceof Error ? err.message : "Failed to refresh Freebuff quotas", true);
    }
  }, [notify, refreshActiveRoute]);

  const handleRefreshSingleFreebuffQuota = useCallback(
    async (id: string) => {
      try {
        const res = await api.refreshSingleFreebuffQuota(id);
        setFreebuffAccounts(res.accounts);
        notify("Refreshed Freebuff account quota");
        await refreshActiveRoute();
      } catch (err) {
        notify(err instanceof Error ? err.message : "Failed to refresh Freebuff quota", true);
      }
    },
    [notify, refreshActiveRoute],
  );

  const handleImportFreecodeAccount = useCallback(
    async (payload: { label?: string; email_hint?: string; auth_token: string }) => {
      const res = await api.importFreecodeAccount(payload);
      setFreecodeAccounts(res.accounts);
      notify("Imported FreeCode account");
      await refreshActiveRoute();
    },
    [notify, refreshActiveRoute],
  );

  const handleRefreshFreecodeQuotas = useCallback(async () => {
    try {
      const res = await api.refreshFreecodeQuotas();
      setFreecodeAccounts(res.accounts);
      notify(`Refreshed quota snapshots for ${res.refreshed} FreeCode account(s)`);
      await refreshActiveRoute();
    } catch (err) {
      notify(err instanceof Error ? err.message : "Failed to refresh FreeCode quotas", true);
    }
  }, [notify, refreshActiveRoute]);

  const handleRefreshSingleFreecodeQuota = useCallback(
    async (id: string) => {
      try {
        const res = await api.refreshSingleFreecodeQuota(id);
        setFreecodeAccounts(res.accounts);
        notify("Refreshed FreeCode account quota");
        await refreshActiveRoute();
      } catch (err) {
        notify(err instanceof Error ? err.message : "Failed to refresh FreeCode quota", true);
      }
    },
    [notify, refreshActiveRoute],
  );

  const handleRedeemCodexCredit = useCallback(
    async (id: string) => {
      try {
        const res = await api.redeemCodexResetCredit(id);
        setCodexAccounts(res.accounts);
        notify("Successfully redeemed 1 reset credit! Cooldown cleared.");
        await refreshActiveRoute();
      } catch (err) {
        notify(err instanceof Error ? err.message : "Failed to redeem reset credit", true);
      }
    },
    [notify, refreshActiveRoute],
  );

  const handleUpdateAccountConnection = useCallback(
    async (id: string, payload: { name?: string; enabled?: boolean; reset_cooldown?: boolean }) => {
      try {
        await api.updateConnection(id, payload);
        notify("Updated account connection");
        await refreshActiveRoute();
      } catch (err) {
        notify(err instanceof Error ? err.message : "Failed to update account", true);
      }
    },
    [notify, refreshActiveRoute],
  );

  const handleDeleteAccountConnection = useCallback(
    async (id: string, label: string) => {
      if (!window.confirm(`Disconnect Antigravity account "${label}"?`)) return;
      try {
        await api.deleteConnection(id);
        notify(`Disconnected "${label}"`);
        await refreshActiveRoute();
      } catch (err) {
        notify(err instanceof Error ? err.message : "Failed to delete account", true);
      }
    },
    [notify, refreshActiveRoute],
  );

  // Combo actions
  const handleCreateCombo = useCallback(
    async (payload: CreateComboPayload) => {
      try {
        const created = await api.createCombo(payload);
        notify(`Created combo "${created.name}"`);
        await refreshActiveRoute();
      } catch (err) {
        notify(err instanceof Error ? err.message : "Failed to create combo", true);
        throw err;
      }
    },
    [notify, refreshActiveRoute],
  );

  const handleUpdateCombo = useCallback(
    async (id: string, payload: UpdateComboPayload) => {
      try {
        await api.updateCombo(id, payload);
        notify("Updated combo");
        await refreshActiveRoute();
      } catch (err) {
        notify(err instanceof Error ? err.message : "Failed to update combo", true);
        throw err;
      }
    },
    [notify, refreshActiveRoute],
  );

  const handleDeleteCombo = useCallback(
    async (id: string, name: string) => {
      if (!window.confirm(`Delete combo "${name}"?`)) return;
      try {
        await api.deleteCombo(id);
        notify(`Deleted combo "${name}"`);
        await refreshActiveRoute();
      } catch (err) {
        notify(err instanceof Error ? err.message : "Failed to delete combo", true);
      }
    },
    [notify, refreshActiveRoute],
  );

  // CLI Tools actions
  const handleApplyOpenCode = useCallback(
    async (payload: ApplyOpenCodeCliPayload) => {
      try {
        await api.applyOpenCodeCli(payload);
        notify("Configured OpenCode CLI (~/.config/opencode/opencode.json)");
        await refreshActiveRoute();
      } catch (err) {
        notify(err instanceof Error ? err.message : "Failed to configure OpenCode", true);
        throw err;
      }
    },
    [notify, refreshActiveRoute],
  );

  const handleResetOpenCode = useCallback(async () => {
    try {
      await api.resetOpenCodeCli();
      notify("Removed Tesie from OpenCode config");
      await refreshActiveRoute();
    } catch (err) {
      notify(err instanceof Error ? err.message : "Failed to reset OpenCode", true);
    }
  }, [notify, refreshActiveRoute]);

  const handleApplyClaude = useCallback(
    async (payload: ApplyClaudeCliPayload) => {
      try {
        await api.applyClaudeCli(payload);
        notify("Configured Claude Code CLI (~/.claude/settings.json)");
        await refreshActiveRoute();
      } catch (err) {
        notify(err instanceof Error ? err.message : "Failed to configure Claude Code", true);
        throw err;
      }
    },
    [notify, refreshActiveRoute],
  );

  const handleResetClaude = useCallback(async () => {
    try {
      await api.resetClaudeCli();
      notify("Reset Claude Code settings");
      await refreshActiveRoute();
    } catch (err) {
      notify(err instanceof Error ? err.message : "Failed to reset Claude Code", true);
    }
  }, [notify, refreshActiveRoute]);

  const handleApplyCodex = useCallback(
    async (payload: ApplyCodexCliPayload) => {
      try {
        await api.applyCodexCli(payload);
        notify("Configured Codex CLI (~/.codex/config.toml)");
        await refreshActiveRoute();
      } catch (err) {
        notify(err instanceof Error ? err.message : "Failed to configure Codex", true);
        throw err;
      }
    },
    [notify, refreshActiveRoute],
  );

  const handleResetCodex = useCallback(async () => {
    try {
      await api.resetCodexCli();
      notify("Reset Codex CLI config");
      await refreshActiveRoute();
    } catch (err) {
      notify(err instanceof Error ? err.message : "Failed to reset Codex", true);
    }
  }, [notify, refreshActiveRoute]);

  // API key actions
  const handleCreateKey = useCallback(
    async (payload: CreateApiKeyPayload): Promise<CreatedApiKeyResponse> => {
      try {
        const created = await api.createKey(payload);
        notify(`Created API key "${created.name}"`);
        await refreshActiveRoute();
        return created;
      } catch (err) {
        notify(err instanceof Error ? err.message : "Failed to create API key", true);
        throw err;
      }
    },
    [notify, refreshActiveRoute],
  );

  const handleUpdateKey = useCallback(
    async (id: string, payload: UpdateApiKeyPayload) => {
      try {
        await api.updateKey(id, payload);
        notify("Updated client API key");
        await refreshActiveRoute();
      } catch (err) {
        notify(err instanceof Error ? err.message : "Failed to update API key", true);
      }
    },
    [notify, refreshActiveRoute],
  );

  const handleDeleteKey = useCallback(
    async (id: string, name: string) => {
      if (!window.confirm(`Delete client API key "${name}"?`)) return;
      try {
        await api.deleteKey(id);
        notify(`Deleted API key "${name}"`);
        await refreshActiveRoute();
      } catch (err) {
        notify(err instanceof Error ? err.message : "Failed to delete API key", true);
      }
    },
    [notify, refreshActiveRoute],
  );

  const handleTestModel = useCallback(
    (modelId: string) => {
      setPlaygroundModel(modelId);
      navigate("/playground");
    },
    [navigate],
  );

  const handleModelsChanged = useCallback(async () => {
    await refreshActiveRoute();
  }, [refreshActiveRoute]);

  const handleSaveAdminToken = useCallback(
    (e: React.FormEvent) => {
      e.preventDefault();
      setStoredAdminToken(adminTokenInput);
      setAuthModalOpen(false);
      void loadAll();
    },
    [adminTokenInput, loadAll],
  );

  const allNavItems = useMemo(() => NAV_GROUPS.flatMap((g) => g.items), []);
  const currentMeta = useMemo(
    () => allNavItems.find((i) => i.path === route) ?? allNavItems[0],
    [allNavItems, route],
  );
  const sampleModel = useMemo(
    () => combos.find((c) => c.enabled)?.name || "oc/deepseek-v4.1-flash-free",
    [combos],
  );
  const coreOnline = Boolean(status?.core_healthy ?? status?.mihomo_healthy);
  const externalProxies = useMemo(() => proxies.filter((p) => !p.is_direct), [proxies]);
  const { healthyProxiesCount, timeoutProxiesCount, avgProxyLatencyMs } = useMemo(() => {
    let healthy = 0;
    let timedOut = 0;
    let delaySum = 0;
    let delayCount = 0;
    for (const p of externalProxies) {
      if (p.alive) {
        healthy += 1;
        if (p.latency_ms !== null && p.latency_ms > 0) {
          delaySum += p.latency_ms;
          delayCount += 1;
        }
      } else {
        timedOut += 1;
      }
    }
    return {
      healthyProxiesCount: healthy,
      timeoutProxiesCount: timedOut,
      avgProxyLatencyMs: delayCount > 0 ? Math.round(delaySum / delayCount) : null,
    };
  }, [externalProxies]);

  const handleInspectProviderQuota = useCallback(
    (pid: string) => {
      setSelectedQuotaProviderId(pid);
      navigate("/quotas");
    },
    [navigate],
  );
  const handleOpenAllLogs = useCallback(() => navigate("/logs"), [navigate]);
  const handleSelectProvider = useCallback(
    (pid: string | null) => {
      setSelectedProviderId(pid);
      navigate("/providers", pid ? { provider: pid } : undefined);
    },
    [navigate],
  );
  const handleOpenProxyPool = useCallback(() => navigate("/proxies"), [navigate]);
  const handleOpenProviders = useCallback(() => navigate("/providers"), [navigate]);
  const handleOpenCliTools = useCallback(() => navigate("/cli-tools"), [navigate]);
  const handleOpenProviderSettings = useCallback(
    (pid: string) => {
      setSelectedProviderId(pid);
      navigate("/providers", { provider: pid });
    },
    [navigate],
  );
  const handlePlaygroundCompleted = useCallback(() => {
    setLogsRefreshSignal((n) => n + 1);
    void refreshActiveRoute();
  }, [refreshActiveRoute]);
  const handleSettingsReloadAll = useCallback(async () => {
    await loadAll({ silent: true });
  }, [loadAll]);
  const handleAutostartChanged = useCallback((enabled: boolean) => {
    setStatus((prev) => (prev ? { ...prev, auto_start_enabled: enabled } : prev));
  }, []);

  const handleCloseMobileNav = useCallback(() => setMobileNavOpen(false), []);
  const handleOpenMobileNav = useCallback(() => setMobileNavOpen(true), []);
  const handleCloseUpdatePrompt = useCallback(() => setUpdatePromptInfo(null), []);
  const handleCloseAuthModal = useCallback(() => setAuthModalOpen(false), []);

  return (
    <div className="flex min-h-screen bg-[var(--bg-canvas)] text-[var(--text-primary)]">
      <Sidebar
        route={route}
        collapsed={sidebarCollapsed}
        onToggleCollapse={handleToggleSidebarCollapse}
        mobileOpen={mobileNavOpen}
        onCloseMobile={handleCloseMobileNav}
        onNavigate={navigate}
        onPrefetch={prefetchRoute}
        providersCount={providersCatalog.length}
        combosCount={combos.length}
        coreOnline={coreOnline}
        loading={loading}
        healthyProxiesCount={healthyProxiesCount}
        timeoutProxiesCount={timeoutProxiesCount}
        totalExternalProxies={externalProxies.length}
        avgProxyLatencyMs={avgProxyLatencyMs}
        proxyTestIntervalSec={proxyTestIntervalSec}
      />

      {/* Main Content */}
      <div className="flex min-w-0 flex-1 flex-col">
        <header className="mx-auto flex w-full max-w-[1560px] items-center justify-between gap-3 px-4 pt-5 pb-1 sm:px-6">
          <div className="flex min-w-0 items-center gap-3">
            <button
              type="button"
              onClick={handleOpenMobileNav}
              className="rounded-lg border border-[var(--border-subtle)] p-2 text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] lg:hidden"
              aria-label="Open navigation"
            >
              <Menu className="h-4 w-4" />
            </button>
            <div className="min-w-0">
              <h1 className="truncate text-lg font-semibold tracking-tight text-[var(--text-primary)]">
                {currentMeta.label}
              </h1>
              <p className="hidden truncate text-xs text-[var(--text-muted)] sm:block">
                {currentMeta.subtitle}
              </p>
            </div>
          </div>

          <div className="flex shrink-0 items-center">
            <ThemeSwitch theme={theme} onToggle={handleToggleTheme} />
          </div>
        </header>

        <main className="mx-auto w-full max-w-[1560px] flex-1 px-4 pt-4 pb-6 sm:px-6">
          <div key={route} className="animate-view-enter">
            <Suspense fallback={<DashboardSkeleton />}>
            {route === "/" && (
              <DashboardView
                period={period}
                onChangePeriod={handleChangePeriod}
                usage={usage}
                topology={topology}
                providers={providersCatalog}
                loading={loading}
                onInspectProviderQuota={handleInspectProviderQuota}
                onOpenAllLogs={handleOpenAllLogs}
              />
            )}

            {route === "/logs" && (
              <LogsView
                proxies={proxies}
                refreshSignal={logsRefreshSignal}
                onNotify={notify}
              />
            )}

            {route === "/console" && <ConsoleView onNotify={notify} />}

            {route === "/providers" && (
              <ProvidersModelsView
                providers={providersCatalog}
                proxies={proxies}
                models={models}
                ipQuotas={ipQuotas}
                antigravityAccounts={antigravityAccounts}
                codexAccounts={codexAccounts}
                freebuffAccounts={freebuffAccounts}
                freecodeAccounts={freecodeAccounts}
                initialProviderId={selectedProviderId}
                onSelectProvider={handleSelectProvider}
                lastQuotaSyncAt={lastQuotaSyncAt}
                quotaProbeStatus={quotaProbeStatus}
                probingQuotas={probingQuotas}
                loading={loading}
                onTestModel={handleTestModel}
                onOpenQuotaTracker={handleInspectProviderQuota}
                onOpenProxyPool={handleOpenProxyPool}
                onRefreshQuotas={refreshLiveQuotas}
                onProbeQuotasNow={handleProbeQuotasNow}
                onUpdateProviderConfig={handleUpdateProviderConfig}
                onTestProvider={handleTestProvider}
                onStartAntigravityOAuth={handleStartAntigravityOAuth}
                onPollAntigravityOAuth={handlePollAntigravityOAuth}
                onCompleteAntigravityOAuth={handleCompleteAntigravityOAuth}
                onImportAntigravityAccount={handleImportAntigravityAccount}
                onRefreshAntigravityQuotas={handleRefreshAntigravityQuotas}
                onRefreshSingleAntigravityQuota={handleRefreshSingleAntigravityQuota}
                onStartCodexOAuth={api.startCodexOAuth}
                onPollCodexOAuth={api.pollCodexOAuth}
                onCompleteCodexOAuth={handleCompleteCodexOAuth}
                onImportCodexAccount={handleImportCodexAccount}
                onRefreshCodexQuotas={handleRefreshCodexQuotas}
                onRefreshSingleCodexQuota={handleRefreshSingleCodexQuota}
                onRedeemCodexCredit={handleRedeemCodexCredit}
                onStartFreebuffOAuth={api.startFreebuffOAuth}
                onPollFreebuffOAuth={api.pollFreebuffOAuth}
                onImportFreebuffAccount={handleImportFreebuffAccount}
                onRefreshFreebuffQuotas={handleRefreshFreebuffQuotas}
                onRefreshSingleFreebuffQuota={handleRefreshSingleFreebuffQuota}
                onStartFreecodeOAuth={api.startFreecodeOAuth}
                onPollFreecodeOAuth={api.pollFreecodeOAuth}
                onImportFreecodeAccount={handleImportFreecodeAccount}
                onRefreshFreecodeQuotas={handleRefreshFreecodeQuotas}
                onRefreshSingleFreecodeQuota={handleRefreshSingleFreecodeQuota}
                onUpdateAccountConnection={handleUpdateAccountConnection}
                onDeleteAccountConnection={handleDeleteAccountConnection}
                onCreateCustomProvider={handleCreateCustomProvider}
                onUpdateCustomProvider={handleUpdateCustomProvider}
                onDeleteCustomProvider={handleDeleteCustomProvider}
                onRefreshCustomFavicon={handleRefreshCustomFavicon}
                onFetchCustomModels={handleFetchCustomModels}
                onModelsChanged={handleModelsChanged}
              />
            )}

            {route === "/combos" && (
              <CombosView
                combos={combos}
                models={models}
                providers={providersCatalog}
                loading={loading}
                onCreateCombo={handleCreateCombo}
                onUpdateCombo={handleUpdateCombo}
                onDeleteCombo={handleDeleteCombo}
                onTestModel={handleTestModel}
              />
            )}

            {route === "/token-saver" && (
              <TokenSaverView onNotify={notify} />
            )}

            {route === "/bridge" && (
              <MultimodalBridgeView models={models} onNotify={notify} />
            )}

            {route === "/quotas" && (
              <QuotaTrackerView
                providers={providersCatalog}
                providerQuotas={providerQuotas}
                ipQuotas={ipQuotas}
                proxies={proxies}
                antigravityAccounts={antigravityAccounts}
                codexAccounts={codexAccounts}
                freebuffAccounts={freebuffAccounts}
                freecodeAccounts={freecodeAccounts}
                initialProviderId={selectedQuotaProviderId}
                lastQuotaSyncAt={lastQuotaSyncAt}
                quotaProbeStatus={quotaProbeStatus}
                probingQuotas={probingQuotas}
                loading={loading}
                onNotify={notify}
                onOpenProviderSettings={handleOpenProviderSettings}
                onRefreshQuotas={refreshLiveQuotas}
                onProbeQuotasNow={handleProbeQuotasNow}
                onResetIpQuota={handleResetIpQuota}
                onResetAllCooling={handleResetAllCoolingQuotas}
                onUpdateIpQuotaLimits={handleUpdateIpQuotaLimits}
                onUpdateProviderConfig={handleUpdateProviderConfig}
                onRefreshAntigravityQuotas={handleRefreshAntigravityQuotas}
                onRefreshSingleAntigravityQuota={handleRefreshSingleAntigravityQuota}
                onRefreshCodexQuotas={handleRefreshCodexQuotas}
                onRefreshSingleCodexQuota={handleRefreshSingleCodexQuota}
                onRedeemCodexCredit={handleRedeemCodexCredit}
                onRefreshFreebuffQuotas={handleRefreshFreebuffQuotas}
                onRefreshSingleFreebuffQuota={handleRefreshSingleFreebuffQuota}
                onRefreshFreecodeQuotas={handleRefreshFreecodeQuotas}
                onRefreshSingleFreecodeQuota={handleRefreshSingleFreecodeQuota}
                onUpdateAccountConnection={handleUpdateAccountConnection}
              />
            )}

            {route === "/proxies" && (
              <ProxyPoolView
                testIntervalSec={proxyTestIntervalSec}
                lastAutoTestAt={lastAutoTestAt}
                loading={loading}
                testingAll={testingAllProxies}
                onCreateProxy={handleCreateProxy}
                onUpdateProxy={handleUpdateProxy}
                onImportProxies={handleImportProxies}
                onDeleteProxy={handleDeleteProxy}
                onBatchDeleteProxies={handleBatchDeleteProxies}
                onNormalizeProxyNames={handleNormalizeProxyNames}
                onTestAll={handleTestAllProxies}
                onTestOne={handleTestSingleProxy}
                onUpdateTestInterval={handleUpdateTestInterval}
                onUpdateTestConfig={handleUpdateTestConfig}
                onOpenProviders={handleOpenProviders}
              />
            )}

            {route === "/cli-tools" && (
              <CliToolsView
                cliStatus={cliStatus}
                models={models}
                combos={combos}
                keys={keys}
                loading={loading}
                onApplyOpenCode={handleApplyOpenCode}
                onResetOpenCode={handleResetOpenCode}
                onApplyClaude={handleApplyClaude}
                onResetClaude={handleResetClaude}
                onApplyCodex={handleApplyCodex}
                onResetCodex={handleResetCodex}
                onCreateKey={handleCreateKey}
              />
            )}

            {route === "/endpoint" && (
              <EndpointKeysView
                keys={keys}
                sampleModel={sampleModel}
                loading={loading}
                onCreateKey={handleCreateKey}
                onUpdateKey={handleUpdateKey}
                onDeleteKey={handleDeleteKey}
                onOpenCliTools={handleOpenCliTools}
              />
            )}

            {route === "/playground" && (
              <PlaygroundView
                models={models}
                keys={keys}
                initialModel={playgroundModel}
                onCompleted={handlePlaygroundCompleted}
              />
            )}

            {route === "/settings" && (
              <SettingsView
                onNotify={notify}
                onReloadAll={handleSettingsReloadAll}
                onAutostartChanged={handleAutostartChanged}
              />
            )}
            </Suspense>
          </div>
        </main>
      </div>

      {/* Toast Notification */}
      {toast && (
        <div
          role="status"
          className={`animate-toast-in fixed bottom-5 right-5 z-50 flex max-w-sm items-center gap-2 rounded-xl border px-4 py-2.5 text-xs font-medium shadow-[var(--shadow-float)] ${
            toast.isError
              ? "border-[color-mix(in_srgb,var(--danger)_35%,transparent)] bg-[var(--bg-surface)] text-[var(--danger)]"
              : "border-[color-mix(in_srgb,var(--success)_35%,transparent)] bg-[var(--bg-surface)] text-[var(--text-primary)]"
          }`}
        >
          {toast.isError ? (
            <AlertCircle className="h-4 w-4 shrink-0 text-[var(--danger)]" />
          ) : (
            <CheckCircle2 className="h-4 w-4 shrink-0 text-[var(--success)]" />
          )}
          <span>{toast.text}</span>
        </div>
      )}

      {/* Daily Update Available Prompt (shown once per local day on new tab open) */}
      <UpdatePromptModal
        info={updatePromptInfo}
        onClose={handleCloseUpdatePrompt}
        onNotify={notify}
      />

      {/* Optional Dashboard Password Prompt (shown automatically if server responds 401) */}
      <Modal
        open={authModalOpen}
        title="Unlock Tesie Dashboard"
        onClose={handleCloseAuthModal}
      >
        <form onSubmit={handleSaveAdminToken} className="space-y-4">
          <p className="text-xs leading-relaxed text-[var(--text-muted)]">
            This Tesie gateway has Dashboard Password Protection enabled. Enter your Dashboard
            Password (or server <code className="font-mono">ADMIN_TOKEN</code>) to continue. You
            can manage or remove this lock anytime in Settings.
          </p>
          <div>
            <label className="mb-1 block text-xs font-medium text-[var(--text-secondary)]">
              Dashboard Password
            </label>
            <input
              type="password"
              placeholder="Enter dashboard password…"
              value={adminTokenInput}
              onChange={(e) => setAdminTokenInput(e.target.value)}
              className={`${INPUT_CLASS} font-mono`}
            />
          </div>
          <div className="flex justify-end gap-2 pt-2">
            <Button variant="secondary" size="md" onClick={() => setAuthModalOpen(false)}>
              Cancel
            </Button>
            <Button type="submit" variant="primary" size="md">
              Unlock &amp; reconnect
            </Button>
          </div>
        </form>
      </Modal>
    </div>
  );
}

export default App;

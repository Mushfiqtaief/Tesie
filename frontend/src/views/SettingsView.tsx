import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  ArrowRightLeft,
  ArrowUpCircle,
  Check,
  Copy,
  Database,
  Download,
  ExternalLink,
  Github,
  HardDrive,
  Loader2,
  Lock,
  LockOpen,
  Power,
  RefreshCw,
  RotateCcw,
  Settings2,
  Shield,
  ShieldCheck,
  SlidersHorizontal,
  Sparkles,
  Trash2,
  Upload,
  Zap,
} from "lucide-react";
import { api, setStoredAdminToken } from "../api";
import {
  Button,
  Card,
  INPUT_CLASS,
  SegmentedControl,
  StatusPill,
  SwitchPanel,
} from "../components/UiPrimitives";
import { waitForGatewayAfterUpdate } from "../utils/updatePrompt";
import type {
  BackupImportSummary,
  ResponseCacheStats,
  SettingsFullResponse,
  UpdateApplyResponse,
  UpdateCheckResponse,
} from "../types";

type SettingsTab = "general" | "routing" | "storage" | "security";

const DEFAULT_PROXY_TEST_URL = "https://www.gstatic.com/generate_204";

const SETTINGS_TABS: Array<{ value: SettingsTab; label: string; icon: React.ReactNode }> = [
  { value: "general", label: "General", icon: <Settings2 className="h-3.5 w-3.5" /> },
  { value: "routing", label: "Routing & Cache", icon: <SlidersHorizontal className="h-3.5 w-3.5" /> },
  { value: "storage", label: "Storage & Backup", icon: <HardDrive className="h-3.5 w-3.5" /> },
  { value: "security", label: "Security & Reset", icon: <Shield className="h-3.5 w-3.5" /> },
];

const CACHE_TTL_OPTIONS = [
  { value: 3600, label: "1h" },
  { value: 21600, label: "6h" },
  { value: 86400, label: "24h" },
  { value: 604800, label: "7d" },
];

function formatBytes(bytes: number): string {
  if (!bytes || bytes <= 0) return "0 B";
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
}

function ToggleSwitch({
  id,
  checked,
  disabled = false,
  label,
  onChange,
}: {
  id?: string;
  checked: boolean;
  disabled?: boolean;
  label: string;
  onChange: (next: boolean) => void;
}) {
  return (
    <button
      id={id}
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      disabled={disabled}
      onClick={() => onChange(!checked)}
      className={`relative inline-flex h-6 w-11 shrink-0 items-center rounded-full p-0.5 transition-colors duration-150 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--accent)] disabled:opacity-45 ${
        checked ? "bg-[var(--accent)]" : "bg-[var(--bg-hover)]"
      }`}
    >
      <span
        className={`inline-block h-5 w-5 rounded-full bg-white shadow-xs transition-transform duration-150 ${
          checked ? "translate-x-5" : "translate-x-0"
        }`}
      />
    </button>
  );
}

export const SettingsView = memo(function SettingsView({
  onNotify,
  onReloadAll,
  onAutostartChanged,
}: {
  onNotify: (text: string, isError?: boolean) => void;
  onReloadAll: () => Promise<void>;
  onAutostartChanged?: (enabled: boolean) => void;
}) {
  const [activeTab, setActiveTab] = useState<SettingsTab>("general");
  const [data, setData] = useState<SettingsFullResponse | null>(null);
  const [loading, setLoading] = useState(true);
  const [copiedPath, setCopiedPath] = useState(false);
  const [togglingAutostart, setTogglingAutostart] = useState(false);
  const [togglingFailover, setTogglingFailover] = useState(false);

  // Software updates
  const [updateInfo, setUpdateInfo] = useState<UpdateCheckResponse | null>(null);
  const [checkingUpdate, setCheckingUpdate] = useState(false);
  const [applyingUpdate, setApplyingUpdate] = useState(false);
  const [updateLog, setUpdateLog] = useState<string | null>(null);

  // Proxy health check config
  const [healthIntervalInput, setHealthIntervalInput] = useState("15");
  const [proxyTestUrlInput, setProxyTestUrlInput] = useState(DEFAULT_PROXY_TEST_URL);
  const [savingHealthConfig, setSavingHealthConfig] = useState(false);

  // Backup Export / Import
  const [includeSecrets, setIncludeSecrets] = useState(true);
  const [replaceOnImport, setReplaceOnImport] = useState(false);
  const [exporting, setExporting] = useState(false);
  const [importing, setImporting] = useState(false);
  const [lastImportSummary, setLastImportSummary] = useState<BackupImportSummary | null>(null);
  const fileInputRef = useRef<HTMLInputElement | null>(null);

  // Security & Factory reset
  const [passwordInput, setPasswordInput] = useState("");
  const [savingPassword, setSavingPassword] = useState(false);
  const [resettingCooldowns, setResettingCooldowns] = useState(false);
  const [clearingLogs, setClearingLogs] = useState(false);
  const [clearingTokenSaver, setClearingTokenSaver] = useState(false);
  const [resettingAll, setResettingAll] = useState(false);
  const [resetConfirmText, setResetConfirmText] = useState("");

  // Cache & Retention
  const [cacheStats, setCacheStats] = useState<ResponseCacheStats | null>(null);
  const [togglingCache, setTogglingCache] = useState(false);
  const [purgingCache, setPurgingCache] = useState(false);
  const [pruningLogs, setPruningLogs] = useState(false);

  // Aliases, -free stripping, log file path
  const [modelAliasesInput, setModelAliasesInput] = useState("{}");
  const [stripFreeSuffix, setStripFreeSuffix] = useState(false);
  const [logFilePath, setLogFilePath] = useState("");
  const [savingAliases, setSavingAliases] = useState(false);
  const [savingLogPath, setSavingLogPath] = useState(false);

  // Unlimited egress (WARP IPv6)
  const [warpEnabled, setWarpEnabled] = useState(false);
  const [warpPoolSizeInput, setWarpPoolSizeInput] = useState("4");
  const [warpSocksRelayInput, setWarpSocksRelayInput] = useState("");
  const [savingWarp, setSavingWarp] = useState(false);

  const loadCacheStats = useCallback(async () => {
    try {
      const stats = await api.getCacheStats();
      setCacheStats(stats);
    } catch {
      // Non-fatal
    }
  }, []);

  const loadSettings = useCallback(async () => {
    setLoading(true);
    try {
      const res = await api.getFullSettings();
      setData(res);
      setHealthIntervalInput(String(res.settings.proxy_test_interval_sec ?? 15));
      setProxyTestUrlInput(res.settings.proxy_test_url || DEFAULT_PROXY_TEST_URL);
      setModelAliasesInput(JSON.stringify(res.settings.model_aliases ?? {}, null, 2));
      setStripFreeSuffix(!!res.settings.strip_free_suffix);
      setLogFilePath(res.settings.log_file_path ?? "");
      setWarpEnabled(!!res.settings.warp_enabled);
      setWarpPoolSizeInput(String(res.settings.warp_pool_size ?? 4));
      setWarpSocksRelayInput(res.settings.warp_socks_udp_relay ?? "");
      void loadCacheStats();
    } catch (err) {
      onNotify(err instanceof Error ? err.message : "Failed to load Tesie settings", true);
    } finally {
      setLoading(false);
    }
  }, [onNotify, loadCacheStats]);

  const handleCheckUpdate = useCallback(
    async (silent = false) => {
      setCheckingUpdate(true);
      try {
        const res = await api.checkUpdate();
        setUpdateInfo(res);
        if (!silent) {
          if (res.update_available) {
            onNotify(`New update available: v${res.latest_version}`);
          } else {
            onNotify(`Tesie is up to date (v${res.current_version})`);
          }
        }
      } catch (err) {
        if (!silent) {
          onNotify(err instanceof Error ? err.message : "Failed to check for updates", true);
        }
      } finally {
        setCheckingUpdate(false);
      }
    },
    [onNotify],
  );

  useEffect(() => {
    void loadSettings();
    void handleCheckUpdate(true);
  }, [loadSettings, handleCheckUpdate]);

  const aliasStatus = useMemo(() => {
    try {
      const parsed = JSON.parse(modelAliasesInput || "{}") as unknown;
      if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
        return { valid: false, count: 0 };
      }
      return { valid: true, count: Object.keys(parsed).length };
    } catch {
      return { valid: false, count: 0 };
    }
  }, [modelAliasesInput]);

  async function handleApplyUpdate() {
    setApplyingUpdate(true);
    setUpdateLog(null);
    try {
      const res: UpdateApplyResponse = await api.applyUpdate();
      if (res.log) {
        setUpdateLog(res.log);
      }
      if (res.status === "error") {
        onNotify(res.message || "Update encountered an error", true);
        return;
      }

      if (res.restarting) {
        const targetVer = res.target_version || updateInfo?.latest_version || "latest";
        onNotify(`Verified update — restarting Tesie to v${targetVer}…`);
        const check = await waitForGatewayAfterUpdate(
          res.target_version || updateInfo?.latest_version,
        );
        if (check.online) {
          onNotify(`Updated Tesie to v${check.version || targetVer}`);
        }
        window.location.reload();
        return;
      }

      onNotify(res.message || "Update applied successfully");
      await loadSettings();
      await handleCheckUpdate(true);
      await onReloadAll();
    } catch (err) {
      onNotify(err instanceof Error ? err.message : "Failed to apply update", true);
    } finally {
      setApplyingUpdate(false);
    }
  }

  async function handleCopyDataDir() {
    if (!data?.system.data_dir) return;
    try {
      await navigator.clipboard.writeText(data.system.data_dir);
      setCopiedPath(true);
      onNotify("Copied safe data directory path");
      window.setTimeout(() => setCopiedPath(false), 1500);
    } catch {
      onNotify("Unable to access clipboard", true);
    }
  }

  async function handleToggleAutostart(next: boolean) {
    if (!data) return;
    setTogglingAutostart(true);
    try {
      const res = await api.updateAutostart(next);
      setData((prev) =>
        prev
          ? {
              ...prev,
              system: { ...prev.system, auto_start_enabled: res.auto_start_enabled },
            }
          : prev,
      );
      onAutostartChanged?.(res.auto_start_enabled);
      onNotify(
        res.auto_start_enabled
          ? "Enabled boot startup (runs silently in System Tray)"
          : "Disabled boot startup launch",
      );
    } catch (err) {
      onNotify(err instanceof Error ? err.message : "Failed to update boot startup", true);
    } finally {
      setTogglingAutostart(false);
    }
  }

  async function handleToggleFailover(exhaustive: boolean) {
    if (!data) return;
    setTogglingFailover(true);
    try {
      const res = await api.updateFullSettings({ exhaustive_failover: exhaustive });
      setData(res);
      onNotify(
        exhaustive
          ? "Enabled exhaustive pool failover across all proxies & accounts"
          : "Enabled direct error mode (fails on first upstream error)",
      );
      await onReloadAll();
    } catch (err) {
      onNotify(err instanceof Error ? err.message : "Failed to update failover policy", true);
    } finally {
      setTogglingFailover(false);
    }
  }

  async function handleSaveHealthConfig(e: React.FormEvent) {
    e.preventDefault();
    const clamped = Math.max(5, Math.min(3600, Math.round(Number(healthIntervalInput) || 15)));
    const cleanUrl = proxyTestUrlInput.trim() || DEFAULT_PROXY_TEST_URL;
    if (!/^https?:\/\/[^/\s]+/i.test(cleanUrl)) {
      onNotify("Proxy test URL must start with http:// or https:// and include a host", true);
      return;
    }

    setHealthIntervalInput(String(clamped));
    setProxyTestUrlInput(cleanUrl);
    setSavingHealthConfig(true);
    try {
      const updated = await api.updateFullSettings({
        proxy_test_interval_sec: clamped,
        proxy_test_url: cleanUrl,
      });
      setData(updated);
      onNotify(`Pool health settings saved (${clamped}s)`);
      await onReloadAll();
    } catch (err) {
      onNotify(err instanceof Error ? err.message : "Failed to save pool health settings", true);
    } finally {
      setSavingHealthConfig(false);
    }
  }

  async function handleExportBackup() {
    setExporting(true);
    try {
      const doc = await api.exportBackup(includeSecrets);
      const blob = new Blob([JSON.stringify(doc, null, 2)], { type: "application/json" });
      const url = URL.createObjectURL(blob);
      const stamp = new Date().toISOString().slice(0, 10);
      const a = document.createElement("a");
      a.href = url;
      a.download = `tesie-backup-${stamp}.json`;
      document.body.appendChild(a);
      a.click();
      a.remove();
      URL.revokeObjectURL(url);
      onNotify(
        includeSecrets
          ? "Exported full Tesie configuration backup"
          : "Exported sanitized backup (secrets omitted)",
      );
    } catch (err) {
      onNotify(err instanceof Error ? err.message : "Failed to export backup", true);
    } finally {
      setExporting(false);
    }
  }

  async function handleFileSelected(e: React.ChangeEvent<HTMLInputElement>) {
    const file = e.target.files?.[0];
    e.target.value = "";
    if (!file) return;
    setImporting(true);
    try {
      const raw = await file.text();
      const parsed = JSON.parse(raw) as Record<string, unknown>;
      const res = await api.importBackup(parsed, replaceOnImport);
      setLastImportSummary(res.summary);
      onNotify(
        `Imported backup (${res.summary.proxies} proxies, ${res.summary.custom_providers} custom providers, ${res.summary.combos} combos)`,
      );
      await loadSettings();
      await onReloadAll();
    } catch (err) {
      onNotify(err instanceof Error ? err.message : "Failed to import backup JSON", true);
    } finally {
      setImporting(false);
    }
  }

  async function handleSavePassword(e: React.FormEvent) {
    e.preventDefault();
    const clean = passwordInput.trim();
    if (!clean) return;
    setSavingPassword(true);
    try {
      const res = await api.updateFullSettings({ admin_password: clean });
      setStoredAdminToken(clean);
      setData(res);
      setPasswordInput("");
      onNotify("Dashboard password enabled and saved in this browser");
    } catch (err) {
      onNotify(err instanceof Error ? err.message : "Failed to save dashboard password", true);
    } finally {
      setSavingPassword(false);
    }
  }

  async function handleClearPassword() {
    setSavingPassword(true);
    try {
      const res = await api.updateFullSettings({ clear_admin_password: true });
      setStoredAdminToken("");
      setData(res);
      setPasswordInput("");
      onNotify("Dashboard password protection removed");
    } catch (err) {
      onNotify(err instanceof Error ? err.message : "Failed to remove dashboard password", true);
    } finally {
      setSavingPassword(false);
    }
  }

  async function handleResetCooldowns() {
    setResettingCooldowns(true);
    try {
      const res = await api.resetAllCooldownsMaintenance();
      onNotify(
        `Cleared ${res.cleared_ips} queued IPs, ${res.cleared_connections} accounts, and ${res.cleared_model_locks + res.cleared_model_failures} model locks`,
      );
      await onReloadAll();
    } catch (err) {
      onNotify(err instanceof Error ? err.message : "Failed to reset cooldowns", true);
    } finally {
      setResettingCooldowns(false);
    }
  }

  async function handleClearLogs() {
    setClearingLogs(true);
    try {
      const res = await api.clearLogs();
      onNotify(`Cleared ${res.deleted} request log entries`);
      await loadSettings();
      await onReloadAll();
    } catch (err) {
      onNotify(err instanceof Error ? err.message : "Failed to clear logs", true);
    } finally {
      setClearingLogs(false);
    }
  }

  async function handleClearTokenSaver() {
    setClearingTokenSaver(true);
    try {
      const res = await api.clearTokenSaverStats();
      onNotify(`Cleared ${res.deleted} Token Saver telemetry entries`);
    } catch (err) {
      onNotify(err instanceof Error ? err.message : "Failed to clear Token Saver stats", true);
    } finally {
      setClearingTokenSaver(false);
    }
  }

  async function handleFactoryReset() {
    setResettingAll(true);
    try {
      const res = await api.factoryReset();
      setResetConfirmText("");
      onNotify(res.message || "All data cleared");
      await loadSettings();
      await onReloadAll();
    } catch (err) {
      onNotify(err instanceof Error ? err.message : "Failed to reset all data", true);
    } finally {
      setResettingAll(false);
    }
  }

  async function handleToggleCache(enabled: boolean) {
    if (!data) return;
    setTogglingCache(true);
    try {
      const updated = await api.updateFullSettings({ response_cache_enabled: enabled });
      setData(updated);
      onNotify(enabled ? "Response caching enabled" : "Response caching disabled");
      void loadCacheStats();
    } catch (err) {
      onNotify(err instanceof Error ? err.message : "Failed to toggle response caching", true);
    } finally {
      setTogglingCache(false);
    }
  }

  async function handleChangeCacheTtl(sec: number) {
    if (!data) return;
    try {
      const updated = await api.updateFullSettings({ response_cache_ttl_sec: sec });
      setData(updated);
      onNotify(`Response cache TTL set to ${sec >= 86400 ? `${sec / 86400}d` : `${sec / 3600}h`}`);
    } catch (err) {
      onNotify(err instanceof Error ? err.message : "Failed to update cache TTL", true);
    }
  }

  async function handlePurgeCache() {
    setPurgingCache(true);
    try {
      const res = await api.purgeCache();
      onNotify(res.message || "Cache purged successfully");
      void loadCacheStats();
    } catch (err) {
      onNotify(err instanceof Error ? err.message : "Failed to purge cache", true);
    } finally {
      setPurgingCache(false);
    }
  }

  async function handleChangeLogRetention(days: number | null) {
    if (!data) return;
    try {
      const updated = await api.updateFullSettings({ log_retention_days: days });
      setData(updated);
      onNotify(days ? `Log retention set to ${days} days` : "Log retention set to unlimited");
    } catch (err) {
      onNotify(err instanceof Error ? err.message : "Failed to update log retention", true);
    }
  }

  async function handleChangeMaxLogs(entries: number | null) {
    if (!data) return;
    try {
      const updated = await api.updateFullSettings({ log_max_entries: entries });
      setData(updated);
      onNotify(
        entries
          ? `Max log capacity set to ${entries.toLocaleString()}`
          : "Max log capacity set to unlimited",
      );
    } catch (err) {
      onNotify(err instanceof Error ? err.message : "Failed to update log capacity", true);
    }
  }

  async function handlePruneLogs() {
    setPruningLogs(true);
    try {
      const res = await api.pruneLogs();
      onNotify(res.message || "Pruned old logs and vacuumed database");
      await loadSettings();
    } catch (err) {
      onNotify(err instanceof Error ? err.message : "Failed to prune logs", true);
    } finally {
      setPruningLogs(false);
    }
  }

  async function handleSaveModelAliases() {
    if (!data || !aliasStatus.valid) {
      onNotify("Model aliases must be a valid JSON object", true);
      return;
    }
    const aliases = JSON.parse(modelAliasesInput || "{}") as Record<string, string>;
    setSavingAliases(true);
    try {
      const updated = await api.updateFullSettings({ model_aliases: aliases });
      setData(updated);
      setModelAliasesInput(JSON.stringify(updated.settings.model_aliases ?? {}, null, 2));
      onNotify("Model aliases saved");
    } catch (err) {
      onNotify(err instanceof Error ? err.message : "Failed to save model aliases", true);
    } finally {
      setSavingAliases(false);
    }
  }

  async function handleToggleStripFreeSuffix(enabled: boolean) {
    if (!data) return;
    try {
      const updated = await api.updateFullSettings({ strip_free_suffix: enabled });
      setData(updated);
      setStripFreeSuffix(enabled);
      onNotify(enabled ? "Strip -free suffix enabled" : "Strip -free suffix disabled");
    } catch (err) {
      onNotify(err instanceof Error ? err.message : "Failed to update strip -free suffix", true);
    }
  }

  async function handleSaveLogFilePath(e: React.FormEvent) {
    e.preventDefault();
    if (!data) return;
    setSavingLogPath(true);
    try {
      const updated = await api.updateFullSettings({ log_file_path: logFilePath.trim() });
      setData(updated);
      setLogFilePath(updated.settings.log_file_path ?? "");
      onNotify(updated.settings.log_file_path ? "Log file path saved" : "File logging disabled");
    } catch (err) {
      onNotify(err instanceof Error ? err.message : "Failed to save log file path", true);
    } finally {
      setSavingLogPath(false);
    }
  }

  async function handleSaveWarp(e: React.FormEvent) {
    e.preventDefault();
    const size = Math.max(1, Math.min(4096, Math.round(Number(warpPoolSizeInput) || 4)));
    const relay = warpSocksRelayInput.trim();
    if (relay && !/^[^\s:]+:\d{1,5}$/.test(relay)) {
      onNotify("UDP relay must be host:port (for example relay.internal:1080)", true);
      return;
    }
    setWarpPoolSizeInput(String(size));
    setSavingWarp(true);
    try {
      const updated = await api.updateFullSettings({
        warp_enabled: warpEnabled,
        warp_pool_size: size,
        warp_socks_udp_relay: relay,
      });
      setData(updated);
      setWarpEnabled(!!updated.settings.warp_enabled);
      setWarpPoolSizeInput(String(updated.settings.warp_pool_size ?? size));
      setWarpSocksRelayInput(updated.settings.warp_socks_udp_relay ?? "");
      onNotify(
        updated.settings.warp_enabled
          ? `WARP pool saved (${updated.settings.warp_pool_size} IPv6 egresses)`
          : "WARP pool disabled",
      );
      await onReloadAll();
    } catch (err) {
      onNotify(err instanceof Error ? err.message : "Failed to save WARP settings", true);
    } finally {
      setSavingWarp(false);
    }
  }

  const upstreamUrl =
    updateInfo?.upstream_repo || data?.system.upstream_repo || "https://github.com/Mushfiqtaief/Tesie";
  const currentVersion = updateInfo?.current_version || data?.system.version || "0.3.0-rc.2";
  const hasUpdate = Boolean(updateInfo?.update_available);
  const cacheHitPct =
    cacheStats && cacheStats.hit_count + cacheStats.miss_count > 0
      ? Math.round((cacheStats.hit_count / (cacheStats.hit_count + cacheStats.miss_count)) * 100)
      : 0;

  if (loading && !data) {
    return (
      <div className="space-y-4 pb-8">
        <div className="h-10 w-96 animate-pulse rounded-full bg-[var(--bg-surface)]" />
        <div className="tr-surface-card h-24 animate-pulse rounded-2xl" />
        <div className="grid grid-cols-1 gap-4 lg:grid-cols-12">
          <div className="tr-surface-card h-64 animate-pulse rounded-2xl lg:col-span-7" />
          <div className="tr-surface-card h-64 animate-pulse rounded-2xl lg:col-span-5" />
        </div>
      </div>
    );
  }

  return (
    <div className="space-y-4 pb-8">
      {/* Top Category Pill Bar (No Own Card Background) */}
      <div className="flex flex-wrap items-center justify-between gap-3">
        <SegmentedControl<SettingsTab>
          surface="surface"
          size="sm"
          wrap
          ariaLabel="Settings categories"
          value={activeTab}
          onChange={setActiveTab}
          options={SETTINGS_TABS}
        />

        <div className="flex items-center gap-2">
          {hasUpdate && (
            <button
              type="button"
              onClick={() => setActiveTab("general")}
              className="inline-flex items-center gap-1.5 rounded-full bg-[var(--warning-soft)] px-3 py-1 text-xs font-medium text-[var(--warning)] transition-opacity hover:opacity-90"
            >
              <ArrowUpCircle className="h-3.5 w-3.5" />
              <span>Update v{updateInfo?.latest_version}</span>
            </button>
          )}
          <button
            type="button"
            disabled={loading}
            onClick={() => void loadSettings()}
            aria-label="Reload settings"
            title="Reload settings"
            className="flex h-9 w-9 items-center justify-center rounded-full bg-[var(--bg-surface)] text-[var(--text-secondary)] shadow-xs transition-colors hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] disabled:opacity-45"
          >
            <RefreshCw className={`h-4 w-4 ${loading ? "animate-spin" : ""}`} />
          </button>
        </div>
      </div>

      {/* Compact 4-Metric Status Strip */}
      <section className="tr-surface-card rounded-2xl px-5 py-4">
        <div className="grid grid-cols-2 gap-4 lg:grid-cols-4">
          <div className="min-w-0">
            <div className="text-xs text-[var(--text-muted)]">Installed build</div>
            <div className="mt-1 font-mono text-xl font-semibold text-[var(--text-primary)] tabular-nums">
              v{currentVersion}
            </div>
            <div
              className={`mt-0.5 text-[11px] ${
                hasUpdate ? "text-[var(--warning)]" : "text-[var(--success)]"
              }`}
            >
              {hasUpdate ? `v${updateInfo?.latest_version} available` : "Up to date"}
            </div>
          </div>

          <div className="min-w-0">
            <div className="text-xs text-[var(--text-muted)]">Routing &amp; cache</div>
            <div className="mt-1 text-xl font-semibold tracking-tight text-[var(--text-primary)]">
              {data?.settings.exhaustive_failover ? "Try to the last" : "Direct error"}
            </div>
            <div className="mt-0.5 text-[11px] text-[var(--text-muted)] tabular-nums">
              {data?.settings.response_cache_enabled
                ? `Cache active (${cacheHitPct}% hit)`
                : "Response cache off"}
            </div>
          </div>

          <div className="min-w-0">
            <div className="text-xs text-[var(--text-muted)]">Database &amp; logs</div>
            <div className="mt-1 font-mono text-xl font-semibold text-[var(--text-primary)] tabular-nums">
              {formatBytes(data?.system.db_size_bytes ?? 0)}
            </div>
            <div className="mt-0.5 text-[11px] text-[var(--text-muted)] tabular-nums">
              {(data?.system.db_log_count ?? 0).toLocaleString()} request logs
            </div>
          </div>

          <div className="min-w-0">
            <div className="text-xs text-[var(--text-muted)]">Access &amp; startup</div>
            <div className="mt-1 text-xl font-semibold tracking-tight text-[var(--text-primary)]">
              {data?.security.protection_enabled ? "Password locked" : "Open (localhost)"}
            </div>
            <div className="mt-0.5 text-[11px] text-[var(--text-muted)]">
              Boot autostart: {data?.system.auto_start_enabled ? "On" : "Off"}
            </div>
          </div>
        </div>
      </section>

      <SwitchPanel transitionKey={activeTab}>
      {/* Tab 1: General */}
      {activeTab === "general" && (
        <div className="grid grid-cols-1 gap-4 lg:grid-cols-12">
          <Card
            className="lg:col-span-7"
            bodyClassName="flex flex-col"
            title="Software Updates & Upstream"
            subtitle="Check GitHub Releases and apply verified in-app updates"
            actions={
              <>
                <StatusPill tone={hasUpdate ? "warning" : "success"} dot>
                  {hasUpdate ? `v${updateInfo?.latest_version} ready` : "Up to date"}
                </StatusPill>
                <Button
                  size="sm"
                  variant="secondary"
                  disabled={checkingUpdate || applyingUpdate}
                  onClick={() => void handleCheckUpdate(false)}
                >
                  <RefreshCw className={`h-3.5 w-3.5 ${checkingUpdate ? "animate-spin" : ""}`} />
                  {checkingUpdate ? "Checking…" : "Check"}
                </Button>
              </>
            }
          >
            <div className="flex flex-1 flex-col justify-between gap-4">
              <div className="space-y-4">
              {hasUpdate ? (
                <div className="space-y-3 rounded-xl bg-[var(--warning-soft)]/55 p-4">
                  <div className="flex flex-wrap items-center justify-between gap-3">
                    <div className="min-w-0 space-y-1">
                      <div className="flex flex-wrap items-center gap-2 font-mono text-xs">
                        <span className="text-[var(--text-secondary)]">v{currentVersion}</span>
                        <span className="text-[var(--text-muted)]">&rarr;</span>
                        <span className="font-semibold text-[var(--text-primary)]">
                          v{updateInfo?.latest_version}
                        </span>
                        {updateInfo?.asset_name && (
                          <span className="rounded-md bg-[var(--bg-surface)] px-2 py-0.5 text-[11px] text-[var(--text-secondary)]">
                            {updateInfo.asset_name}
                          </span>
                        )}
                      </div>
                      {updateInfo?.release_name && (
                        <div className="text-sm font-medium text-[var(--text-primary)]">
                          {updateInfo.release_name}
                        </div>
                      )}
                    </div>

                    <div className="flex items-center gap-2">
                      {updateInfo?.html_url && (
                        <a
                          href={updateInfo.html_url}
                          target="_blank"
                          rel="noopener noreferrer"
                          className="inline-flex items-center gap-1 rounded-lg bg-[var(--bg-surface)] px-3 py-1.5 text-xs font-medium text-[var(--text-secondary)] transition-colors hover:text-[var(--text-primary)]"
                        >
                          Notes
                          <ExternalLink className="h-3 w-3 opacity-70" />
                        </a>
                      )}
                      <Button
                        variant="primary"
                        size="sm"
                        disabled={applyingUpdate}
                        onClick={() => void handleApplyUpdate()}
                      >
                        {applyingUpdate ? (
                          <Loader2 className="h-3.5 w-3.5 animate-spin" />
                        ) : (
                          <ArrowUpCircle className="h-3.5 w-3.5" />
                        )}
                        {applyingUpdate ? "Updating…" : "Update Now"}
                      </Button>
                    </div>
                  </div>

                  {updateInfo?.release_notes && (
                    <div className="max-h-36 overflow-y-auto whitespace-pre-wrap rounded-lg bg-[var(--bg-surface)]/80 px-3 py-2.5 font-mono text-[11px] leading-relaxed text-[var(--text-secondary)]">
                      {updateInfo.release_notes}
                    </div>
                  )}
                </div>
              ) : (
                <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl bg-[var(--bg-elevated)]/60 p-4">
                  <div>
                    <div className="text-sm font-medium text-[var(--text-primary)]">
                      Running Tesie v{currentVersion}
                    </div>
                    <div className="mt-0.5 text-xs text-[var(--text-muted)]">
                      {updateInfo?.published_at
                        ? `Latest upstream release published ${new Date(updateInfo.published_at).toLocaleDateString()}`
                        : "You are on the latest available release."}
                    </div>
                  </div>
                  {updateInfo?.html_url && (
                    <a
                      href={updateInfo.html_url}
                      target="_blank"
                      rel="noopener noreferrer"
                      className="inline-flex items-center gap-1.5 rounded-lg bg-[var(--bg-surface)] px-3 py-1.5 text-xs font-medium text-[var(--text-secondary)] transition-colors hover:text-[var(--text-primary)]"
                    >
                      Releases
                      <ExternalLink className="h-3 w-3 opacity-70" />
                    </a>
                  )}
                </div>
              )}

              {updateLog && (
                <pre className="max-h-36 overflow-y-auto whitespace-pre-wrap rounded-xl bg-[var(--bg-elevated)]/70 p-3 font-mono text-[11px] text-[var(--text-secondary)]">
                  {updateLog}
                </pre>
              )}
              </div>

              <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl bg-[var(--bg-elevated)]/45 px-4 py-3">
                <div className="flex items-center gap-2.5">
                  <Github className="h-4 w-4 text-[var(--text-secondary)]" />
                  <div>
                    <div className="text-xs font-medium text-[var(--text-primary)]">
                      Upstream Repository
                    </div>
                    <div className="font-mono text-[11px] text-[var(--text-muted)]">
                      Mushfiqtaief/Tesie
                    </div>
                  </div>
                </div>
                <a
                  href={upstreamUrl}
                  target="_blank"
                  rel="noopener noreferrer"
                  className="inline-flex items-center gap-1.5 rounded-lg bg-[var(--bg-surface)] px-3 py-1.5 text-xs font-medium text-[var(--text-primary)] transition-colors hover:bg-[var(--bg-hover)]"
                >
                  Open GitHub
                  <ExternalLink className="h-3 w-3 opacity-70" />
                </a>
              </div>
            </div>
          </Card>

          <Card
            className="lg:col-span-5"
            bodyClassName="flex flex-col"
            title="System & Runtime"
            subtitle="Startup launch, safe data folder, and optional log file output"
          >
            <div className="flex flex-1 flex-col justify-between gap-4">
              <div className="space-y-4">
              <div className="flex items-center justify-between gap-3 rounded-xl bg-[var(--bg-elevated)]/60 p-3.5">
                <div className="min-w-0">
                  <label
                    htmlFor="autostart-switch"
                    className="flex items-center gap-1.5 text-sm font-medium text-[var(--text-primary)] cursor-pointer"
                  >
                    <Power className="h-3.5 w-3.5 text-[var(--text-muted)]" />
                    Start on Windows Boot
                  </label>
                  <p className="mt-0.5 text-xs text-[var(--text-muted)]">
                    {data?.system.tray_active ? "System tray active" : "Background daemon"}
                  </p>
                </div>
                <ToggleSwitch
                  id="autostart-switch"
                  label="Start on Windows Boot"
                  checked={Boolean(data?.system.auto_start_enabled)}
                  disabled={togglingAutostart}
                  onChange={(next) => void handleToggleAutostart(next)}
                />
              </div>

              <div className="rounded-xl bg-[var(--bg-elevated)]/60 p-3.5">
                <div className="flex items-center justify-between gap-2">
                  <span className="text-xs font-medium text-[var(--text-secondary)]">
                    Safe Data Directory
                  </span>
                  <Button variant="ghost" size="sm" onClick={() => void handleCopyDataDir()}>
                    {copiedPath ? (
                      <Check className="h-3.5 w-3.5 text-[var(--success)]" />
                    ) : (
                      <Copy className="h-3.5 w-3.5" />
                    )}
                    {copiedPath ? "Copied" : "Copy"}
                  </Button>
                </div>
                <p
                  title={data?.system.data_dir || ""}
                  className="mt-1 truncate font-mono text-xs text-[var(--text-primary)]"
                >
                  {data?.system.data_dir || "—"}
                </p>
              </div>
              </div>

              <form onSubmit={handleSaveLogFilePath} className="space-y-2">
                <label
                  htmlFor="gateway-log-file-path"
                  className="block text-xs font-medium text-[var(--text-secondary)]"
                >
                  Gateway Log File Path
                </label>
                <div className="flex items-center gap-2">
                  <input
                    id="gateway-log-file-path"
                    type="text"
                    value={logFilePath}
                    onChange={(e) => setLogFilePath(e.target.value)}
                    placeholder="Leave empty to disable file logging"
                    spellCheck={false}
                    autoComplete="off"
                    className={`${INPUT_CLASS} flex-1 font-mono text-xs`}
                  />
                  <Button type="submit" variant="secondary" size="sm" disabled={savingLogPath}>
                    {savingLogPath ? "Saving…" : "Save"}
                  </Button>
                </div>
                <p className="text-[11px] text-[var(--text-muted)]">
                  Empty disables file output. Relative paths resolve next to the gateway config and
                  rotate at ~32 MiB (.1 backup).
                </p>
              </form>
            </div>
          </Card>
        </div>
      )}

      {/* Tab 2: Routing & Cache */}
      {activeTab === "routing" && (
        <div className="grid grid-cols-1 gap-4 lg:grid-cols-12">
          <Card
            className="lg:col-span-6"
            bodyClassName="flex flex-col"
            title="Failover & Proxy Health"
            subtitle="Load-balancing retry policy and TesieCore latency checks"
          >
            <div className="flex flex-1 flex-col justify-between gap-4">
              <div className="space-y-2 rounded-xl bg-[var(--bg-elevated)]/60 p-3.5">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <span className="text-sm font-medium text-[var(--text-primary)]">
                    Failover Policy
                  </span>
                  <SegmentedControl
                    size="sm"
                    value={data?.settings.exhaustive_failover ? "exhaustive" : "direct"}
                    onChange={(val) => {
                      if (!togglingFailover) {
                        void handleToggleFailover(val === "exhaustive");
                      }
                    }}
                    options={[
                      {
                        value: "exhaustive",
                        label: "Try to the last",
                        icon: <ArrowRightLeft className="h-3 w-3" />,
                      },
                      { value: "direct", label: "Direct error" },
                    ]}
                  />
                </div>
                <p className="text-xs leading-relaxed text-[var(--text-muted)]">
                  {data?.settings.exhaustive_failover
                    ? "Retries across every healthy proxy IP and ready account before returning an error."
                    : "Returns upstream quota or rate-limit errors on the first failure without retrying backups."}
                </p>
              </div>

              <form onSubmit={handleSaveHealthConfig} className="space-y-3">
                <div>
                  <label
                    htmlFor="settings-health-interval"
                    className="mb-1 block text-xs font-medium text-[var(--text-secondary)]"
                  >
                    Auto-test interval (seconds)
                  </label>
                  <div className="flex flex-wrap items-center gap-2">
                    <input
                      id="settings-health-interval"
                      type="number"
                      min={5}
                      max={3600}
                      value={healthIntervalInput}
                      onChange={(e) => setHealthIntervalInput(e.target.value)}
                      className={`${INPUT_CLASS} w-24 font-mono text-xs tabular-nums`}
                    />
                    <div className="flex flex-wrap gap-1.5">
                      {[15, 60, 120, 300].map((sec) => {
                        const active = Number(healthIntervalInput) === sec;
                        return (
                          <button
                            key={sec}
                            type="button"
                            onClick={() => setHealthIntervalInput(String(sec))}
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
                </div>

                <div>
                  <label
                    htmlFor="settings-proxy-test-url"
                    className="mb-1 block text-xs font-medium text-[var(--text-secondary)]"
                  >
                    Proxy test URL
                  </label>
                  <div className="flex items-center gap-2">
                    <input
                      id="settings-proxy-test-url"
                      type="text"
                      inputMode="url"
                      spellCheck={false}
                      value={proxyTestUrlInput}
                      onChange={(e) => setProxyTestUrlInput(e.target.value)}
                      placeholder={DEFAULT_PROXY_TEST_URL}
                      className={`${INPUT_CLASS} flex-1 font-mono text-xs`}
                    />
                    <Button type="submit" variant="primary" size="sm" disabled={savingHealthConfig}>
                      {savingHealthConfig ? "Saving…" : "Save"}
                    </Button>
                  </div>
                </div>
              </form>

              <p className="flex items-start gap-2 rounded-xl bg-[var(--bg-elevated)]/40 px-3.5 py-2.5 text-[11.5px] leading-relaxed text-[var(--text-muted)]">
                <Sparkles className="mt-0.5 h-3.5 w-3.5 shrink-0 text-[var(--accent)]" />
                <span>
                  Context-window overflow (<code className="font-mono">context_length_exceeded</code>)
                  always fast-fails with HTTP 400 so coding agents compact chat history immediately.
                </span>
              </p>
            </div>
          </Card>

          <Card
            className="lg:col-span-6"
            bodyClassName="flex flex-col"
            title="Two-Tier Response Cache"
            subtitle="In-memory L1 + SQLite L2 caching for repeated deterministic prompts"
            actions={
              <ToggleSwitch
                id="response-cache-switch"
                label="Enable Two-Tier Response Cache"
                checked={Boolean(data?.settings.response_cache_enabled)}
                disabled={togglingCache}
                onChange={(next) => void handleToggleCache(next)}
              />
            }
          >
            <div className="flex flex-1 flex-col justify-between gap-4">
              <div className="flex flex-wrap items-center justify-between gap-3">
                <div className="flex items-center gap-2">
                  <span className="text-xs font-medium text-[var(--text-secondary)]">TTL:</span>
                  <SegmentedControl<string>
                    size="xs"
                    ariaLabel="Response cache TTL"
                    value={String(data?.settings.response_cache_ttl_sec ?? 86400)}
                    onChange={(val) => void handleChangeCacheTtl(Number(val))}
                    options={CACHE_TTL_OPTIONS.map((opt) => ({
                      value: String(opt.value),
                      label: opt.label,
                      disabled: !data?.settings.response_cache_enabled,
                    }))}
                  />
                </div>

                <Button
                  variant="secondary"
                  size="sm"
                  disabled={purgingCache || (cacheStats?.total_entries ?? 0) === 0}
                  onClick={() => void handlePurgeCache()}
                >
                  <Trash2 className="h-3.5 w-3.5" />
                  {purgingCache ? "Purging…" : "Purge Cache"}
                </Button>
              </div>

              {data?.settings.response_cache_enabled && cacheStats ? (
                <div className="grid grid-cols-2 gap-3 rounded-xl bg-[var(--bg-elevated)]/60 p-3.5 sm:grid-cols-4">
                  <div>
                    <div className="text-[11px] text-[var(--text-muted)]">Entries</div>
                    <div className="mt-0.5 font-mono text-sm font-semibold text-[var(--text-primary)] tabular-nums">
                      {cacheStats.total_entries.toLocaleString()}
                      {cacheStats.memory_entries > 0 && (
                        <span className="ml-1 text-[10px] font-normal text-[var(--text-muted)]">
                          ({cacheStats.memory_entries} RAM)
                        </span>
                      )}
                    </div>
                  </div>
                  <div>
                    <div className="text-[11px] text-[var(--text-muted)]">Hits / Misses</div>
                    <div className="mt-0.5 font-mono text-sm font-semibold text-[var(--text-primary)] tabular-nums">
                      {cacheStats.hit_count.toLocaleString()} /{" "}
                      <span className="font-normal text-[var(--text-muted)]">
                        {cacheStats.miss_count.toLocaleString()}
                      </span>
                    </div>
                  </div>
                  <div>
                    <div className="text-[11px] text-[var(--text-muted)]">Hit Rate</div>
                    <div className="mt-0.5 font-mono text-sm font-semibold text-[var(--success)] tabular-nums">
                      {cacheHitPct}%
                    </div>
                  </div>
                  <div>
                    <div className="text-[11px] text-[var(--text-muted)]">Tokens Saved</div>
                    <div className="mt-0.5 font-mono text-sm font-semibold text-[var(--accent)] tabular-nums">
                      {cacheStats.tokens_saved.toLocaleString()}
                    </div>
                  </div>
                </div>
              ) : (
                <div className="flex items-center gap-2 rounded-xl bg-[var(--bg-elevated)]/50 px-3.5 py-3 text-xs text-[var(--text-muted)]">
                  <Zap className="h-4 w-4 shrink-0 text-[var(--text-muted)]" />
                  <span>
                    Enable response caching to serve identical deterministic coding prompts in ~2ms
                    with zero upstream token spend.
                  </span>
                </div>
              )}
            </div>
          </Card>

          <Card
            className="lg:col-span-12"
            title="Unlimited Egress (WARP IPv6)"
            subtitle="Anonymous WARP WireGuard pool with rotating /64 IPv6 egresses for free-tier models"
            actions={
              <StatusPill tone={data?.settings.warp_enabled ? "success" : "neutral"} dot>
                {data?.settings.warp_enabled
                  ? `${data.settings.warp_pool_size} egress${data.settings.warp_pool_size === 1 ? "" : "es"} active`
                  : "Disabled"}
              </StatusPill>
            }
          >
            <form onSubmit={handleSaveWarp} className="space-y-4">
              <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl bg-[var(--bg-elevated)]/60 p-3.5">
                <div className="min-w-0">
                  <label
                    htmlFor="warp-enabled-switch"
                    className="block text-sm font-medium text-[var(--text-primary)] cursor-pointer"
                  >
                    Enable WARP IPv6 pool
                  </label>
                  <p className="mt-0.5 text-xs text-[var(--text-muted)]">
                    Registers anonymous Cloudflare WARP endpoints as proxy nodes. Requires outbound
                    UDP 2408 from the host. No TUN device or NET_ADMIN is needed.
                  </p>
                </div>
                <ToggleSwitch
                  id="warp-enabled-switch"
                  label="Enable WARP IPv6 pool"
                  checked={warpEnabled}
                  onChange={setWarpEnabled}
                />
              </div>

              <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                <div>
                  <label
                    htmlFor="warp-pool-size"
                    className="mb-1 block text-xs font-medium text-[var(--text-secondary)]"
                  >
                    Pool size (1–4096 distinct /64 egresses)
                  </label>
                  <input
                    id="warp-pool-size"
                    type="number"
                    min={1}
                    max={4096}
                    value={warpPoolSizeInput}
                    onChange={(e) => setWarpPoolSizeInput(e.target.value)}
                    className={`${INPUT_CLASS} w-28 font-mono text-xs tabular-nums`}
                  />
                </div>

                <div>
                  <label
                    htmlFor="warp-socks-relay"
                    className="mb-1 block text-xs font-medium text-[var(--text-secondary)]"
                  >
                    SOCKS5 UDP relay (optional <code className="font-mono">host:port</code>)
                  </label>
                  <input
                    id="warp-socks-relay"
                    type="text"
                    value={warpSocksRelayInput}
                    onChange={(e) => setWarpSocksRelayInput(e.target.value)}
                    placeholder="relay.internal:1080"
                    spellCheck={false}
                    autoComplete="off"
                    className={`${INPUT_CLASS} w-full font-mono text-xs`}
                  />
                </div>
              </div>

              <div className="flex flex-wrap items-center justify-between gap-3">
                <p className="flex items-start gap-2 text-[11.5px] leading-relaxed text-[var(--text-muted)]">
                  <ShieldCheck className="mt-0.5 h-3.5 w-3.5 shrink-0 text-[var(--accent)]" />
                  <span>
                    Saving reloads TesieCore with the updated pool. Use the SOCKS5 relay only when
                    the host cannot reach Cloudflare WARP directly over UDP.
                  </span>
                </p>
                <Button type="submit" variant="primary" size="sm" disabled={savingWarp}>
                  {savingWarp ? "Saving…" : "Save WARP Pool"}
                </Button>
              </div>
            </form>
          </Card>

          <Card
            className="lg:col-span-12"
            title="Model Aliases & Naming"
            subtitle="Map public alias names to upstream model IDs and normalize -free suffixes"
            actions={
              <StatusPill tone={aliasStatus.valid ? "neutral" : "danger"} dot>
                {aliasStatus.valid ? `Valid · ${aliasStatus.count} aliases` : "Invalid JSON"}
              </StatusPill>
            }
          >
            <div className="space-y-4">
              <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl bg-[var(--bg-elevated)]/60 p-3.5">
                <div className="min-w-0">
                  <label
                    htmlFor="strip-free-suffix-switch"
                    className="block text-sm font-medium text-[var(--text-primary)] cursor-pointer"
                  >
                    Strip <code className="font-mono text-xs">-free</code> suffix from public models
                  </label>
                  <p className="mt-0.5 text-xs text-[var(--text-muted)]">
                    Exposes cleaner public model names while continuing to accept upstream IDs.
                  </p>
                </div>
                <ToggleSwitch
                  id="strip-free-suffix-switch"
                  label="Strip -free suffix from public models"
                  checked={stripFreeSuffix}
                  onChange={(next) => void handleToggleStripFreeSuffix(next)}
                />
              </div>

              <div className="space-y-2">
                <div className="flex items-center justify-between gap-2">
                  <label
                    htmlFor="model-aliases-json"
                    className="text-xs font-medium text-[var(--text-secondary)]"
                  >
                    Model aliases JSON (e.g.{" "}
                    <code className="font-mono text-[11px]">{'{"beam-pro": "beam-free"}'}</code>)
                  </label>
                  <Button
                    variant="primary"
                    size="sm"
                    disabled={savingAliases || !aliasStatus.valid}
                    onClick={() => void handleSaveModelAliases()}
                  >
                    {savingAliases ? "Saving…" : "Save Aliases"}
                  </Button>
                </div>
                <textarea
                  id="model-aliases-json"
                  rows={4}
                  value={modelAliasesInput}
                  onChange={(e) => setModelAliasesInput(e.target.value)}
                  placeholder="{ }"
                  spellCheck={false}
                  className={`${INPUT_CLASS} font-mono text-xs`}
                />
              </div>
            </div>
          </Card>
        </div>
      )}

      {/* Tab 3: Storage & Backup */}
      {activeTab === "storage" && (
        <div className="grid grid-cols-1 gap-4 lg:grid-cols-12">
          <Card
            className="lg:col-span-12"
            title="SQLite Log Retention & Vacuum"
            subtitle="Prune old AI routing history automatically and reclaim SQLite disk space"
            actions={
              <StatusPill tone="neutral">
                {formatBytes(data?.system.db_size_bytes ?? 0)} ·{" "}
                {(data?.system.db_log_count ?? 0).toLocaleString()} logs
              </StatusPill>
            }
          >
            <div className="flex flex-wrap items-center justify-between gap-4">
              <div className="flex flex-wrap items-center gap-3">
                <label className="flex items-center gap-2 text-xs text-[var(--text-secondary)]">
                  <span>Keep:</span>
                  <select
                    value={data?.settings.log_retention_days ?? 0}
                    onChange={(e) => {
                      const val = Number(e.target.value);
                      void handleChangeLogRetention(val > 0 ? val : null);
                    }}
                    className={`${INPUT_CLASS} w-auto py-1.5 font-mono text-xs`}
                  >
                    <option value={7}>7 Days</option>
                    <option value={14}>14 Days</option>
                    <option value={30}>30 Days</option>
                    <option value={90}>90 Days</option>
                    <option value={0}>Unlimited</option>
                  </select>
                </label>

                <label className="flex items-center gap-2 text-xs text-[var(--text-secondary)]">
                  <span>Max logs:</span>
                  <select
                    value={data?.settings.log_max_entries ?? 0}
                    onChange={(e) => {
                      const val = Number(e.target.value);
                      void handleChangeMaxLogs(val > 0 ? val : null);
                    }}
                    className={`${INPUT_CLASS} w-auto py-1.5 font-mono text-xs`}
                  >
                    <option value={5000}>5,000</option>
                    <option value={10000}>10,000</option>
                    <option value={25000}>25,000</option>
                    <option value={50000}>50,000</option>
                    <option value={0}>Unlimited</option>
                  </select>
                </label>
              </div>

              <Button
                variant="secondary"
                size="sm"
                disabled={pruningLogs}
                onClick={() => void handlePruneLogs()}
              >
                <Database className="h-3.5 w-3.5" />
                {pruningLogs ? "Vacuuming…" : "Prune & Vacuum"}
              </Button>
            </div>
          </Card>

          <Card
            className="lg:col-span-6"
            bodyClassName="flex flex-col"
            title="Export Backup"
            subtitle="Download a portable JSON snapshot of proxies, providers, combos, and keys"
          >
            <div className="flex flex-1 flex-col justify-between gap-4">
              <div className="flex items-center justify-between gap-3 rounded-xl bg-[var(--bg-elevated)]/60 p-3.5">
                <div className="min-w-0">
                  <label
                    htmlFor="include-secrets-switch"
                    className="block text-sm font-medium text-[var(--text-primary)] cursor-pointer"
                  >
                    Include secrets
                  </label>
                  <p className="mt-0.5 text-xs text-[var(--text-muted)]">
                    API keys, OAuth refresh tokens, and proxy passwords
                  </p>
                </div>
                <ToggleSwitch
                  id="include-secrets-switch"
                  label="Include secrets in backup export"
                  checked={includeSecrets}
                  onChange={setIncludeSecrets}
                />
              </div>

              <div className="flex justify-end">
                <Button
                  variant="primary"
                  size="sm"
                  disabled={exporting}
                  onClick={() => void handleExportBackup()}
                >
                  <Download className="h-3.5 w-3.5" />
                  {exporting ? "Exporting…" : "Export JSON"}
                </Button>
              </div>
            </div>
          </Card>

          <Card
            className="lg:col-span-6"
            bodyClassName="flex flex-col"
            title="Restore Backup"
            subtitle="Import a previously exported tesie-backup-*.json file"
          >
            <div className="flex flex-1 flex-col justify-between gap-4">
              <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl bg-[var(--bg-elevated)]/60 p-3.5">
                <span className="text-sm font-medium text-[var(--text-primary)]">Import mode</span>
                <SegmentedControl
                  size="sm"
                  value={replaceOnImport ? "replace" : "merge"}
                  onChange={(val) => setReplaceOnImport(val === "replace")}
                  options={[
                    { value: "merge", label: "Merge items" },
                    { value: "replace", label: "Replace all" },
                  ]}
                />
              </div>

              <div className="flex items-center justify-end gap-2">
                <Button
                  variant="secondary"
                  size="sm"
                  disabled={importing}
                  onClick={() => fileInputRef.current?.click()}
                >
                  <Upload className="h-3.5 w-3.5" />
                  {importing ? "Restoring…" : "Import JSON"}
                </Button>
                <input
                  ref={fileInputRef}
                  type="file"
                  accept=".json,application/json"
                  className="hidden"
                  onChange={(e) => void handleFileSelected(e)}
                />
              </div>

              {lastImportSummary && (
                <div className="rounded-xl bg-[var(--success-soft)] px-3.5 py-2.5 text-xs text-[var(--success)]">
                  Restored {lastImportSummary.proxies} proxies,{" "}
                  {lastImportSummary.custom_providers} custom providers,{" "}
                  {lastImportSummary.combos} combos, and {lastImportSummary.api_keys} API keys.
                </div>
              )}
            </div>
          </Card>

          <Card
            className="lg:col-span-12"
            title="Quick Maintenance"
            subtitle="Clear temporary queues or historical telemetry without changing configuration"
          >
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
              <div className="flex flex-col justify-between gap-3 rounded-xl bg-[var(--bg-elevated)]/60 p-4">
                <div>
                  <div className="text-sm font-medium text-[var(--text-primary)]">
                    Reset Cooldowns
                  </div>
                  <p className="mt-0.5 text-xs text-[var(--text-muted)]">
                    Clears temporary cooldown locks on all IPs and provider accounts.
                  </p>
                </div>
                <div>
                  <Button
                    variant="secondary"
                    size="sm"
                    disabled={resettingCooldowns}
                    onClick={() => void handleResetCooldowns()}
                  >
                    <RotateCcw
                      className={`h-3.5 w-3.5 ${resettingCooldowns ? "animate-spin" : "text-[var(--warning)]"}`}
                    />
                    {resettingCooldowns ? "Resetting…" : "Reset Cooldowns"}
                  </Button>
                </div>
              </div>

              <div className="flex flex-col justify-between gap-3 rounded-xl bg-[var(--bg-elevated)]/60 p-4">
                <div>
                  <div className="text-sm font-medium text-[var(--text-primary)]">
                    Clear Request Logs
                  </div>
                  <p className="mt-0.5 text-xs text-[var(--text-muted)]">
                    Deletes stored AI routing request history rows from SQLite.
                  </p>
                </div>
                <div>
                  <Button
                    variant="secondary"
                    size="sm"
                    disabled={clearingLogs}
                    onClick={() => void handleClearLogs()}
                  >
                    <Trash2 className="h-3.5 w-3.5 text-[var(--danger)]" />
                    {clearingLogs ? "Clearing…" : "Clear Logs"}
                  </Button>
                </div>
              </div>

              <div className="flex flex-col justify-between gap-3 rounded-xl bg-[var(--bg-elevated)]/60 p-4">
                <div>
                  <div className="text-sm font-medium text-[var(--text-primary)]">
                    Reset Telemetry
                  </div>
                  <p className="mt-0.5 text-xs text-[var(--text-muted)]">
                    Resets Token Saver compression counters and recent savings logs.
                  </p>
                </div>
                <div>
                  <Button
                    variant="secondary"
                    size="sm"
                    disabled={clearingTokenSaver}
                    onClick={() => void handleClearTokenSaver()}
                  >
                    <RefreshCw
                      className={`h-3.5 w-3.5 ${clearingTokenSaver ? "animate-spin" : ""}`}
                    />
                    Reset Telemetry
                  </Button>
                </div>
              </div>
            </div>
          </Card>
        </div>
      )}

      {/* Tab 4: Security & Reset */}
      {activeTab === "security" && (
        <div className="grid grid-cols-1 gap-4 lg:grid-cols-12">
          <Card
            className="lg:col-span-6"
            bodyClassName="flex flex-col"
            title="Dashboard Access Lock"
            subtitle="Optional password protection for shared networks"
            actions={
              data?.security.protection_enabled ? (
                <StatusPill tone="warning" dot>
                  <Lock className="h-3 w-3" />
                  Password Locked
                </StatusPill>
              ) : (
                <StatusPill tone="success" dot>
                  <LockOpen className="h-3 w-3" />
                  Open (Localhost)
                </StatusPill>
              )
            }
          >
            <div className="flex flex-1 flex-col justify-between gap-4">
              <p className="text-xs leading-relaxed text-[var(--text-muted)]">
                Tesie binds to <code className="font-mono">127.0.0.1</code> by default. Set an admin
                password if you expose the dashboard over a LAN or reverse proxy.
              </p>

              {data?.security.env_admin_token_active ? (
                <div className="rounded-xl bg-[var(--bg-elevated)]/70 p-3.5 text-xs text-[var(--text-secondary)]">
                  Locked via <code className="font-mono font-semibold">ADMIN_TOKEN</code> environment
                  variable. Unset it to manage dashboard passwords here.
                </div>
              ) : (
                <form onSubmit={handleSavePassword} className="space-y-3">
                  <div className="flex flex-wrap items-center gap-2">
                    <input
                      type="password"
                      placeholder={
                        data?.security.has_admin_password
                          ? "Enter new password…"
                          : "Set dashboard password"
                      }
                      value={passwordInput}
                      onChange={(e) => setPasswordInput(e.target.value)}
                      className={`${INPUT_CLASS} min-w-[200px] flex-1 font-mono text-xs`}
                    />
                    <Button
                      type="submit"
                      variant="primary"
                      size="sm"
                      disabled={!passwordInput.trim() || savingPassword}
                    >
                      <ShieldCheck className="h-3.5 w-3.5" />
                      {savingPassword ? "Saving…" : "Save Password"}
                    </Button>
                    {data?.security.has_admin_password && (
                      <Button
                        type="button"
                        variant="ghost"
                        size="sm"
                        disabled={savingPassword}
                        onClick={() => void handleClearPassword()}
                      >
                        Remove Lock
                      </Button>
                    )}
                  </div>
                </form>
              )}
            </div>
          </Card>

          <Card
            className="lg:col-span-6"
            bodyClassName="flex flex-col"
            title="Danger Zone"
            subtitle="Irreversible factory reset of all gateway data"
          >
            <div className="flex flex-1 flex-col justify-between gap-4">
              <div className="rounded-xl bg-[var(--danger-soft)]/50 p-3.5 text-xs leading-relaxed text-[var(--danger)]">
                Wipes all proxies, accounts, API keys, combos, custom providers, request history,
                cache, and telemetry, then restores settings to defaults. Your dashboard password stays
                intact.
              </div>

              <div className="flex flex-wrap items-center justify-between gap-3">
                <div className="flex items-center gap-2">
                  <label
                    htmlFor="factory-reset-confirm"
                    className="text-xs text-[var(--text-secondary)]"
                  >
                    Type <code className="font-mono text-[11px] text-[var(--danger)]">RESET</code> to
                    confirm:
                  </label>
                  <input
                    id="factory-reset-confirm"
                    type="text"
                    value={resetConfirmText}
                    onChange={(e) => setResetConfirmText(e.target.value)}
                    placeholder="RESET"
                    spellCheck={false}
                    autoComplete="off"
                    className={`${INPUT_CLASS} w-28 font-mono text-xs`}
                  />
                </div>

                <Button
                  variant="danger"
                  size="sm"
                  disabled={resettingAll || resetConfirmText !== "RESET"}
                  onClick={() => void handleFactoryReset()}
                >
                  <Trash2 className={`h-3.5 w-3.5 ${resettingAll ? "animate-pulse" : ""}`} />
                  {resettingAll ? "Resetting…" : "Reset Everything"}
                </Button>
              </div>
            </div>
          </Card>
        </div>
      )}
      </SwitchPanel>
    </div>
  );
});

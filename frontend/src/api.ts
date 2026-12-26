import type {
  AntigravityAccountView,
  AntigravityMitmConfig,
  AntigravityQuotaSnapshot,
  ApiKeyView,
  ApplyClaudeCliPayload,
  ApplyCodexCliPayload,
  ApplyOpenCodeCliPayload,
  AuthStatusResponse,
  BackupImportResponse,
  BridgeEvent,
  BridgeStats,
  ClaudeCliStatus,
  CliToolsStatusMap,
  CodexAccountView,
  CodexCliStatus,
  CodexQuotaSnapshot,
  FreebuffAccountView,
  FreecodeAccountView,
  FreebuffQuotaSnapshot,
  ComboRecord,
  CreateApiKeyPayload,
  CreateComboPayload,
  CreateCustomProviderPayload,
  CreatedApiKeyResponse,
  CreateProxyPayload,
  CustomProvider,
  GatewaySettings,
  IpQuotaSummary,
  IpQuotaWithProxies,
  LogQueryParams,
  MihomoProxyState,
  FactoryResetResponse,
  ModelOverride,
  MultimodalBridgeConfig,
  OAuthSessionPollStatus,
  OpenAiModelEntry,
  OpenCodeCliStatus,
  ProviderCatalogItem,
  ProviderConfig,
  ProviderQuotaSummary,
  ProviderTestResult,
  ProxiesListResponse,
  ProxyBriefListResponse,
  ProxyWithQuota,
  QuotaProbeStatus,
  QuotaProbeSummary,
  ResetCooldownsResponse,
  ResponseCacheStats,
  SettingsFullResponse,
  StartedOAuthFlow,
  StatusResponse,
  SystemLogQueryParams,
  SystemLogsResponse,
  TokenSaverConfig,
  TokenSaverStateResponse,
  TokenSaverTestResponse,
  TopologyResponse,
  UpdateApiKeyPayload,
  UpdateApplyResponse,
  UpdateBridgePayload,
  UpdateCheckResponse,
  UpdateComboPayload,
  UpdateCustomProviderPayload,
  UpdateIpQuotaLimitsPayload,
  UpdateMitmConfigPayload,
  UpdateProviderConfigPayload,
  UpsertModelOverridePayload,
  UpdateProxyPayload,
  UpdateSettingsExtendedPayload,
  UsageLogRecord,
  UsagePeriod,
  UsageSummary,
  VerifiedBatchResetResult,
  VerifiedQuotaResetResult,
} from "./types";

const ADMIN_TOKEN_STORAGE_KEY = "tesie_admin_token";
const LEGACY_ADMIN_TOKEN_KEY = "tesroute_admin_token";

// Admin endpoints are local, so anything past this is a stuck backend rather
// than a slow network.
const REQUEST_TIMEOUT_MS = 20_000;

export class ApiError extends Error {
  status: number;
  rawBody?: string;
  responseHeaders?: Record<string, string>;
  constructor(
    status: number,
    message: string,
    rawBody?: string,
    responseHeaders?: Record<string, string>,
  ) {
    super(message);
    this.status = status;
    this.rawBody = rawBody;
    this.responseHeaders = responseHeaders;
  }
}

export function getStoredAdminToken(): string {
  try {
    return (
      localStorage.getItem(ADMIN_TOKEN_STORAGE_KEY) ||
      localStorage.getItem(LEGACY_ADMIN_TOKEN_KEY) ||
      ""
    );
  } catch {
    return "";
  }
}

export function setStoredAdminToken(token: string): void {
  try {
    const clean = token.trim();
    if (clean) {
      localStorage.setItem(ADMIN_TOKEN_STORAGE_KEY, clean);
    } else {
      localStorage.removeItem(ADMIN_TOKEN_STORAGE_KEY);
    }
  } catch {
    // ignore storage failures
  }
}

async function requestJson<T>(path: string, init: RequestInit = {}): Promise<T> {
  const headers = new Headers(init.headers);
  if (init.body && !headers.has("Content-Type")) {
    headers.set("Content-Type", "application/json");
  }
  const token = getStoredAdminToken();
  if (token) {
    headers.set("X-Admin-Token", token);
  }

  // Without a deadline a slow backend (e.g. a very large proxy pool) makes the
  // request hang forever and the UI silently keeps showing zeros.
  const timeoutMs = REQUEST_TIMEOUT_MS;
  const controller = new AbortController();
  const timer = window.setTimeout(() => controller.abort(), timeoutMs);
  const signal = init.signal ?? controller.signal;

  try {
    const resp = await fetch(path, { ...init, headers, signal });
  if (resp.status === 204) {
    return undefined as T;
  }

    const text = await resp.text();
    let parsed: Record<string, unknown> | null = null;
    try {
      parsed = text ? (JSON.parse(text) as Record<string, unknown>) : null;
    } catch {
      parsed = null;
    }

    if (!resp.ok) {
      const msg =
        (parsed && typeof parsed.error === "string" && parsed.error) ||
        (parsed &&
          typeof parsed.error === "object" &&
          parsed.error !== null &&
          typeof (parsed.error as Record<string, unknown>).message === "string" &&
          ((parsed.error as Record<string, unknown>).message as string)) ||
        text ||
        `HTTP ${resp.status}`;
      throw new ApiError(resp.status, msg);
    }

    return (parsed ?? {}) as T;
  } catch (err) {
    if (err instanceof DOMException && err.name === "AbortError") {
      throw new ApiError(408, `Request timed out after ${timeoutMs}ms: ${path}`);
    }
    throw err;
  } finally {
    window.clearTimeout(timer);
  }
}

export const api = {
  getStatus: () => requestJson<StatusResponse>("/api/admin/status"),

  updateAutostart: (enabled: boolean) =>
    requestJson<{ auto_start_enabled: boolean; daemon_path: string; data_dir: string }>(
      "/api/admin/system/autostart",
      {
        method: "POST",
        body: JSON.stringify({ enabled }),
      },
    ),

  getTopology: () => requestJson<TopologyResponse>("/api/admin/topology"),

  getProxiesWithMeta: async (params?: {
    limit?: number;
    offset?: number;
    q?: string;
    status?: "all" | "healthy" | "timeout";
  }): Promise<ProxiesListResponse> => {
    const search = new URLSearchParams();
    if (params?.limit !== undefined) search.set("limit", String(params.limit));
    if (params?.offset !== undefined) search.set("offset", String(params.offset));
    if (params?.q) search.set("q", params.q);
    if (params?.status && params.status !== "all") search.set("status", params.status);
    const qs = search.toString();
    const res = await requestJson<ProxiesListResponse>(
      `/api/admin/proxies${qs ? `?${qs}` : ""}`,
    );
    const rows = res.proxies || [];
    return {
      proxies: rows,
      total: res.total ?? rows.length,
      offset: res.offset ?? 0,
      limit: res.limit ?? rows.length,
      next_node_index: res.next_node_index ?? 1,
      summary: res.summary ?? {
        total: rows.length,
        healthy: 0,
        timeout: 0,
        distinct_ips: 0,
        avg_delay_ms: null,
        cooling: 0,
      },
      test_interval_sec: res.test_interval_sec ?? 15,
      test_url: res.test_url,
      last_auto_test_at: res.last_auto_test_at ?? null,
      state_warning: res.state_warning ?? null,
    };
  },

  getProxiesBrief: async (): Promise<ProxyBriefListResponse> => {
    const res = await requestJson<ProxyBriefListResponse>("/api/admin/proxies/brief");
    return {
      proxies: res.proxies || [],
      test_interval_sec: res.test_interval_sec ?? 15,
      test_url: res.test_url,
      last_auto_test_at: res.last_auto_test_at ?? null,
    };
  },

  getProxies: async (): Promise<ProxyWithQuota[]> => {
    const res = await requestJson<{ proxies: ProxyWithQuota[] }>("/api/admin/proxies");
    return res.proxies || [];
  },

  createProxy: async (payload: CreateProxyPayload): Promise<ProxyWithQuota> => {
    const res = await requestJson<{ proxy: ProxyWithQuota }>("/api/admin/proxies", {
      method: "POST",
      body: JSON.stringify(payload),
    });
    return res.proxy;
  },

  importProxies: async (
    urls_text: string,
  ): Promise<{ imported: number; skipped?: string[]; proxies: ProxyWithQuota[] }> => {
    return requestJson<{ imported: number; skipped?: string[]; proxies: ProxyWithQuota[] }>(
      "/api/admin/proxies/import",
      {
        method: "POST",
        body: JSON.stringify({ urls_text }),
      },
    );
  },

  updateProxyTestConfig: async (payload: {
    test_interval_sec?: number;
    test_url?: string;
  }): Promise<{ test_interval_sec: number; test_url?: string; last_auto_test_at: number | null }> => {
    return requestJson("/api/admin/proxies/test-config", {
      method: "PUT",
      body: JSON.stringify(payload),
    });
  },

  updateProxyTestInterval: async (
    test_interval_sec: number,
  ): Promise<{ test_interval_sec: number; test_url?: string; last_auto_test_at: number | null }> => {
    return api.updateProxyTestConfig({ test_interval_sec });
  },

  updateProxy: async (id: string, payload: UpdateProxyPayload): Promise<ProxyWithQuota> => {
    const res = await requestJson<{ proxy: ProxyWithQuota }>(
      `/api/admin/proxies/${encodeURIComponent(id)}`,
      {
        method: "PATCH",
        body: JSON.stringify(payload),
      },
    );
    return res.proxy;
  },

  deleteProxy: async (id: string): Promise<void> => {
    await requestJson(`/api/admin/proxies/${encodeURIComponent(id)}`, {
      method: "DELETE",
    });
  },

  batchDeleteProxies: async (ids: string[]): Promise<{ deleted: number }> => {
    return requestJson("/api/admin/proxies/batch-delete", {
      method: "POST",
      body: JSON.stringify({ ids }),
    });
  },

  normalizeProxyNames: async (): Promise<{ renamed: number }> => {
    return requestJson("/api/admin/proxies/normalize-names", {
      method: "POST",
    });
  },

  testAllProxies: async (): Promise<{
    tested: MihomoProxyState[];
    last_auto_test_at: number | null;
  }> => {
    return requestJson("/api/admin/proxies/test", {
      method: "POST",
    });
  },

  testSingleProxy: async (
    id: string,
  ): Promise<{ proxy: ProxyWithQuota; alive: boolean; latency_ms: number | null }> => {
    return requestJson(`/api/admin/proxies/${encodeURIComponent(id)}/test`, {
      method: "POST",
    });
  },

  getIpQuotasWithMeta: async (params?: {
    limit?: number;
    offset?: number;
  }): Promise<{
    ip_quotas: IpQuotaWithProxies[];
    total: number;
    summary: IpQuotaSummary | null;
    refreshed_at: number;
    refresh_interval_sec: number;
    probe_status: QuotaProbeStatus | null;
  }> => {
    const search = new URLSearchParams();
    if (params?.limit !== undefined) search.set("limit", String(params.limit));
    if (params?.offset !== undefined) search.set("offset", String(params.offset));
    const qs = search.toString();
    const res = await requestJson<{
      ip_quotas: IpQuotaWithProxies[];
      total?: number;
      summary?: IpQuotaSummary;
      refreshed_at?: number;
      refresh_interval_sec?: number;
      probe_status?: QuotaProbeStatus;
    }>(`/api/admin/quotas/ips${qs ? `?${qs}` : ""}`);
    const rows = res.ip_quotas || [];
    return {
      ip_quotas: rows,
      total: res.total ?? rows.length,
      summary: res.summary ?? null,
      refreshed_at: res.refreshed_at ?? Date.now(),
      refresh_interval_sec: res.refresh_interval_sec ?? 30,
      probe_status: res.probe_status ?? null,
    };
  },

  probeIpQuotasNow: async (): Promise<{
    summary: QuotaProbeSummary;
    ip_quotas: IpQuotaWithProxies[];
    probe_status: QuotaProbeStatus;
  }> => {
    return requestJson("/api/admin/quotas/ips/check", {
      method: "POST",
    });
  },

  getIpQuotas: async (): Promise<IpQuotaWithProxies[]> => {
    const res = await requestJson<{ ip_quotas: IpQuotaWithProxies[] }>("/api/admin/quotas/ips");
    return res.ip_quotas || [];
  },

  getProviderQuotas: async (): Promise<ProviderQuotaSummary[]> => {
    const res = await requestJson<{ providers: ProviderQuotaSummary[] }>(
      "/api/admin/quotas/providers",
    );
    return res.providers || [];
  },

  getProviderQuotasWithAccounts: async (): Promise<{
    providers: ProviderQuotaSummary[];
    antigravity_accounts: AntigravityAccountView[];
    codex_accounts: CodexAccountView[];
    freebuff_accounts: FreebuffAccountView[];
    freecode_accounts: FreecodeAccountView[];
  }> => {
    const res = await requestJson<{
      providers: ProviderQuotaSummary[];
      antigravity_accounts?: AntigravityAccountView[];
      codex_accounts?: CodexAccountView[];
      freebuff_accounts?: FreebuffAccountView[];
      freecode_accounts?: FreecodeAccountView[];
    }>("/api/admin/quotas/providers");
    return {
      providers: res.providers || [],
      antigravity_accounts: res.antigravity_accounts || [],
      codex_accounts: res.codex_accounts || [],
      freebuff_accounts: res.freebuff_accounts || [],
      freecode_accounts: res.freecode_accounts || [],
    };
  },

  updateIpQuotaLimits: async (
    ipKey: string,
    payload: UpdateIpQuotaLimitsPayload,
  ): Promise<void> => {
    await requestJson(`/api/admin/quotas/ips/${encodeURIComponent(ipKey)}`, {
      method: "PATCH",
      body: JSON.stringify(payload),
    });
  },

  resetIpQuota: async (ipKey: string): Promise<VerifiedQuotaResetResult> => {
    return requestJson<VerifiedQuotaResetResult>(
      `/api/admin/quotas/ips/${encodeURIComponent(ipKey)}/reset`,
      {
        method: "POST",
      },
    );
  },

  resetAllCoolingIpQuotas: async (): Promise<VerifiedBatchResetResult> => {
    return requestJson<VerifiedBatchResetResult>("/api/admin/quotas/ips/reset-all", {
      method: "POST",
    });
  },

  getAntigravityAccounts: async (): Promise<AntigravityAccountView[]> => {
    const res = await requestJson<{ accounts: AntigravityAccountView[] }>(
      "/api/admin/antigravity/accounts",
    );
    return res.accounts || [];
  },

  startAntigravityOAuth: async (): Promise<StartedOAuthFlow> => {
    return requestJson<StartedOAuthFlow>("/api/admin/antigravity/oauth/start", {
      method: "POST",
    });
  },

  pollAntigravityOAuth: async (state: string): Promise<OAuthSessionPollStatus> => {
    return requestJson<OAuthSessionPollStatus>(
      `/api/admin/antigravity/oauth/poll/${encodeURIComponent(state)}`,
    );
  },

  completeAntigravityOAuth: async (payload: {
    callback_url: string;
    redirect_uri?: string;
  }): Promise<{ accounts: AntigravityAccountView[] }> => {
    return requestJson("/api/admin/antigravity/oauth/complete", {
      method: "POST",
      body: JSON.stringify(payload),
    });
  },

  importAntigravityAccount: async (payload: {
    name?: string;
    email?: string;
    refresh_token: string;
    project_id?: string;
  }): Promise<{ accounts: AntigravityAccountView[] }> => {
    return requestJson("/api/admin/antigravity/accounts/import", {
      method: "POST",
      body: JSON.stringify(payload),
    });
  },

  refreshAntigravityQuotas: async (): Promise<{
    refreshed: number;
    accounts: AntigravityAccountView[];
  }> => {
    return requestJson("/api/admin/antigravity/quotas/refresh", {
      method: "POST",
    });
  },

  refreshSingleAntigravityQuota: async (
    id: string,
  ): Promise<{ quota: AntigravityQuotaSnapshot; accounts: AntigravityAccountView[] }> => {
    return requestJson(`/api/admin/antigravity/accounts/${encodeURIComponent(id)}/refresh-quota`, {
      method: "POST",
    });
  },

  getCodexAccounts: async (): Promise<CodexAccountView[]> => {
    const res = await requestJson<{ accounts: CodexAccountView[] }>(
      "/api/admin/codex/accounts",
    );
    return res.accounts || [];
  },

  startCodexOAuth: async (): Promise<StartedOAuthFlow> => {
    return requestJson<StartedOAuthFlow>("/api/admin/codex/oauth/start", {
      method: "POST",
    });
  },

  pollCodexOAuth: async (state: string): Promise<OAuthSessionPollStatus> => {
    return requestJson<OAuthSessionPollStatus>(
      `/api/admin/codex/oauth/poll/${encodeURIComponent(state)}`,
    );
  },

  completeCodexOAuth: async (payload: {
    callback_url: string;
    redirect_uri?: string;
    code_verifier?: string;
  }): Promise<{ connection: import("./types").ProviderConnectionRecord; accounts: CodexAccountView[] }> => {
    return requestJson("/api/admin/codex/oauth/complete", {
      method: "POST",
      body: JSON.stringify(payload),
    });
  },

  importCodexAccount: async (payload: {
    label?: string;
    email_hint?: string;
    refresh_token: string;
  }): Promise<{ connection: import("./types").ProviderConnectionRecord; accounts: CodexAccountView[] }> => {
    return requestJson("/api/admin/codex/accounts/import", {
      method: "POST",
      body: JSON.stringify(payload),
    });
  },

  refreshCodexQuotas: async (): Promise<{ refreshed: number; accounts: CodexAccountView[] }> => {
    return requestJson("/api/admin/codex/quotas/refresh", {
      method: "POST",
    });
  },

  getFreebuffAccounts: async (): Promise<FreebuffAccountView[]> => {
    const res = await requestJson<{ accounts: FreebuffAccountView[] }>(
      "/api/admin/freebuff/accounts",
    );
    return res.accounts || [];
  },

  startFreebuffOAuth: async (): Promise<StartedOAuthFlow> => {
    return requestJson<StartedOAuthFlow>("/api/admin/freebuff/oauth/start", {
      method: "POST",
    });
  },

  pollFreebuffOAuth: async (state: string): Promise<OAuthSessionPollStatus> => {
    return requestJson<OAuthSessionPollStatus>(
      `/api/admin/freebuff/oauth/poll/${encodeURIComponent(state)}`,
    );
  },

  importFreebuffAccount: async (payload: {
    label?: string;
    email_hint?: string;
    auth_token: string;
  }): Promise<{ connection: import("./types").ProviderConnectionRecord; accounts: FreebuffAccountView[] }> => {
    return requestJson("/api/admin/freebuff/accounts/import", {
      method: "POST",
      body: JSON.stringify(payload),
    });
  },

  refreshFreebuffQuotas: async (): Promise<{ refreshed: number; accounts: FreebuffAccountView[] }> => {
    return requestJson("/api/admin/freebuff/quotas/refresh", {
      method: "POST",
    });
  },

  refreshSingleFreebuffQuota: async (
    id: string,
  ): Promise<{ quota: FreebuffQuotaSnapshot; accounts: FreebuffAccountView[] }> => {
    return requestJson(`/api/admin/freebuff/accounts/${encodeURIComponent(id)}/refresh-quota`, {
      method: "POST",
    });
  },

  getFreecodeAccounts: async (): Promise<FreecodeAccountView[]> => {
    const res = await requestJson<{ accounts: FreecodeAccountView[] }>(
      "/api/admin/freecode/accounts",
    );
    return res.accounts || [];
  },

  startFreecodeOAuth: async (): Promise<StartedOAuthFlow> => {
    return requestJson<StartedOAuthFlow>("/api/admin/freecode/oauth/start", {
      method: "POST",
    });
  },

  pollFreecodeOAuth: async (state: string): Promise<OAuthSessionPollStatus> => {
    return requestJson<OAuthSessionPollStatus>(
      `/api/admin/freecode/oauth/poll/${encodeURIComponent(state)}`,
    );
  },

  importFreecodeAccount: async (payload: {
    label?: string;
    email_hint?: string;
    auth_token: string;
  }): Promise<{ connection: import("./types").ProviderConnectionRecord; accounts: FreecodeAccountView[] }> => {
    return requestJson("/api/admin/freecode/accounts/import", {
      method: "POST",
      body: JSON.stringify(payload),
    });
  },

  refreshFreecodeQuotas: async (): Promise<{ refreshed: number; accounts: FreecodeAccountView[] }> => {
    return requestJson("/api/admin/freecode/quotas/refresh", {
      method: "POST",
    });
  },

  addProviderCustomModel: async (
    providerId: string,
    modelId: string,
  ): Promise<{ custom_models: string[] }> => {
    return requestJson(
      `/api/admin/providers/${encodeURIComponent(providerId)}/custom-models`,
      {
        method: "POST",
        body: JSON.stringify({ model_id: modelId }),
      },
    );
  },

  removeProviderCustomModel: async (
    providerId: string,
    modelId: string,
  ): Promise<{ custom_models: string[] }> => {
    return requestJson(
      `/api/admin/providers/${encodeURIComponent(providerId)}/custom-models`,
      {
        method: "DELETE",
        body: JSON.stringify({ model_id: modelId }),
      },
    );
  },

  refreshSingleFreecodeQuota: async (
    id: string,
  ): Promise<{ quota: FreecodeAccountView["quota"]; accounts: FreecodeAccountView[] }> => {
    return requestJson(`/api/admin/freecode/accounts/${encodeURIComponent(id)}/refresh-quota`, {
      method: "POST",
    });
  },

  refreshSingleCodexQuota: async (
    id: string,
  ): Promise<{ quota: CodexQuotaSnapshot; accounts: CodexAccountView[] }> => {
    return requestJson(`/api/admin/codex/accounts/${encodeURIComponent(id)}/refresh-quota`, {
      method: "POST",
    });
  },

  redeemCodexResetCredit: async (
    id: string,
  ): Promise<{ quota: CodexQuotaSnapshot; accounts: CodexAccountView[] }> => {
    return requestJson(`/api/admin/codex/accounts/${encodeURIComponent(id)}/redeem-credit`, {
      method: "POST",
    });
  },

  createConnection: async (payload: {
    provider_id: string;
    name: string;
    api_key?: string;
    auth_data_json?: string;
    proxy_node_id?: string;
    enabled?: boolean;
  }): Promise<{ connection: import("./types").ProviderConnectionRecord }> => {
    return requestJson("/api/admin/connections", {
      method: "POST",
      body: JSON.stringify(payload),
    });
  },

  updateConnection: async (
    id: string,
    payload: {
      name?: string;
      api_key?: string;
      auth_data_json?: string;
      enabled?: boolean;
      proxy_node_id?: string | null;
      reset_cooldown?: boolean;
    },
  ): Promise<void> => {
    await requestJson(`/api/admin/connections/${encodeURIComponent(id)}`, {
      method: "PATCH",
      body: JSON.stringify(payload),
    });
  },

  deleteConnection: async (id: string): Promise<void> => {
    await requestJson(`/api/admin/connections/${encodeURIComponent(id)}`, {
      method: "DELETE",
    });
  },

  getUsage: async (period: UsagePeriod = "today", limit = 50): Promise<UsageSummary> => {
    return requestJson<UsageSummary>(
      `/api/admin/usage?period=${encodeURIComponent(period)}&limit=${limit}`,
    );
  },

  getLogs: async (params: LogQueryParams = {}): Promise<UsageLogRecord[]> => {
    const sp = new URLSearchParams();
    if (params.limit) sp.set("limit", String(params.limit));
    if (params.status) sp.set("status", params.status);
    if (params.proxy) sp.set("proxy", params.proxy);
    if (params.model) sp.set("model", params.model);
    if (params.q) sp.set("q", params.q);
    const qs = sp.toString();
    const res = await requestJson<{ logs: UsageLogRecord[] }>(
      `/api/admin/logs${qs ? `?${qs}` : ""}`,
    );
    return res.logs || [];
  },

  clearLogs: async (): Promise<{ deleted: number }> => {
    return requestJson<{ deleted: number }>("/api/admin/logs", { method: "DELETE" });
  },

  getSystemLogs: async (params: SystemLogQueryParams = {}): Promise<SystemLogsResponse> => {
    const sp = new URLSearchParams();
    if (params.limit) sp.set("limit", String(params.limit));
    if (params.level) sp.set("level", params.level);
    if (params.source) sp.set("source", params.source);
    if (params.trigger) sp.set("trigger", params.trigger);
    if (params.q) sp.set("q", params.q);
    if (params.after_id !== undefined) sp.set("after_id", String(params.after_id));
    const qs = sp.toString();
    return requestJson<SystemLogsResponse>(`/api/admin/system-logs${qs ? `?${qs}` : ""}`);
  },

  clearSystemLogs: async (): Promise<{ deleted: number }> => {
    return requestJson<{ deleted: number }>("/api/admin/system-logs", { method: "DELETE" });
  },

  getModels: async (): Promise<OpenAiModelEntry[]> => {
    const res = await requestJson<{ data: OpenAiModelEntry[] }>("/api/admin/models");
    return res.data || [];
  },

  getKeys: async (): Promise<ApiKeyView[]> => {
    const res = await requestJson<{ keys: ApiKeyView[] }>("/api/admin/keys");
    return res.keys || [];
  },

  createKey: async (payload: CreateApiKeyPayload): Promise<CreatedApiKeyResponse> => {
    return requestJson<CreatedApiKeyResponse>("/api/admin/keys", {
      method: "POST",
      body: JSON.stringify(payload),
    });
  },

  updateKey: async (id: string, payload: UpdateApiKeyPayload): Promise<ApiKeyView> => {
    const res = await requestJson<{ key: ApiKeyView }>(
      `/api/admin/keys/${encodeURIComponent(id)}`,
      {
        method: "PATCH",
        body: JSON.stringify(payload),
      },
    );
    return res.key;
  },

  deleteKey: async (id: string): Promise<void> => {
    await requestJson(`/api/admin/keys/${encodeURIComponent(id)}`, {
      method: "DELETE",
    });
  },

  getSettings: async (): Promise<GatewaySettings> => {
    const res = await requestJson<{ settings: GatewaySettings }>("/api/admin/settings");
    return res.settings;
  },

  updateSettings: async (payload: Partial<GatewaySettings>): Promise<GatewaySettings> => {
    const res = await requestJson<{ settings: GatewaySettings }>("/api/admin/settings", {
      method: "PUT",
      body: JSON.stringify(payload),
    });
    return res.settings;
  },

  getProviders: async (): Promise<ProviderCatalogItem[]> => {
    const res = await requestJson<{ providers: ProviderCatalogItem[] }>("/api/admin/providers");
    return res.providers || [];
  },

  updateProviderConfig: async (
    id: string,
    payload: UpdateProviderConfigPayload,
  ): Promise<ProviderConfig> => {
    const res = await requestJson<{ config: ProviderConfig }>(
      `/api/admin/providers/${encodeURIComponent(id)}/config`,
      {
        method: "PUT",
        body: JSON.stringify(payload),
      },
    );
    return res.config;
  },

  testProvider: async (id: string): Promise<ProviderTestResult> => {
    return requestJson<ProviderTestResult>(
      `/api/admin/providers/${encodeURIComponent(id)}/test`,
      { method: "POST" },
    );
  },

  getProviderModelOverrides: async (providerId: string): Promise<ModelOverride[]> => {
    const res = await requestJson<{ overrides: ModelOverride[] }>(
      `/api/admin/providers/${encodeURIComponent(providerId)}/model-overrides`,
    );
    return res.overrides || [];
  },

  upsertProviderModelOverride: async (
    providerId: string,
    payload: UpsertModelOverridePayload,
  ): Promise<ModelOverride> => {
    const res = await requestJson<{ override: ModelOverride }>(
      `/api/admin/providers/${encodeURIComponent(providerId)}/model-overrides`,
      {
        method: "PUT",
        body: JSON.stringify(payload),
      },
    );
    return res.override;
  },

  deleteProviderModelOverride: async (
    providerId: string,
    modelId?: string,
  ): Promise<void> => {
    const qs = modelId ? `?model_id=${encodeURIComponent(modelId)}` : "";
    await requestJson(
      `/api/admin/providers/${encodeURIComponent(providerId)}/model-overrides${qs}`,
      { method: "DELETE" },
    );
  },

  getCombos: async (): Promise<ComboRecord[]> => {
    const res = await requestJson<{ combos: ComboRecord[] }>("/api/admin/combos");
    return res.combos || [];
  },

  createCombo: async (payload: CreateComboPayload): Promise<ComboRecord> => {
    const res = await requestJson<{ combo: ComboRecord }>("/api/admin/combos", {
      method: "POST",
      body: JSON.stringify(payload),
    });
    return res.combo;
  },

  updateCombo: async (id: string, payload: UpdateComboPayload): Promise<ComboRecord> => {
    const res = await requestJson<{ combo: ComboRecord }>(
      `/api/admin/combos/${encodeURIComponent(id)}`,
      {
        method: "PUT",
        body: JSON.stringify(payload),
      },
    );
    return res.combo;
  },

  deleteCombo: async (id: string): Promise<void> => {
    await requestJson(`/api/admin/combos/${encodeURIComponent(id)}`, {
      method: "DELETE",
    });
  },

  getCliToolsStatus: async (): Promise<CliToolsStatusMap> => {
    return requestJson<CliToolsStatusMap>("/api/admin/cli-tools/status");
  },

  applyOpenCodeCli: async (
    payload: ApplyOpenCodeCliPayload,
  ): Promise<{ success: boolean; status: OpenCodeCliStatus }> => {
    return requestJson("/api/admin/cli-tools/opencode", {
      method: "POST",
      body: JSON.stringify(payload),
    });
  },

  resetOpenCodeCli: async (
    model?: string,
  ): Promise<{ success: boolean; status: OpenCodeCliStatus }> => {
    const qs = model ? `?model=${encodeURIComponent(model)}` : "";
    return requestJson(`/api/admin/cli-tools/opencode${qs}`, { method: "DELETE" });
  },

  applyClaudeCli: async (
    payload: ApplyClaudeCliPayload,
  ): Promise<{ success: boolean; status: ClaudeCliStatus }> => {
    return requestJson("/api/admin/cli-tools/claude", {
      method: "POST",
      body: JSON.stringify(payload),
    });
  },

  resetClaudeCli: async (): Promise<{ success: boolean; status: ClaudeCliStatus }> => {
    return requestJson("/api/admin/cli-tools/claude", { method: "DELETE" });
  },

  applyCodexCli: async (
    payload: ApplyCodexCliPayload,
  ): Promise<{ success: boolean; status: CodexCliStatus }> => {
    return requestJson("/api/admin/cli-tools/codex", {
      method: "POST",
      body: JSON.stringify(payload),
    });
  },

  resetCodexCli: async (): Promise<{ success: boolean; status: CodexCliStatus }> => {
    return requestJson("/api/admin/cli-tools/codex", { method: "DELETE" });
  },

  getTokenSaver: async (): Promise<TokenSaverStateResponse> => {
    return requestJson<TokenSaverStateResponse>("/api/admin/token-saver");
  },

  updateTokenSaver: async (
    payload: Partial<
      Omit<TokenSaverConfig, "rtk_categories"> & {
        rtk_categories?: Partial<TokenSaverConfig["rtk_categories"]>;
      }
    >,
  ): Promise<TokenSaverStateResponse> => {
    return requestJson<TokenSaverStateResponse>("/api/admin/token-saver", {
      method: "PUT",
      body: JSON.stringify(payload),
    });
  },

  testTokenSaver: async (payload: {
    text: string;
    tool_name?: string;
    command?: string;
    config?: TokenSaverConfig;
  }): Promise<TokenSaverTestResponse> => {
    return requestJson<TokenSaverTestResponse>("/api/admin/token-saver/test", {
      method: "POST",
      body: JSON.stringify(payload),
    });
  },

  clearTokenSaverStats: async (): Promise<{ deleted: number }> => {
    return requestJson<{ deleted: number }>("/api/admin/token-saver/stats", {
      method: "DELETE",
    });
  },

  getBridgeConfig: async (): Promise<{ config: MultimodalBridgeConfig }> => {
    return requestJson<{ config: MultimodalBridgeConfig }>("/api/admin/bridge");
  },

  updateBridgeConfig: async (
    payload: UpdateBridgePayload,
  ): Promise<{ config: MultimodalBridgeConfig }> => {
    return requestJson<{ config: MultimodalBridgeConfig }>("/api/admin/bridge", {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(payload),
    });
  },

  getBridgeStats: async (): Promise<{ stats: BridgeStats }> => {
    return requestJson<{ stats: BridgeStats }>("/api/admin/bridge/stats");
  },

  simulateBridgeEvent: async (
    payload: Partial<BridgeEvent>,
  ): Promise<{ ok: boolean; event: BridgeEvent }> => {
    return requestJson<{ ok: boolean; event: BridgeEvent }>("/api/admin/bridge/simulate-event", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(payload),
    });
  },

  getMitmConfig: async (): Promise<{ config: AntigravityMitmConfig }> => {
    return requestJson<{ config: AntigravityMitmConfig }>("/api/admin/mitm/config");
  },

  updateMitmConfig: async (
    payload: UpdateMitmConfigPayload,
  ): Promise<{ config: AntigravityMitmConfig }> => {
    return requestJson<{ config: AntigravityMitmConfig }>("/api/admin/mitm/config", {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(payload),
    });
  },

  getAuthStatus: async (): Promise<AuthStatusResponse> => {
    return requestJson<AuthStatusResponse>("/api/admin/auth/status");
  },

  listCustomProviders: async (): Promise<CustomProvider[]> => {
    const res = await requestJson<{ custom_providers: CustomProvider[] }>(
      "/api/admin/custom-providers",
    );
    return res.custom_providers || [];
  },

  discoverCustomProviderFavicon: async (
    baseUrl: string,
  ): Promise<{ base_url: string; favicon_url: string | null }> => {
    return requestJson<{ base_url: string; favicon_url: string | null }>(
      `/api/admin/custom-providers/favicon?base_url=${encodeURIComponent(baseUrl)}`,
    );
  },

  createCustomProvider: async (
    payload: CreateCustomProviderPayload,
  ): Promise<CustomProvider> => {
    const res = await requestJson<{ custom_provider: CustomProvider }>(
      "/api/admin/custom-providers",
      {
        method: "POST",
        body: JSON.stringify(payload),
      },
    );
    return res.custom_provider;
  },

  updateCustomProvider: async (
    id: string,
    payload: UpdateCustomProviderPayload,
  ): Promise<CustomProvider> => {
    const res = await requestJson<{ custom_provider: CustomProvider }>(
      `/api/admin/custom-providers/${encodeURIComponent(id)}`,
      {
        method: "PUT",
        body: JSON.stringify(payload),
      },
    );
    return res.custom_provider;
  },

  deleteCustomProvider: async (id: string): Promise<void> => {
    await requestJson(`/api/admin/custom-providers/${encodeURIComponent(id)}`, {
      method: "DELETE",
    });
  },

  refreshCustomProviderFavicon: async (
    id: string,
  ): Promise<{ custom_provider: CustomProvider; favicon_url: string | null }> => {
    return requestJson(
      `/api/admin/custom-providers/${encodeURIComponent(id)}/refresh-favicon`,
      { method: "POST" },
    );
  },

  fetchCustomProviderModelsPreview: async (payload: {
    base_url: string;
    protocol: string;
    api_type?: string;
    api_keys?: string[];
    custom_headers?: Record<string, string>;
    proxy_mode?: string;
  }): Promise<string[]> => {
    const res = await requestJson<{ models: string[] }>(
      "/api/admin/custom-providers/fetch-models",
      {
        method: "POST",
        body: JSON.stringify(payload),
      },
    );
    return res.models || [];
  },

  fetchCustomProviderModels: async (
    id: string,
    save = false,
  ): Promise<{ models: string[]; custom_provider: CustomProvider }> => {
    return requestJson(
      `/api/admin/custom-providers/${encodeURIComponent(id)}/fetch-models`,
      {
        method: "POST",
        body: JSON.stringify({ save }),
      },
    );
  },

  fetchProviderModels: async (
    id: string,
  ): Promise<{ status: string; provider: string; name: string; count: number; models: unknown[] }> => {
    return requestJson(
      `/api/admin/providers/${encodeURIComponent(id)}/fetch-models`,
      {
        method: "POST",
      },
    );
  },

  getFullSettings: async (): Promise<SettingsFullResponse> => {
    return requestJson<SettingsFullResponse>("/api/admin/settings");
  },

  updateFullSettings: async (
    payload: UpdateSettingsExtendedPayload,
  ): Promise<SettingsFullResponse> => {
    return requestJson<SettingsFullResponse>("/api/admin/settings", {
      method: "PUT",
      body: JSON.stringify(payload),
    });
  },

  checkUpdate: async (): Promise<UpdateCheckResponse> => {
    return requestJson<UpdateCheckResponse>("/api/admin/update/check");
  },

  applyUpdate: async (): Promise<UpdateApplyResponse> => {
    return requestJson<UpdateApplyResponse>("/api/admin/update/apply", {
      method: "POST",
    });
  },

  getCacheStats: async (): Promise<ResponseCacheStats> => {
    return requestJson<ResponseCacheStats>("/api/admin/cache/stats");
  },

  purgeCache: async (): Promise<{ ok: boolean; purged_entries: number; message: string }> => {
    return requestJson<{ ok: boolean; purged_entries: number; message: string }>("/api/admin/cache/purge", {
      method: "POST",
    });
  },

  pruneLogs: async (): Promise<{ ok: boolean; deleted_logs: number; remaining_logs: number; message: string }> => {
    return requestJson<{ ok: boolean; deleted_logs: number; remaining_logs: number; message: string }>("/api/admin/maintenance/prune-logs", {
      method: "POST",
    });
  },

  exportBackup: async (includeSecrets = true): Promise<Record<string, unknown>> => {
    return requestJson<Record<string, unknown>>(
      `/api/admin/backup/export?include_secrets=${includeSecrets ? "true" : "false"}`,
    );
  },

  importBackup: async (
    backup: Record<string, unknown>,
    replace = false,
  ): Promise<BackupImportResponse> => {
    return requestJson<BackupImportResponse>(
      `/api/admin/backup/import?replace=${replace ? "true" : "false"}`,
      {
        method: "POST",
        body: JSON.stringify({ backup, replace }),
      },
    );
  },

  resetAllCooldownsMaintenance: async (): Promise<ResetCooldownsResponse> => {
    return requestJson<ResetCooldownsResponse>("/api/admin/maintenance/reset-cooldowns", {
      method: "POST",
    });
  },

  factoryReset: async (): Promise<FactoryResetResponse> => {
    return requestJson<FactoryResetResponse>("/api/admin/maintenance/factory-reset", {
      method: "POST",
      body: JSON.stringify({ confirm: "RESET" }),
    });
  },
};

export interface PlaygroundChatResult {
  content: string;
  reasoning: string;
  proxyUsed: string | null;
  egressIp: string | null;
  resolvedModel: string | null;
  comboUsed: string | null;
  ttftMs: number | null;
  latencyMs: number;
  completionTokens: number;
  promptTokens: number;
  cachedTokens: number;
  totalTokens: number;
  tokensPerSec: number | null;
  statusCode: number;
  responseHeaders: Record<string, string>;
  requestHeaders: Record<string, string>;
  requestBody: Record<string, unknown>;
}

export interface StreamProgress {
  content: string;
  reasoning: string;
  proxyUsed: string | null;
  egressIp: string | null;
  resolvedModel: string | null;
  comboUsed: string | null;
  ttftMs: number | null;
  elapsedMs: number;
  liveTps: number | null;
  approxTokens: number;
}

function collectSafeHeaders(headers: Headers): Record<string, string> {
  const out: Record<string, string> = {};
  headers.forEach((value, key) => {
    const lk = key.toLowerCase();
    if (
      lk.startsWith("x-tesie-") ||
      lk.startsWith("x-tesroute-") ||
      lk === "content-type" ||
      lk === "x-request-id" ||
      lk === "retry-after" ||
      lk === "date"
    ) {
      out[lk] = value;
    }
  });
  return out;
}

function maskOutgoingHeaders(headers: Record<string, string>): Record<string, string> {
  const masked: Record<string, string> = {};
  for (const [k, v] of Object.entries(headers)) {
    const lk = k.toLowerCase();
    if (lk === "authorization" || lk === "x-api-key" || lk === "api-key") {
      masked[k] = v.length > 14 ? `${v.slice(0, 12)}…` : "***";
    } else {
      masked[k] = v;
    }
  }
  return masked;
}

export async function runPlaygroundChat(opts: {
  model: string;
  messages: Array<{ role: "system" | "user" | "assistant"; content: string }>;
  stream: boolean;
  apiKey?: string;
  sessionId?: string;
  temperature?: number | null;
  maxTokens?: number | null;
  reasoningEffort?: string | null;
  extraHeaders?: Record<string, string>;
  extraPayload?: Record<string, unknown>;
  signal?: AbortSignal;
  onProgress?: (p: StreamProgress) => void;
}): Promise<PlaygroundChatResult> {
  const startedAt = performance.now();
  const headers: Record<string, string> = {
    "Content-Type": "application/json",
  };
  if (opts.sessionId?.trim()) {
    headers["x-session-id"] = opts.sessionId.trim();
  }
  if (opts.extraHeaders) {
    for (const [k, v] of Object.entries(opts.extraHeaders)) {
      if (k.trim() && v !== undefined && v !== null) {
        headers[k.trim()] = String(v);
      }
    }
  }
  if (opts.apiKey?.trim()) {
    headers.Authorization = `Bearer ${opts.apiKey.trim()}`;
  }

  const requestBody: Record<string, unknown> = {
    model: opts.model,
    stream: opts.stream,
    messages: opts.messages,
  };
  if (typeof opts.temperature === "number" && Number.isFinite(opts.temperature)) {
    requestBody.temperature = opts.temperature;
  }
  if (typeof opts.maxTokens === "number" && Number.isFinite(opts.maxTokens) && opts.maxTokens > 0) {
    requestBody.max_tokens = Math.round(opts.maxTokens);
  }
  if (opts.reasoningEffort && opts.reasoningEffort !== "auto") {
    requestBody.reasoning_effort = opts.reasoningEffort;
  }
  if (opts.extraPayload) {
    Object.assign(requestBody, opts.extraPayload);
  }

  const maskedRequestHeaders = maskOutgoingHeaders(headers);

  const resp = await fetch("/v1/chat/completions", {
    method: "POST",
    headers,
    signal: opts.signal,
    body: JSON.stringify(requestBody),
  });

  const responseHeaders = collectSafeHeaders(resp.headers);
  const proxyUsed =
    resp.headers.get("x-tesie-proxy") ?? resp.headers.get("x-tesroute-proxy");
  const egressIp =
    resp.headers.get("x-tesie-egress-ip") ?? resp.headers.get("x-tesroute-egress-ip");
  const resolvedModel =
    resp.headers.get("x-tesie-model") ?? resp.headers.get("x-tesroute-model");
  const comboUsed =
    resp.headers.get("x-tesie-combo") ?? resp.headers.get("x-tesroute-combo");

  if (!resp.ok) {
    const raw = await resp.text();
    let msg = raw;
    try {
      const j = JSON.parse(raw) as { error?: { message?: string } | string };
      if (typeof j.error === "string") msg = j.error;
      else if (j.error?.message) msg = j.error.message;
    } catch {
      // keep raw
    }
    throw new ApiError(resp.status, msg || `HTTP ${resp.status}`, raw, responseHeaders);
  }

  if (!opts.stream || !resp.body) {
    const data = (await resp.json()) as {
      choices?: Array<{ message?: { content?: string; reasoning_content?: string; reasoning?: string } }>;
      usage?: {
        prompt_tokens?: number;
        completion_tokens?: number;
        total_tokens?: number;
        prompt_tokens_details?: { cached_tokens?: number };
      };
    };
    const latencyMs = Math.max(1, Math.round(performance.now() - startedAt));
    const content = data.choices?.[0]?.message?.content || "";
    const reasoning =
      data.choices?.[0]?.message?.reasoning_content ||
      data.choices?.[0]?.message?.reasoning ||
      "";
    const promptTokens = data.usage?.prompt_tokens ?? 0;
    const cachedTokens = data.usage?.prompt_tokens_details?.cached_tokens ?? 0;
    const rawComp = data.usage?.completion_tokens ?? 0;
    const estComp =
      rawComp > 0 ? rawComp : Math.max(1, Math.ceil((content.length + reasoning.length) / 4));
    const totalTokens = data.usage?.total_tokens || promptTokens + estComp;
    const tps = Number(((estComp / Math.max(50, latencyMs)) * 1000).toFixed(2));
    return {
      content,
      reasoning,
      proxyUsed,
      egressIp,
      resolvedModel,
      comboUsed,
      ttftMs: latencyMs,
      latencyMs,
      completionTokens: estComp,
      promptTokens,
      cachedTokens,
      totalTokens,
      tokensPerSec: tps,
      statusCode: resp.status,
      responseHeaders,
      requestHeaders: maskedRequestHeaders,
      requestBody,
    };
  }

  const reader = resp.body.getReader();
  const decoder = new TextDecoder();
  let buffer = "";
  let content = "";
  let reasoning = "";
  let firstChunkAt: number | null = null;
  let promptTokens = 0;
  let cachedTokens = 0;
  let completionTokens = 0;
  let totalTokens = 0;
  let totalDeltaChars = 0;

  const consumeBlock = (rawBlock: string) => {
    const dataLines = rawBlock
      .split(/\r?\n/)
      .filter((l) => l.startsWith("data:"))
      .map((l) => l.slice(5).trimStart());
    if (dataLines.length === 0) return;
    const payloadStr = dataLines.join("\n").trim();
    if (!payloadStr || payloadStr === "[DONE]") return;

    let parsed: Record<string, unknown>;
    try {
      parsed = JSON.parse(payloadStr) as Record<string, unknown>;
    } catch {
      return;
    }

    const usage = parsed.usage as
      | {
          prompt_tokens?: number;
          completion_tokens?: number;
          total_tokens?: number;
          prompt_tokens_details?: { cached_tokens?: number };
        }
      | undefined;
    if (usage) {
      if (typeof usage.prompt_tokens === "number") promptTokens = usage.prompt_tokens;
      if (typeof usage.prompt_tokens_details?.cached_tokens === "number") {
        cachedTokens = usage.prompt_tokens_details.cached_tokens;
      }
      if (typeof usage.completion_tokens === "number") completionTokens = usage.completion_tokens;
      if (typeof usage.total_tokens === "number") totalTokens = usage.total_tokens;
    }

    const choices = parsed.choices as
      | Array<{ delta?: { content?: string; reasoning_content?: string; reasoning?: string } }>
      | undefined;
    const delta = choices?.[0]?.delta;
    if (delta) {
      if (typeof delta.content === "string" && delta.content.length > 0) {
        if (firstChunkAt === null) firstChunkAt = performance.now();
        content += delta.content;
        totalDeltaChars += delta.content.length;
      }
      const r = delta.reasoning_content || delta.reasoning;
      if (typeof r === "string" && r.length > 0) {
        if (firstChunkAt === null) firstChunkAt = performance.now();
        reasoning += r;
        totalDeltaChars += r.length;
      }
    }

    const nowPerf = performance.now();
    const approxTokens =
      completionTokens > 0 ? completionTokens : Math.max(0, Math.ceil(totalDeltaChars / 4));
    const ttftMs = firstChunkAt !== null ? Math.max(1, Math.round(firstChunkAt - startedAt)) : null;
    const elapsedMs = Math.max(1, Math.round(nowPerf - startedAt));
    const decodeMs = firstChunkAt !== null ? Math.max(50, nowPerf - firstChunkAt) : elapsedMs;
    const liveTps =
      approxTokens > 0 ? Number(((approxTokens / decodeMs) * 1000).toFixed(1)) : null;

    opts.onProgress?.({
      content,
      reasoning,
      proxyUsed,
      egressIp,
      resolvedModel,
      comboUsed,
      ttftMs,
      elapsedMs,
      liveTps,
      approxTokens,
    });
  };

  while (true) {
    const { done, value } = await reader.read();
    if (done) break;
    buffer += decoder.decode(value, { stream: true });

    let sepIdx: number;
    while ((sepIdx = buffer.indexOf("\n\n")) !== -1) {
      const rawBlock = buffer.slice(0, sepIdx);
      buffer = buffer.slice(sepIdx + 2);
      consumeBlock(rawBlock);
    }
  }
  if (buffer.trim()) {
    consumeBlock(buffer);
  }

  const endAt = performance.now();
  const latencyMs = Math.max(1, Math.round(endAt - startedAt));
  const ttftMs = firstChunkAt !== null ? Math.max(1, Math.round(firstChunkAt - startedAt)) : null;
  const finalComp =
    completionTokens > 0
      ? completionTokens
      : totalDeltaChars > 0
        ? Math.max(1, Math.ceil(totalDeltaChars / 4))
        : 0;
  const finalTotal = Math.max(totalTokens, promptTokens + finalComp);
  const decodeMs =
    firstChunkAt !== null && endAt - firstChunkAt >= 100
      ? endAt - firstChunkAt
      : Math.max(50, latencyMs);
  const tokensPerSec =
    finalComp > 0 ? Number(((finalComp / decodeMs) * 1000).toFixed(2)) : null;

  return {
    content,
    reasoning,
    proxyUsed,
    egressIp,
    resolvedModel,
    comboUsed,
    ttftMs,
    latencyMs,
    completionTokens: finalComp,
    promptTokens,
    cachedTokens,
    totalTokens: finalTotal,
    tokensPerSec,
    statusCode: resp.status,
    responseHeaders,
    requestHeaders: maskedRequestHeaders,
    requestBody,
  };
}

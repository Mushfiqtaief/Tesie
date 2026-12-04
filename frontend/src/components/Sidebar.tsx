import { useCallback, useEffect, useState } from "react";
import type { ComponentType, FocusEvent, MouseEvent } from "react";
import {
  Briefcase24Filled,
  Briefcase24Regular,
  Code24Filled,
  Code24Regular,
  Connected24Filled,
  Connected24Regular,
  Cut24Filled,
  Cut24Regular,
  DocumentText24Filled,
  DocumentText24Regular,
  Gauge24Filled,
  Gauge24Regular,
  Globe24Filled,
  Globe24Regular,
  Grid24Filled,
  Grid24Regular,
  Key24Filled,
  Key24Regular,
  Layer24Filled,
  Layer24Regular,
  PanelLeftText24Regular,
  Settings24Filled,
  Settings24Regular,
  Sparkle24Filled,
  Sparkle24Regular,
} from "@fluentui/react-icons";
import { X } from "lucide-react";
import { TesieLogo } from "./TesieLogo";

export type RoutePath =
  | "/"
  | "/logs"
  | "/providers"
  | "/combos"
  | "/token-saver"
  | "/bridge"
  | "/quotas"
  | "/proxies"
  | "/cli-tools"
  | "/endpoint"
  | "/playground"
  | "/settings";

type FluentIconComponent = ComponentType<{
  className?: string;
  "aria-hidden"?: boolean | "true" | "false";
}>;

export interface NavItem {
  path: RoutePath;
  label: string;
  subtitle: string;
  icon: FluentIconComponent;
  activeIcon: FluentIconComponent;
}

export interface NavGroup {
  label: string;
  items: NavItem[];
}

export const NAV_GROUPS: NavGroup[] = [
  {
    label: "Analytics",
    items: [
      {
        path: "/",
        label: "Dashboard",
        subtitle: "Traffic, tokens, latency & live routing",
        icon: Grid24Regular,
        activeIcon: Grid24Filled,
      },
      {
        path: "/logs",
        label: "Live Logs",
        subtitle: "Routed requests & failover inspector",
        icon: DocumentText24Regular,
        activeIcon: DocumentText24Filled,
      },
    ],
  },
  {
    label: "Routing & Quotas",
    items: [
      {
        path: "/providers",
        label: "Providers",
        subtitle: "Accounts, proxy selection & model catalogs",
        icon: Layer24Regular,
        activeIcon: Layer24Filled,
      },
      {
        path: "/combos",
        label: "Combos",
        subtitle: "Virtual fallback & round-robin model chains",
        icon: Connected24Regular,
        activeIcon: Connected24Filled,
      },
      {
        path: "/token-saver",
        label: "Token Saver",
        subtitle: "RTK tool-output compression & terse response modes",
        icon: Cut24Regular,
        activeIcon: Cut24Filled,
      },
      {
        path: "/bridge",
        label: "Multimodal Bridge",
        subtitle: "Vision & audio adapters for text-only models",
        icon: Sparkle24Regular,
        activeIcon: Sparkle24Filled,
      },
      {
        path: "/quotas",
        label: "Quota Tracker",
        subtitle: "Live per-IP & per-account capacity",
        icon: Gauge24Regular,
        activeIcon: Gauge24Filled,
      },
      {
        path: "/proxies",
        label: "Proxy Pool",
        subtitle: "Global TesieCore nodes & health checks",
        icon: Globe24Regular,
        activeIcon: Globe24Filled,
      },
    ],
  },
  {
    label: "Clients & Gateway",
    items: [
      {
        path: "/cli-tools",
        label: "CLI Tools",
        subtitle: "Auto-configure OpenCode, Claude & Codex",
        icon: Briefcase24Regular,
        activeIcon: Briefcase24Filled,
      },
      {
        path: "/endpoint",
        label: "API Endpoint",
        subtitle: "Local endpoints, API keys & SDK snippets",
        icon: Key24Regular,
        activeIcon: Key24Filled,
      },
      {
        path: "/playground",
        label: "Playground",
        subtitle: "Live SSE chat & latency bench",
        icon: Code24Regular,
        activeIcon: Code24Filled,
      },
      {
        path: "/settings",
        label: "Settings",
        subtitle: "Backup export/import, System Tray & gateway security",
        icon: Settings24Regular,
        activeIcon: Settings24Filled,
      },
    ],
  },
];

interface FloatingTooltip {
  label: string;
  top: number;
  left: number;
}

export interface SidebarProps {
  route: RoutePath;
  collapsed: boolean;
  onToggleCollapse: () => void;
  mobileOpen: boolean;
  onCloseMobile: () => void;
  onNavigate: (path: RoutePath) => void;
  onPrefetch: (path: RoutePath) => void;
  providersCount: number;
  combosCount: number;
  coreOnline: boolean;
  loading: boolean;
  healthyProxiesCount: number;
  timeoutProxiesCount: number;
  totalExternalProxies: number;
  avgProxyLatencyMs: number | null;
  proxyTestIntervalSec: number;
}

function SidebarContent({
  route,
  collapsed,
  isMobile,
  onToggleCollapse,
  onCloseMobile,
  onNavigate,
  onPrefetch,
  providersCount,
  combosCount,
  coreOnline,
  loading,
  healthyProxiesCount,
  timeoutProxiesCount,
  totalExternalProxies,
  avgProxyLatencyMs,
  proxyTestIntervalSec,
}: Omit<SidebarProps, "mobileOpen"> & { isMobile: boolean }) {
  const isCollapsed = !isMobile && collapsed;
  const [tooltip, setTooltip] = useState<FloatingTooltip | null>(null);

  const clearTooltip = useCallback(() => setTooltip(null), []);

  const showTooltipFor = useCallback(
    (label: string, el: HTMLElement) => {
      if (!isCollapsed) return;
      const rect = el.getBoundingClientRect();
      setTooltip({
        label,
        top: rect.top + rect.height / 2,
        left: rect.right + 10,
      });
    },
    [isCollapsed],
  );

  useEffect(() => {
    if (!isCollapsed) {
      setTooltip(null);
      return;
    }
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setTooltip(null);
      }
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [isCollapsed]);

  const poolSummaryTooltip = coreOnline
    ? `Proxy Pool · Online (${healthyProxiesCount}/${totalExternalProxies} healthy)`
    : "Proxy Pool · Offline";

  return (
    <div
      onScroll={clearTooltip}
      className="flex h-full flex-col justify-between overflow-x-hidden overflow-y-auto px-2.5 py-3"
    >
      <div>
        {/* Top Row: Collapse Toggle / Brand */}
        <div className="mb-3 flex h-10 items-center justify-between gap-1">
          {isMobile ? (
            <>
              <button
                type="button"
                onClick={() => onNavigate("/")}
                className="flex min-w-0 items-center gap-2.5 rounded-[10px] px-2 py-1.5 text-left transition-colors hover:bg-[var(--sidebar-hover)]"
              >
                <TesieLogo size={24} />
                <span className="truncate font-[family-name:var(--font-display)] text-[15px] font-semibold tracking-tight text-[var(--text-primary)]">
                  Tesie
                </span>
              </button>
              <button
                type="button"
                onClick={onCloseMobile}
                className="flex h-9 w-9 shrink-0 items-center justify-center rounded-[10px] text-[var(--text-muted)] transition-colors hover:bg-[var(--sidebar-hover)] hover:text-[var(--text-primary)] active:scale-[0.97]"
                aria-label="Close navigation"
              >
                <X className="h-4 w-4" aria-hidden="true" />
              </button>
            </>
          ) : (
            <div className="flex min-w-0 flex-1 items-center gap-1.5">
              <button
                type="button"
                onClick={() => {
                  clearTooltip();
                  onToggleCollapse();
                }}
                onMouseEnter={(e: MouseEvent<HTMLButtonElement>) =>
                  showTooltipFor("Expand sidebar (Ctrl+B)", e.currentTarget)
                }
                onMouseLeave={clearTooltip}
                onFocus={(e: FocusEvent<HTMLButtonElement>) =>
                  showTooltipFor("Expand sidebar (Ctrl+B)", e.currentTarget)
                }
                onBlur={clearTooltip}
                aria-expanded={!isCollapsed}
                aria-label={isCollapsed ? "Expand sidebar" : "Collapse sidebar"}
                title={isCollapsed ? undefined : "Collapse sidebar (Ctrl+B)"}
                className="flex h-11 w-12 shrink-0 items-center justify-center rounded-[10px] text-[var(--text-secondary)] transition-colors hover:bg-[var(--sidebar-hover)] hover:text-[var(--text-primary)] active:scale-[0.97] motion-reduce:transition-none"
              >
                <PanelLeftText24Regular className="h-[22px] w-[22px]" aria-hidden="true" />
              </button>

              {!isCollapsed && (
                <button
                  type="button"
                  onClick={() => onNavigate("/")}
                  className="flex min-w-0 flex-1 items-center gap-2 rounded-[10px] px-2 py-1.5 text-left transition-colors hover:bg-[var(--sidebar-hover)]"
                >
                  <TesieLogo size={24} />
                  <span className="truncate font-[family-name:var(--font-display)] text-base font-semibold tracking-tight text-[var(--text-primary)]">
                    Tesie
                  </span>
                </button>
              )}
            </div>
          )}
        </div>

        {/* Grouped Navigation */}
        <nav aria-label="Primary navigation" className="space-y-0.5">
          {NAV_GROUPS.map((group, groupIndex) => (
            <div key={group.label}>
              {groupIndex > 0 && (
                <div
                  role="separator"
                  className="mx-2.5 my-2 h-px bg-[var(--border-subtle)]/70"
                />
              )}
              <div className="space-y-0.5">
                {group.items.map((item) => {
                  const active = route === item.path;
                  const Icon = active ? item.activeIcon : item.icon;
                  const badgeCount =
                    item.path === "/combos"
                      ? combosCount
                      : item.path === "/providers"
                        ? providersCount
                        : 0;

                  return (
                    <button
                      key={item.path}
                      type="button"
                      onClick={() => {
                        clearTooltip();
                        onNavigate(item.path);
                      }}
                      onMouseEnter={(e: MouseEvent<HTMLButtonElement>) => {
                        onPrefetch(item.path);
                        showTooltipFor(item.label, e.currentTarget);
                      }}
                      onMouseLeave={clearTooltip}
                      onFocus={(e: FocusEvent<HTMLButtonElement>) => {
                        onPrefetch(item.path);
                        showTooltipFor(item.label, e.currentTarget);
                      }}
                      onBlur={clearTooltip}
                      aria-current={active ? "page" : undefined}
                      aria-label={isCollapsed ? item.label : undefined}
                      className={`relative flex h-11 w-full items-center rounded-[10px] text-left text-[14.5px] transition-colors active:scale-[0.98] motion-reduce:transition-none ${
                        active
                          ? "bg-[var(--sidebar-active)] font-semibold text-[var(--text-primary)]"
                          : "font-medium text-[var(--text-secondary)] hover:bg-[var(--sidebar-hover)] hover:text-[var(--text-primary)]"
                      }`}
                    >
                      <span
                        aria-hidden="true"
                        className={`sidebar-active-pill pointer-events-none absolute left-[3px] top-1/2 h-[20px] w-[3px] -translate-y-1/2 rounded-full bg-[var(--sidebar-indicator)] transition-all duration-150 motion-reduce:transition-none ${
                          active ? "scale-y-100 opacity-100" : "scale-y-0 opacity-0"
                        }`}
                      />

                      <span className="flex h-11 w-12 shrink-0 items-center justify-center">
                        <Icon
                          className={`h-[22px] w-[22px] ${
                            active ? "text-[var(--text-primary)]" : ""
                          }`}
                          aria-hidden="true"
                        />
                      </span>

                      {!isCollapsed && (
                        <>
                          <span className="min-w-0 flex-1 truncate pr-2">
                            {item.label}
                          </span>
                          {badgeCount > 0 && (
                            <span className="mr-2 rounded-md bg-[var(--bg-elevated)]/80 px-1.5 py-0.5 font-mono text-[11px] tabular-nums text-[var(--text-muted)]">
                              {badgeCount}
                            </span>
                          )}
                        </>
                      )}
                    </button>
                  );
                })}
              </div>
            </div>
          ))}
        </nav>
      </div>

      {/* Bottom TesieCore Live Proxy Pool Status */}
      <div className="mt-3 border-t border-[var(--border-subtle)]/70 pt-3">
        {isCollapsed ? (
          <button
            type="button"
            onClick={() => {
              clearTooltip();
              onNavigate("/proxies");
            }}
            onMouseEnter={(e: MouseEvent<HTMLButtonElement>) =>
              showTooltipFor(poolSummaryTooltip, e.currentTarget)
            }
            onMouseLeave={clearTooltip}
            onFocus={(e: FocusEvent<HTMLButtonElement>) =>
              showTooltipFor(poolSummaryTooltip, e.currentTarget)
            }
            onBlur={clearTooltip}
            aria-label={poolSummaryTooltip}
            className="relative flex h-11 w-12 items-center justify-center rounded-[10px] text-[var(--text-secondary)] transition-colors hover:bg-[var(--sidebar-hover)] hover:text-[var(--text-primary)] active:scale-[0.98] motion-reduce:transition-none"
          >
            <Globe24Regular className="h-[22px] w-[22px]" aria-hidden="true" />
            <span
              aria-hidden="true"
              className={`absolute right-2.5 top-2.5 h-2 w-2 rounded-full ring-2 ring-[var(--bg-sidebar)] ${
                coreOnline ? "bg-[var(--success)]" : "bg-[var(--danger)]"
              }`}
            />
          </button>
        ) : (
          <button
            type="button"
            onClick={() => onNavigate("/proxies")}
            title="View and manage global TesieCore proxy pool"
            className="w-full space-y-2 rounded-[10px] bg-[var(--sidebar-hover)] px-3 py-2.5 text-left transition-colors hover:bg-[var(--sidebar-active)] active:scale-[0.99] motion-reduce:transition-none"
          >
            <div className="flex items-center justify-between gap-2">
              <span className="flex items-center gap-2 text-xs font-semibold text-[var(--text-primary)]">
                <span
                  aria-hidden="true"
                  className={`h-2 w-2 shrink-0 rounded-full ${
                    coreOnline ? "bg-[var(--success)]" : "bg-[var(--danger)]"
                  }`}
                />
                Proxy Pool
              </span>
              <span className="font-mono text-[11px] text-[var(--text-muted)] tabular-nums">
                {coreOnline ? "Online" : "Offline"}
              </span>
            </div>

            <div className="flex items-center justify-between gap-2 font-mono text-[11.5px] tabular-nums">
              <span className="text-[var(--success)]">
                {loading && totalExternalProxies === 0 ? "—" : `${healthyProxiesCount} ok`}
              </span>
              <span
                className={
                  timeoutProxiesCount > 0
                    ? "text-[var(--danger)]"
                    : "text-[var(--text-muted)]"
                }
              >
                {loading && totalExternalProxies === 0 ? "—" : `${timeoutProxiesCount} err`}
              </span>
              <span className="text-[var(--text-muted)]">
                {avgProxyLatencyMs !== null
                  ? `${avgProxyLatencyMs}ms`
                  : `${proxyTestIntervalSec}s`}
              </span>
            </div>
          </button>
        )}
      </div>

      {/* Unclipped floating tooltip for collapsed rail items */}
      {isCollapsed && tooltip && (
        <div
          role="tooltip"
          style={{ top: tooltip.top, left: tooltip.left }}
          className="pointer-events-none fixed z-50 -translate-y-1/2 whitespace-nowrap rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-1.5 text-xs font-medium text-[var(--text-primary)] shadow-[var(--shadow-float)]"
        >
          {tooltip.label}
        </div>
      )}
    </div>
  );
}

export function Sidebar(props: SidebarProps) {
  const { collapsed, mobileOpen, onCloseMobile } = props;

  return (
    <>
      {/* Desktop Collapsible Rail */}
      <aside
        className={`hidden shrink-0 border-r border-[var(--border-subtle)]/80 bg-[var(--bg-sidebar)] transition-[width] duration-200 ease-[var(--ease-drawer)] motion-reduce:transition-none lg:block ${
          collapsed ? "w-[68px]" : "w-[244px]"
        }`}
      >
        <div className="sticky top-0 h-screen">
          <SidebarContent {...props} isMobile={false} />
        </div>
      </aside>

      {/* Mobile Drawer Sidebar */}
      {mobileOpen && (
        <div className="fixed inset-0 z-40 flex lg:hidden">
          <div
            className="fixed inset-0 bg-black/55 backdrop-blur-[2px]"
            onClick={onCloseMobile}
          />
          <aside className="animate-drawer-in relative z-10 h-full w-72 border-r border-[var(--border-subtle)] bg-[var(--bg-sidebar)]">
            <SidebarContent {...props} isMobile />
          </aside>
        </div>
      )}
    </>
  );
}

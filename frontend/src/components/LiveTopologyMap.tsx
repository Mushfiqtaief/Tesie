import {
  memo,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
  type PointerEvent,
  type ReactNode,
} from "react";
import {
  Activity,
  Blocks,
  Cpu,
  Eye,
  Maximize2,
  Minus,
  Plus,
  Terminal,
} from "lucide-react";
import type {
  ComboRecord,
  ProviderCatalogItem,
  QuotaStrategy,
  TopologyProviderNode,
  TopologyResponse,
} from "../types";
import {
  formatCompactNumber,
  formatTps,
  getProviderLogo,
} from "../utils/format";
import { ProviderIcon } from "./ProviderIcon";
import { TesieLogo } from "./TesieLogo";
import { Card, SegmentedControl, StatusPill } from "./UiPrimitives";

type TopologyViewMode = "3d" | "2d";

type HoveredTopologyItem =
  | { kind: "ingress"; screenX: number; screenY: number }
  | { kind: "core"; screenX: number; screenY: number }
  | { kind: "provider"; id: string; screenX: number; screenY: number };

const TOPOLOGY_MODE_STORAGE_KEY = "tesie_topology_mode";
const DEFAULT_TILT = { x: 46, z: -16 };
const VIEW_MODE_OPTIONS: { value: TopologyViewMode; label: string }[] = [
  { value: "3d", label: "3D" },
  { value: "2d", label: "2D" },
];

function readInitialTopologyMode(): TopologyViewMode {
  try {
    return localStorage.getItem(TOPOLOGY_MODE_STORAGE_KEY) === "2d" ? "2d" : "3d";
  } catch {
    return "3d";
  }
}

function buildBoardTransform(
  width: number,
  height: number,
  panX: number,
  panY: number,
  zoom: number,
  mode: TopologyViewMode,
  tiltX: number,
  tiltZ: number,
): string {
  const cx = width / 2 + panX;
  const cy = height / 2 + panY + (mode === "3d" ? -6 : 0);
  const rx = mode === "3d" ? tiltX : 0;
  const rz = mode === "3d" ? tiltZ : 0;
  return `translate3d(${cx}px, ${cy}px, 0) scale(${zoom}) rotateX(${rx.toFixed(1)}deg) rotateZ(${rz.toFixed(1)}deg)`;
}

function boxPerimeterPort(
  cx: number,
  cy: number,
  halfW: number,
  halfH: number,
  dx: number,
  dy: number,
  reserveLeftEdge = false,
): { x: number; y: number; nx: number; ny: number } {
  const inset = 12;
  const maxXOffset = Math.max(4, halfW - inset);
  const maxYOffset = Math.max(4, halfH - inset);

  // Reserve the Core's left face exclusively for the Client Ingress trace.
  if (reserveLeftEdge && dx < 0) {
    const ny = dy <= 0 ? -1 : 1;
    const rawX = cx + (dx / Math.max(Math.abs(dy), 1)) * halfH;
    return {
      x: Math.round(Math.max(cx - maxXOffset, Math.min(cx + maxXOffset, rawX))),
      y: Math.round(cy + ny * halfH),
      nx: 0,
      ny,
    };
  }

  if (Math.abs(dx) / halfW >= Math.abs(dy) / halfH) {
    const nx = dx >= 0 ? 1 : -1;
    const rawY = cy + (dy / Math.max(Math.abs(dx), 1e-6)) * halfW;
    return {
      x: Math.round(cx + nx * halfW),
      y: Math.round(Math.max(cy - maxYOffset, Math.min(cy + maxYOffset, rawY))),
      nx,
      ny: 0,
    };
  }

  const ny = dy >= 0 ? 1 : -1;
  const rawX = cx + (dx / Math.max(Math.abs(dy), 1e-6)) * halfH;
  return {
    x: Math.round(Math.max(cx - maxXOffset, Math.min(cx + maxXOffset, rawX))),
    y: Math.round(cy + ny * halfH),
    nx: 0,
    ny,
  };
}

function TopologyPrismNode({
  x,
  y,
  width,
  height,
  thickness,
  liftZ,
  is3D,
  borderClass,
  textClass = "",
  ariaLabel,
  onHover,
  onBlurLeave,
  onClick,
  onKeyDown,
  children,
}: {
  x: number;
  y: number;
  width: number;
  height: number;
  thickness: number;
  liftZ: number;
  is3D: boolean;
  borderClass: string;
  textClass?: string;
  ariaLabel: string;
  onHover: (el: HTMLDivElement) => void;
  onBlurLeave: () => void;
  onClick?: () => void;
  onKeyDown?: (e: KeyboardEvent<HTMLDivElement>) => void;
  children: ReactNode;
}) {
  const sliceCount = Math.max(4, Math.round(thickness / 1.5));
  const slices = useMemo(
    () => Array.from({ length: sliceCount }, (_, i) => i),
    [sliceCount],
  );
  const bodyLift = is3D ? 2 + liftZ : 0;
  const capZ = is3D ? thickness : 2;
  const hovered = liftZ >= 8;

  return (
    <div
      data-node-clickable="true"
      role="button"
      tabIndex={0}
      aria-label={ariaLabel}
      onClick={onClick}
      onMouseEnter={(e) => onHover(e.currentTarget)}
      onMouseLeave={onBlurLeave}
      onFocus={(e) => onHover(e.currentTarget)}
      onBlur={onBlurLeave}
      onKeyDown={onKeyDown}
      style={{
        left: x - width / 2,
        top: y - height / 2,
        width,
        height,
      }}
      className="topology-prism pointer-events-auto absolute z-10 cursor-pointer focus:outline-none group"
    >
      {/* Floor contact shadow */}
      <div
        aria-hidden="true"
        className="pointer-events-none absolute inset-0 rounded-2xl bg-black/25 blur-[5px] transition-opacity duration-200 dark:bg-black/50"
        style={{
          transform: `translate3d(${hovered ? 6 : 4}px, ${hovered ? 9 : 6}px, 1px)`,
          opacity: is3D ? (hovered ? 0.9 : 0.72) : 0,
        }}
      />

      {/* Rounded 3D extruded keycap body (single composite lift layer) */}
      <div
        className="topology-prism-body relative h-full w-full"
        style={{ transform: `translateZ(${bodyLift}px)` }}
      >
        {slices.map((idx) => {
          const sliceZ = is3D ? idx * 1.5 : 0;
          const isLower = idx < Math.floor(sliceCount / 2);
          return (
            <div
              key={idx}
              aria-hidden="true"
              style={{
                transform: `translateZ(${sliceZ}px)`,
                opacity: is3D ? 1 : 0,
              }}
              className={`topology-prism-slice pointer-events-none absolute inset-0 rounded-2xl border ${
                isLower
                  ? "border-[var(--border-strong)]/70 bg-[var(--bg-canvas)]"
                  : "border-[var(--border-strong)]/55 bg-[var(--bg-elevated)]"
              }`}
            />
          );
        })}

        {/* Elevated interactive rounded top cap */}
        <div
          style={{ transform: `translateZ(${capZ}px)` }}
          className={`topology-prism-top relative flex h-full w-full items-center justify-center rounded-2xl border-2 bg-[var(--bg-surface)] shadow-sm group-focus-visible:ring-2 group-focus-visible:ring-[var(--accent)] ${borderClass} ${textClass}`}
        >
          {children}
        </div>
      </div>
    </div>
  );
}

function strategyDisplayLabel(strategy?: string): string {
  switch ((strategy || "").toLowerCase()) {
    case "round-robin":
    case "round_robin":
      return "Round Robin";
    case "random":
      return "Random";
    case "fallback":
    case "sticky":
      return "Fallback";
    default:
      return strategy ? strategy : "Auto";
  }
}

function quotaStrategyDisplay(qs: string): { modeLabel: string; unitLabel: string } {
  if (qs === "ip_pool" || qs === "per_ip") {
    return { modeLabel: "Per-IP", unitLabel: "ready IPs" };
  }
  if (qs === "api_key" || qs === "per_key") {
    return { modeLabel: "Per-Key", unitLabel: "ready keys" };
  }
  return { modeLabel: "Per-Acct", unitLabel: "ready acct" };
}

export const LiveTopologyMap = memo(function LiveTopologyMap({
  topology,
  providersCatalog,
  onSelectProvider,
}: {
  topology: TopologyResponse | null;
  providersCatalog?: ProviderCatalogItem[];
  onSelectProvider: (providerId: string) => void;
}) {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const canvasLayerRef = useRef<HTMLDivElement | null>(null);
  const [containerSize, setContainerSize] = useState({ width: 820, height: 390 });
  const [hoveredItem, setHoveredItem] = useState<HoveredTopologyItem | null>(null);

  // Interactive pan, zoom & CSS 3D orbit state for Flow Topology canvas
  const [viewMode, setViewMode] = useState<TopologyViewMode>(() => readInitialTopologyMode());
  const is3D = viewMode === "3d";
  const [zoom, setZoom] = useState(1);
  const [pan, setPan] = useState({ x: 0, y: 0 });
  const livePanRef = useRef({ x: 0, y: 0 });
  const [tilt, setTilt] = useState(DEFAULT_TILT);
  const liveTiltRef = useRef(DEFAULT_TILT);
  const [dragging, setDragging] = useState(false);
  const dragModeRef = useRef<"orbit" | "pan">("orbit");
  const dragMovedRef = useRef(false);
  const dragOriginRef = useRef({ x: 0, y: 0 });
  const dragStartPanRef = useRef({ x: 0, y: 0 });
  const dragStartTiltRef = useRef(DEFAULT_TILT);

  const handleChangeViewMode = useCallback((next: TopologyViewMode) => {
    setViewMode(next);
    setHoveredItem(null);
    try {
      localStorage.setItem(TOPOLOGY_MODE_STORAGE_KEY, next);
    } catch {
      // ignore
    }
  }, []);

  const providers: TopologyProviderNode[] = useMemo(() => {
    const topoList = topology?.providers ?? [];
    const byId = new Map<string, TopologyProviderNode>();
    for (const p of topoList) {
      byId.set(p.id.toLowerCase(), p);
    }

    // Merge any provider from catalog not yet in topology response so newly
    // added providers appear dynamically without manual topology updates.
    for (const cat of providersCatalog ?? []) {
      const key = cat.id.toLowerCase();
      if (!byId.has(key)) {
        const qt: QuotaStrategy =
          cat.quota_tracking === "per_ip"
            ? "ip_pool"
            : cat.quota_tracking === "per_account" || cat.quota_tracking === "per_acct"
              ? "account"
              : "api_key";
        byId.set(key, {
          id: cat.id,
          name: cat.name,
          color: cat.color,
          logo: cat.favicon_url || cat.logo || undefined,
          proxy_mode: cat.config.proxy_mode,
          enabled: Boolean(cat.config.enabled),
          quota_strategy: qt,
          selection_strategy:
            cat.config.routing_strategy ?? cat.routing_strategy ?? cat.selection_strategy,
          active_units: cat.active_units ?? 0,
          cooling_units: cat.cooling_units ?? 0,
          total_requests: 0,
          total_tokens: 0,
          avg_tokens_per_sec: 0,
        });
      }
    }

    // Show ONLY enabled / active providers on the Live Routing Topology graph.
    return Array.from(byId.values()).filter((p) => p.enabled);
  }, [topology?.providers, providersCatalog]);
  const activeRequests = topology?.active_requests ?? [];
  const combos: ComboRecord[] = (topology?.combos ?? []).filter((c) => c.enabled);

  const activeProviderIds = useMemo(() => {
    const s = new Set<string>();
    for (const r of activeRequests) {
      s.add(r.provider_id.toLowerCase().trim());
    }
    return s;
  }, [activeRequests]);

  const lastProvider = (topology?.last_provider || "").toLowerCase().trim();
  const errorProvider = (topology?.error_provider || "").toLowerCase().trim();
  const activeCount = activeRequests.length;
  const activeCombo = combos[0] ?? null;

  // Centered orbital routing geometry: compact fan for 1-3, wide elliptical orbit for 4+
  const flowLayout = useMemo(() => {
    const count = providers.length;
    let rawIngressX = -195;
    let rawCoreX = 0;
    const rawPositions: Array<{ x: number; y: number }> = [];

    if (count === 1) {
      rawPositions.push({ x: 195, y: 0 });
    } else if (count === 2) {
      rawPositions.push({ x: 195, y: -62 }, { x: 195, y: 62 });
    } else if (count === 3) {
      const rx = 198;
      const ry = 148;
      for (const deg of [-36, 0, 36]) {
        const rad = (deg * Math.PI) / 180;
        rawPositions.push({
          x: Math.round(rawCoreX + rx * Math.cos(rad)),
          y: Math.round(ry * Math.sin(rad)),
        });
      }
    } else if (count >= 4 && count <= 8) {
      rawCoreX = count <= 5 ? -24 : count === 6 ? -28 : -32;
      rawIngressX = count <= 5 ? -228 : count === 6 ? -236 : -246;
      const rx = count <= 5 ? 225 : count === 6 ? 232 : 248;
      const ry = count <= 5 ? 134 : count === 6 ? 136 : 148;
      const maxDeg =
        count === 4 ? 105 : count === 5 ? 114 : count === 6 ? 122 : count === 7 ? 126 : 130;

      for (let idx = 0; idx < count; idx += 1) {
        const t = idx / (count - 1);
        const deg = -maxDeg + t * (maxDeg * 2);
        const rad = (deg * Math.PI) / 180;
        rawPositions.push({
          x: Math.round(rawCoreX + rx * Math.cos(rad)),
          y: Math.round(ry * Math.sin(rad)),
        });
      }
    } else if (count >= 9) {
      rawCoreX = -36;
      rawIngressX = -256;
      let outerCount = Math.ceil((count + 1) / 2);
      let innerCount = count - outerCount;
      if (outerCount % 2 === 1 && innerCount % 2 === 1) {
        outerCount += 1;
        innerCount -= 1;
      }

      const outerMaxDeg = 132;
      const outerStep = (outerMaxDeg * 2) / Math.max(1, outerCount - 1);
      const innerMaxDeg = Math.max(0, outerMaxDeg - outerStep / 2);

      for (let i = 0; i < innerCount; i += 1) {
        const deg =
          innerCount === 1
            ? 0
            : -innerMaxDeg + (i / (innerCount - 1)) * (innerMaxDeg * 2);
        const rad = (deg * Math.PI) / 180;
        rawPositions.push({
          x: Math.round(rawCoreX + 232 * Math.cos(rad)),
          y: Math.round(140 * Math.sin(rad)),
        });
      }

      for (let i = 0; i < outerCount; i += 1) {
        const deg =
          outerCount === 1 ? 0 : -outerMaxDeg + (i / (outerCount - 1)) * (outerMaxDeg * 2);
        const rad = (deg * Math.PI) / 180;
        rawPositions.push({
          x: Math.round(rawCoreX + 344 * Math.cos(rad)),
          y: Math.round(216 * Math.sin(rad)),
        });
      }
    }

    let minX = Math.min(rawIngressX - 29, rawCoreX - 35);
    let maxX = Math.max(rawIngressX + 29, rawCoreX + 35);
    let minY = -35;
    let maxY = 35;

    for (const pos of rawPositions) {
      minX = Math.min(minX, pos.x - 31);
      maxX = Math.max(maxX, pos.x + 31);
      minY = Math.min(minY, pos.y - 31);
      maxY = Math.max(maxY, pos.y + 31);
    }

    const shiftX = Math.round((minX + maxX) / 2);
    const shiftY = Math.round((minY + maxY) / 2);
    const ingressX = rawIngressX - shiftX;
    const coreX = rawCoreX - shiftX;

    const providerNodes = providers.map((p, idx) => {
      const pos = rawPositions[idx] ?? { x: rawCoreX + 195, y: 0 };
      const x = pos.x - shiftX;
      const y = pos.y - shiftY;
      const pid = p.id.toLowerCase();
      const isActive = activeProviderIds.has(pid);
      const isError = !isActive && errorProvider === pid;
      const isLast = !isActive && !isError && lastProvider === pid;
      const color = p.color || "var(--accent)";

      const dx = x - coreX;
      const dy = y;
      const start = boxPerimeterPort(coreX, 0, 37, 37, dx, dy, true);
      const end = boxPerimeterPort(x, y, 33, 33, -dx, -dy, false);
      const segLen = Math.hypot(end.x - start.x, end.y - start.y);
      const handle = Math.max(34, Math.min(96, segLen * 0.42));
      const c1x = Math.round(start.x + start.nx * handle);
      const c1y = Math.round(start.y + start.ny * handle);
      const c2x = Math.round(end.x + end.nx * handle);
      const c2y = Math.round(end.y + end.ny * handle);
      const path = `M ${start.x} ${start.y} C ${c1x} ${c1y}, ${c2x} ${c2y}, ${end.x} ${end.y}`;

      return {
        ...p,
        x,
        y,
        sx: start.x,
        sy: start.y,
        tx: end.x,
        ty: end.y,
        color,
        isActive,
        isError,
        isLast,
        path,
      };
    });

    const ingressStartX = ingressX + 31;
    const ingressEndX = coreX - 37;
    const ingressPath = `M ${ingressStartX} 0 L ${ingressEndX} 0`;

    return {
      ingressX,
      coreX,
      providerNodes,
      ingressStartX,
      ingressEndX,
      ingressPath,
      logicalW: Math.max(520, Math.ceil(maxX - minX + 96)),
      logicalH: Math.max(250, Math.ceil(maxY - minY + 92)),
    };
  }, [providers, activeProviderIds, lastProvider, errorProvider]);

  const bridgeConnection = useMemo(() => {
    const ev = topology?.bridge_event;
    if (!ev) return null;
    const transcriber = flowLayout.providerNodes.find(
      (n) => n.id.toLowerCase() === ev.transcriber_provider.toLowerCase(),
    );
    const target = flowLayout.providerNodes.find(
      (n) => n.id.toLowerCase() === ev.target_provider.toLowerCase(),
    );
    if (!transcriber || !target || transcriber.id === target.id) return null;

    const p0 = boxPerimeterPort(
      transcriber.x,
      transcriber.y,
      33,
      33,
      transcriber.x - flowLayout.coreX,
      transcriber.y,
    );
    const p1 = boxPerimeterPort(
      target.x,
      target.y,
      33,
      33,
      target.x - flowLayout.coreX,
      target.y,
    );
    const dist = Math.hypot(p1.x - p0.x, p1.y - p0.y);
    const arcOffset = Math.max(58, Math.min(115, dist * 0.48));
    const c1x = Math.round(p0.x + p0.nx * arcOffset);
    const c1y = Math.round(p0.y + p0.ny * arcOffset);
    const c2x = Math.round(p1.x + p1.nx * arcOffset);
    const c2y = Math.round(p1.y + p1.ny * arcOffset);
    const path = `M ${p0.x} ${p0.y} C ${c1x} ${c1y}, ${c2x} ${c2y}, ${p1.x} ${p1.y}`;

    const midX = 0.125 * p0.x + 0.375 * c1x + 0.375 * c2x + 0.125 * p1.x;
    const midY = 0.125 * p0.y + 0.375 * c1y + 0.375 * c2y + 0.125 * p1.y;
    const outX = midX - flowLayout.coreX;
    const outY = midY;
    const outLen = Math.hypot(outX, outY) || 1;

    return {
      transcriber,
      target,
      x0: p0.x,
      y0: p0.y,
      x1: p1.x,
      y1: p1.y,
      path,
      badgeX: Math.round(midX + (outX / outLen) * 14),
      badgeY: Math.round(midY + (outY / outLen) * 14),
      model: ev.transcriber_model,
      kind: ev.kind,
    };
  }, [topology?.bridge_event, flowLayout.providerNodes, flowLayout.coreX]);

  const fitView = useCallback(() => {
    const { width, height } = containerSize;
    if (!width || !height) return;
    const widthScale = is3D ? flowLayout.logicalW * 1.06 : flowLayout.logicalW;
    const s = Math.min((width - 48) / widthScale, (height - 48) / flowLayout.logicalH);
    setZoom(Math.min(1.16, Math.max(0.54, s)));
    livePanRef.current = { x: 0, y: 0 };
    setPan({ x: 0, y: 0 });
    liveTiltRef.current = DEFAULT_TILT;
    setTilt(DEFAULT_TILT);
  }, [containerSize, flowLayout.logicalH, flowLayout.logicalW, is3D]);

  useEffect(() => {
    const el = containerRef.current;
    if (!el) return;
    let rafId: number | null = null;
    const ro = new ResizeObserver((entries) => {
      const last = entries[entries.length - 1];
      if (!last) return;
      const nextW = Math.round(last.contentRect.width || 820);
      const nextH = Math.round(last.contentRect.height || 390);
      if (rafId !== null) window.cancelAnimationFrame(rafId);
      rafId = window.requestAnimationFrame(() => {
        rafId = null;
        setContainerSize((prev) =>
          prev.width === nextW && prev.height === nextH ? prev : { width: nextW, height: nextH },
        );
      });
    });
    ro.observe(el);
    return () => {
      if (rafId !== null) window.cancelAnimationFrame(rafId);
      ro.disconnect();
    };
  }, []);

  useEffect(() => {
    fitView();
  }, [fitView, providers.length]);

  const setHoveredFromElement = useCallback(
    (
      item: { kind: "ingress" } | { kind: "core" } | { kind: "provider"; id: string },
      el: HTMLDivElement,
    ) => {
      const stage = containerRef.current;
      if (!stage) return;
      const stageRect = stage.getBoundingClientRect();
      const nodeRect = el.getBoundingClientRect();
      const screenX = nodeRect.left - stageRect.left + nodeRect.width / 2;
      const screenY = nodeRect.top - stageRect.top + nodeRect.height / 2;
      setHoveredItem({ ...item, screenX, screenY });
    },
    [],
  );

  function onPointerDown(e: PointerEvent<HTMLDivElement>) {
    if ((e.target as HTMLElement).closest("button,[data-node-clickable='true']")) {
      dragMovedRef.current = false;
      return;
    }
    setHoveredItem(null);
    setDragging(true);
    dragMovedRef.current = false;
    dragModeRef.current = is3D && !e.shiftKey ? "orbit" : "pan";
    dragOriginRef.current = { x: e.clientX, y: e.clientY };
    dragStartPanRef.current = livePanRef.current;
    dragStartTiltRef.current = liveTiltRef.current;
    e.currentTarget.setPointerCapture(e.pointerId);
  }

  function onPointerMove(e: PointerEvent<HTMLDivElement>) {
    if (!dragging) return;
    const dx = e.clientX - dragOriginRef.current.x;
    const dy = e.clientY - dragOriginRef.current.y;
    if (Math.hypot(dx, dy) > 4) {
      dragMovedRef.current = true;
    }

    if (dragModeRef.current === "orbit") {
      const nxTilt = Math.max(14, Math.min(68, dragStartTiltRef.current.x - dy * 0.25));
      const nzTilt = Math.max(-44, Math.min(30, dragStartTiltRef.current.z + dx * 0.25));
      liveTiltRef.current = { x: nxTilt, z: nzTilt };
      if (canvasLayerRef.current) {
        canvasLayerRef.current.style.transform = buildBoardTransform(
          containerSize.width,
          containerSize.height,
          livePanRef.current.x,
          livePanRef.current.y,
          zoom,
          viewMode,
          nxTilt,
          nzTilt,
        );
      }
    } else {
      const nx = dragStartPanRef.current.x + dx;
      const ny = dragStartPanRef.current.y + dy;
      livePanRef.current = { x: nx, y: ny };
      if (canvasLayerRef.current) {
        canvasLayerRef.current.style.transform = buildBoardTransform(
          containerSize.width,
          containerSize.height,
          nx,
          ny,
          zoom,
          viewMode,
          liveTiltRef.current.x,
          liveTiltRef.current.z,
        );
      }
    }
  }

  function onPointerUp(e: PointerEvent<HTMLDivElement>) {
    if (dragging) {
      setDragging(false);
      if (dragModeRef.current === "orbit") {
        setTilt(liveTiltRef.current);
      } else {
        setPan(livePanRef.current);
      }
      try {
        e.currentTarget.releasePointerCapture(e.pointerId);
      } catch {
        // ignore
      }
    }
  }

  function onWheel(e: React.WheelEvent<HTMLDivElement>) {
    if (!e.ctrlKey && !e.metaKey) return;
    e.preventDefault();
    const factor = e.deltaY < 0 ? 1.09 : 0.91;
    setZoom((z) => Math.min(2.0, Math.max(0.45, z * factor)));
  }

  const healthyProxies = topology?.proxy_summary.healthy_proxies ?? 0;
  const totalProxies = topology?.proxy_summary.total_proxies ?? 0;

  const hoveredProviderNode =
    hoveredItem?.kind === "provider"
      ? flowLayout.providerNodes.find((n) => n.id === hoveredItem.id) ?? null
      : null;

  const hoverPopoverPosition = useMemo(() => {
    if (!hoveredItem) return null;
    const POPOVER_W = 284;
    const POPOVER_H = 192;
    const { screenX, screenY } = hoveredItem;
    const preferRight = screenX + POPOVER_W + 46 <= containerSize.width - 12;
    const rawLeft = preferRight ? screenX + 42 : screenX - POPOVER_W - 42;
    const rawTop = screenY - POPOVER_H / 2;
    return {
      left: Math.max(12, Math.min(containerSize.width - POPOVER_W - 12, rawLeft)),
      top: Math.max(12, Math.min(containerSize.height - POPOVER_H - 12, rawTop)),
    };
  }, [hoveredItem, containerSize.width, containerSize.height]);

  return (
    <Card
      title="Live routing topology"
      actions={
        <div className="flex flex-wrap items-center gap-2">
          {activeCount > 0 && (
            <StatusPill tone="accent" dot pulse>
              <Activity className="h-3.5 w-3.5" />
              {activeCount} streaming
            </StatusPill>
          )}
          <SegmentedControl
            size="sm"
            ariaLabel="Topology projection mode"
            value={viewMode}
            onChange={handleChangeViewMode}
            options={VIEW_MODE_OPTIONS}
          />
        </div>
      }
      noPadding
      className="flex h-full min-w-0 flex-col overflow-hidden"
      bodyClassName="flex min-h-0 flex-1 flex-col"
    >
      {/* ================= FLOW TOPOLOGY CANVAS (CSS 3D PRISM NODES + HOVER DETAILS HUD) ================= */}
      <div
        ref={containerRef}
        role="region"
        aria-label="Live routing topology canvas"
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={onPointerUp}
        onPointerCancel={onPointerUp}
        onWheel={onWheel}
        style={{ perspective: "1050px" }}
        className={`relative mx-4 ${activeCombo ? "mb-3" : "mb-4"} min-h-[360px] flex-1 select-none overflow-hidden rounded-xl bg-[var(--bg-canvas)]/70 ${
          is3D ? "" : "bg-blueprint-grid"
        } sm:min-h-[410px] ${dragging ? "cursor-grabbing" : "cursor-grab"}`}
      >
          <div
            ref={canvasLayerRef}
            className={`topology-board-3d ${dragging ? "" : "topology-board-animate"} pointer-events-none absolute inset-0`}
            style={{
              transform: buildBoardTransform(
                containerSize.width,
                containerSize.height,
                pan.x,
                pan.y,
                zoom,
                viewMode,
                tilt.x,
                tilt.z,
              ),
              transformOrigin: "0 0",
            }}
          >
            {/* Recessed Circuit Floor Slab in 3D Mode */}
            <div
              aria-hidden="true"
              className="pointer-events-none absolute rounded-2xl border border-[var(--border-subtle)] bg-[var(--bg-elevated)]/85 transition-opacity duration-200"
              style={{
                left: -flowLayout.logicalW / 2,
                top: -flowLayout.logicalH / 2,
                width: flowLayout.logicalW,
                height: flowLayout.logicalH,
                transform: "translateZ(-8px)",
                opacity: is3D ? 1 : 0,
              }}
            />
            <div
              aria-hidden="true"
              className="bg-blueprint-grid pointer-events-none absolute rounded-2xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)]/88 transition-opacity duration-200"
              style={{
                left: -flowLayout.logicalW / 2,
                top: -flowLayout.logicalH / 2,
                width: flowLayout.logicalW,
                height: flowLayout.logicalH,
                transform: "translateZ(0px)",
                opacity: is3D ? 1 : 0,
              }}
            />

            {/* Clean Vector Bezier Traces & Terminal Port Dots elevated slightly above circuit floor */}
            <svg
              className="pointer-events-none absolute inset-0 overflow-visible"
              style={{ transform: "translateZ(2px)" }}
            >
              {/* Ingress -> Core Bridge */}
              <path
                d={flowLayout.ingressPath}
                fill="none"
                stroke={activeCount > 0 ? "#22d3ee" : "var(--border-strong)"}
                strokeWidth={activeCount > 0 ? 2.5 : 1.75}
                strokeOpacity={activeCount > 0 ? 0.9 : 0.6}
                className={activeCount > 0 ? "topology-active-edge" : undefined}
              />
              {activeCount > 0 && (
                <circle r={3.4} fill="#67e8f9" opacity={0.95}>
                  <animateMotion dur="0.9s" repeatCount="indefinite" path={flowLayout.ingressPath} />
                </circle>
              )}
              <circle
                cx={flowLayout.ingressStartX}
                cy={0}
                r={3.5}
                fill={activeCount > 0 ? "#22d3ee" : "var(--border-strong)"}
              />
              <circle
                cx={flowLayout.ingressEndX}
                cy={0}
                r={3.5}
                fill={activeCount > 0 ? "#22d3ee" : "var(--border-strong)"}
              />

              {/* Core -> Provider Upstream Branches */}
              {flowLayout.providerNodes.map((node) => {
                const idleStroke = node.isError
                  ? "var(--danger)"
                  : node.isLast
                    ? "var(--warning)"
                    : "var(--border-strong)";

                return (
                  <g key={`edge-${node.id}`}>
                    {node.isActive ? (
                      <>
                        {/* Soft vector glow halo (composited stroke, no turbulence filter) */}
                        <path
                          d={node.path}
                          fill="none"
                          stroke="#22d3ee"
                          strokeWidth={7}
                          strokeOpacity={0.2}
                          strokeLinecap="round"
                        />
                        <path
                          d={node.path}
                          fill="none"
                          stroke={node.color}
                          strokeWidth={2.5}
                          strokeLinecap="round"
                          className="topology-active-edge"
                        />
                        {[0, 0.48].map((delay, i) => (
                          <circle
                            key={`${node.id}-sig-${i}`}
                            r={3.4}
                            fill="#67e8f9"
                            opacity={0.95}
                          >
                            <animateMotion
                              dur="1.05s"
                              begin={`${delay}s`}
                              repeatCount="indefinite"
                              path={node.path}
                            />
                          </circle>
                        ))}
                      </>
                    ) : (
                      <path
                        d={node.path}
                        fill="none"
                        stroke={idleStroke}
                        strokeWidth={node.isLast || node.isError ? 2.2 : 1.65}
                        strokeOpacity={node.isLast || node.isError ? 0.9 : 0.5}
                        strokeLinecap="round"
                      />
                    )}

                    <circle
                      cx={node.sx}
                      cy={node.sy}
                      r={3.5}
                      fill={node.isActive ? "#22d3ee" : idleStroke}
                    />
                    <circle
                      cx={node.tx}
                      cy={node.ty}
                      r={3.5}
                      fill={
                        node.isActive
                          ? node.color
                          : node.isError
                            ? "var(--danger)"
                            : node.isLast
                              ? "var(--warning)"
                              : "var(--border-strong)"
                      }
                    />
                  </g>
                );
              })}
              {/* Multimodal Bridge Inter-Provider Arc */}
              {bridgeConnection && (
                <g key="multimodal-bridge-connection">
                  <defs>
                    <linearGradient id="multimodalBridgeGrad" x1="0%" y1="0%" x2="100%" y2="100%">
                      <stop offset="0%" stopColor="#38bdf8" />
                      <stop offset="50%" stopColor="#c084fc" />
                      <stop offset="100%" stopColor="#38bdf8" />
                    </linearGradient>
                  </defs>
                  {/* Soft Vector Glow */}
                  <path
                    d={bridgeConnection.path}
                    fill="none"
                    stroke="#38bdf8"
                    strokeWidth={8}
                    strokeOpacity={0.2}
                    strokeLinecap="round"
                  />
                  {/* Animated Dashed Bridge Curve */}
                  <path
                    d={bridgeConnection.path}
                    fill="none"
                    stroke="url(#multimodalBridgeGrad)"
                    strokeWidth={2.75}
                    strokeDasharray="6 4"
                    strokeLinecap="round"
                    className="topology-active-edge"
                  />
                  {/* Flowing Transcribing Particle */}
                  <circle r={4.5} fill="#38bdf8" opacity={0.95}>
                    <animateMotion
                      dur="1.35s"
                      repeatCount="indefinite"
                      path={bridgeConnection.path}
                    />
                  </circle>
                  <circle
                    cx={bridgeConnection.x0}
                    cy={bridgeConnection.y0}
                    r={4}
                    fill="#38bdf8"
                  />
                  <circle
                    cx={bridgeConnection.x1}
                    cy={bridgeConnection.y1}
                    r={4}
                    fill="#c084fc"
                  />
                </g>
              )}
            </svg>

            {/* Live Multimodal Bridge Floating Indicator */}
            {bridgeConnection && (
              <div
                style={{
                  left: bridgeConnection.badgeX,
                  top: bridgeConnection.badgeY,
                  transform: `translate(0, -50%) translateZ(${is3D ? 28 : 4}px)`,
                }}
                className="pointer-events-none absolute z-20 flex items-center gap-1.5 rounded-full border border-sky-400/40 bg-[var(--bg-canvas)]/95 px-3 py-1 font-mono text-[11px] font-semibold text-sky-300 shadow-lg animate-pulse"
              >
                <Eye className="h-3.5 w-3.5 text-sky-400" />
                <span>
                  Bridge: {bridgeConnection.transcriber.name} → {bridgeConnection.target.name}
                </span>
              </div>
            )}

            {/* Stage 1 (Left): Client Ingress — 3D Rounded Keycap */}
            <TopologyPrismNode
              x={flowLayout.ingressX}
              y={0}
              width={58}
              height={58}
              thickness={16}
              liftZ={hoveredItem?.kind === "ingress" ? 8 : activeCount > 0 ? 5 : 0}
              is3D={is3D}
              ariaLabel="Client Ingress details"
              onHover={(el) => setHoveredFromElement({ kind: "ingress" }, el)}
              onBlurLeave={() =>
                setHoveredItem((cur) => (cur?.kind === "ingress" ? null : cur))
              }
              borderClass={
                hoveredItem?.kind === "ingress" || activeCount > 0
                  ? "border-[var(--accent)]"
                  : "border-[var(--border-strong)] group-hover:border-[var(--accent)]"
              }
              textClass={
                hoveredItem?.kind === "ingress" || activeCount > 0
                  ? "text-[var(--accent)]"
                  : "text-[var(--text-primary)]"
              }
            >
              <Terminal className="h-6 w-6" />
              <span
                className={`absolute top-1.5 right-1.5 h-2 w-2 rounded-full ${
                  activeCount > 0 ? "bg-cyan-400 animate-pulse" : "bg-[var(--accent)]"
                }`}
              />
            </TopologyPrismNode>

            {/* Stage 2 (Center): Tesie Router Core — Tall Rounded Keycap */}
            <TopologyPrismNode
              x={flowLayout.coreX}
              y={0}
              width={70}
              height={70}
              thickness={22}
              liftZ={hoveredItem?.kind === "core" ? 9 : activeCount > 0 ? 6 : 0}
              is3D={is3D}
              ariaLabel="Tesie Router Core details"
              onHover={(el) => setHoveredFromElement({ kind: "core" }, el)}
              onBlurLeave={() =>
                setHoveredItem((cur) => (cur?.kind === "core" ? null : cur))
              }
              borderClass={
                activeCount > 0
                  ? "border-cyan-400"
                  : hoveredItem?.kind === "core"
                    ? "border-[var(--accent)]"
                    : "border-[var(--accent)]/85"
              }
              textClass={activeCount > 0 ? "text-cyan-400" : "text-[var(--accent)]"}
            >
              <TesieLogo size={40} />
              <span
                className={`absolute top-2 right-2 h-2.5 w-2.5 rounded-full ${
                  activeCount > 0
                    ? "bg-cyan-400 animate-pulse"
                    : healthyProxies > 0 || !topology?.mihomo
                      ? "bg-[var(--success)]"
                      : "bg-[var(--danger)]"
                }`}
              />
            </TopologyPrismNode>

            {/* Stage 3: Upstream Provider Nodes — Extruded Prisms */}
            {flowLayout.providerNodes.length === 0 && (
              <div
                style={{ left: flowLayout.coreX + 165, top: 0, transform: "translate(-50%, -50%)" }}
                className="pointer-events-none absolute z-10 whitespace-nowrap rounded-xl border border-dashed border-[var(--border-strong)] bg-[var(--bg-surface)]/90 px-3 py-2 text-xs text-[var(--text-muted)]"
              >
                No active providers
              </div>
            )}
            {flowLayout.providerNodes.map((node) => {
              const isHovered =
                hoveredItem?.kind === "provider" && hoveredItem.id === node.id;
              return (
                <TopologyPrismNode
                  key={node.id}
                  x={node.x}
                  y={node.y}
                  width={62}
                  height={62}
                  thickness={16}
                  liftZ={isHovered ? 8 : node.isActive ? 5 : 0}
                  is3D={is3D}
                  ariaLabel={`${node.name} routing details`}
                  onClick={() => {
                    if (!dragMovedRef.current) onSelectProvider(node.id);
                  }}
                  onHover={(el) => setHoveredFromElement({ kind: "provider", id: node.id }, el)}
                  onBlurLeave={() =>
                    setHoveredItem((cur) =>
                      cur?.kind === "provider" && cur.id === node.id ? null : cur,
                    )
                  }
                  onKeyDown={(e) => {
                    if (e.key === "Enter" || e.key === " ") {
                      e.preventDefault();
                      onSelectProvider(node.id);
                    }
                  }}
                  borderClass={
                    node.isActive
                      ? "border-cyan-400"
                      : node.isError
                        ? "border-[var(--danger)]"
                        : node.isLast
                          ? "border-[var(--warning)]"
                          : isHovered
                            ? "border-[var(--accent)]"
                            : "border-[var(--border-strong)] group-hover:border-[var(--accent)]"
                  }
                >
                  <ProviderIcon
                    src={
                      node.logo ||
                      (node.id.startsWith("cp-") ? undefined : getProviderLogo(node.id))
                    }
                    name={node.name}
                    color={node.color}
                    size={34}
                  />
                  <span
                    className={`absolute top-1.5 right-1.5 h-2.5 w-2.5 rounded-full ${
                      node.isActive
                        ? "bg-cyan-400 animate-pulse"
                        : node.isError
                          ? "bg-[var(--danger)]"
                          : node.isLast
                            ? "bg-[var(--warning)]"
                            : node.active_units > 0
                              ? "bg-[var(--success)]"
                              : "bg-[var(--text-muted)]"
                    }`}
                  />
                </TopologyPrismNode>
              );
            })}
          </div>

          {/* Floating Non-Clipping Hover Details Popover */}
          {hoveredItem && hoverPopoverPosition && (
            <div
              role="tooltip"
              style={{
                left: hoverPopoverPosition.left,
                top: hoverPopoverPosition.top,
              }}
              className="pointer-events-none absolute z-30 w-[284px] rounded-2xl border border-[var(--border-strong)] bg-[var(--bg-surface)]/98 p-3.5 shadow-xl"
            >
              {hoveredItem.kind === "ingress" && (
                <div className="space-y-2.5">
                  <div className="flex items-center justify-between gap-2">
                    <div className="flex items-center gap-2">
                      <Terminal className="h-4 w-4 text-[var(--accent)]" />
                      <span className="text-[13px] font-semibold text-[var(--text-primary)]">
                        Client Ingress
                      </span>
                    </div>
                    <StatusPill tone={activeCount > 0 ? "accent" : "neutral"} dot>
                      {activeCount > 0 ? `${activeCount} live` : "Standby"}
                    </StatusPill>
                  </div>
                  <div className="text-xs text-[var(--text-muted)]">
                    OpenCode &middot; Claude Code &middot; Codex
                  </div>
                  <div className="flex flex-wrap gap-1.5 font-mono text-[11px] text-[var(--text-secondary)]">
                    <span className="rounded-md bg-[var(--bg-elevated)] px-2 py-0.5">
                      /v1/chat/completions
                    </span>
                    <span className="rounded-md bg-[var(--bg-elevated)] px-2 py-0.5">
                      /v1/messages
                    </span>
                    <span className="rounded-md bg-[var(--bg-elevated)] px-2 py-0.5">
                      /v1/responses
                    </span>
                  </div>
                  {activeCombo && (
                    <div className="border-t border-[var(--border-subtle)] pt-2 font-mono text-[11px] text-[var(--text-muted)]">
                      Default combo:{" "}
                      <span className="font-semibold text-[var(--text-primary)]">
                        {activeCombo.name}
                      </span>
                    </div>
                  )}
                </div>
              )}

              {hoveredItem.kind === "core" && (
                <div className="space-y-2.5">
                  <div className="flex items-center justify-between gap-2">
                    <div className="flex items-center gap-2">
                      <Cpu className="h-4 w-4 text-[var(--accent)]" />
                      <span className="text-[13px] font-semibold text-[var(--text-primary)]">
                        Tesie Router Core
                      </span>
                    </div>
                    <StatusPill
                      tone={topology?.mihomo_healthy ? "success" : "danger"}
                      dot
                    >
                      {topology?.mihomo_healthy ? "Online" : "Offline"}
                    </StatusPill>
                  </div>
                  <div className="grid grid-cols-2 gap-2 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-elevated)]/65 px-3 py-2 text-xs tabular-nums">
                    <div>
                      <div className="text-[11px] text-[var(--text-muted)]">Proxy pool</div>
                      <div className="font-mono font-semibold text-[var(--success)]">
                        {healthyProxies}/{totalProxies} ready
                      </div>
                    </div>
                    <div>
                      <div className="text-[11px] text-[var(--text-muted)]">In-flight</div>
                      <div className="font-mono font-semibold text-[var(--text-primary)]">
                        {activeCount} streams
                      </div>
                    </div>
                  </div>
                  <div className="font-mono text-[11px] text-[var(--text-muted)]">
                    {activeCombo
                      ? `Combo: ${activeCombo.name} (${activeCombo.strategy})`
                      : "Direct provider prefix dispatch"}
                  </div>
                </div>
              )}

              {hoveredProviderNode && (() => {
                const node = hoveredProviderNode;
                const activeReqsForNode = activeRequests.filter(
                  (r) => r.provider_id.toLowerCase() === node.id.toLowerCase(),
                );
                const liveProxy = activeReqsForNode[0]?.proxy_name;
                const qsMeta = quotaStrategyDisplay(node.quota_strategy);
                const stratName = strategyDisplayLabel(node.selection_strategy);
                const totalUnits = Math.max(1, node.active_units + node.cooling_units);
                const readyPct = Math.max(
                  0,
                  Math.min(100, Math.round((node.active_units / totalUnits) * 100)),
                );

                return (
                  <div className="space-y-2.5">
                    <div className="flex items-center justify-between gap-2">
                      <div className="flex min-w-0 items-center gap-2">
                        <ProviderIcon
                          src={node.logo || getProviderLogo(node.id)}
                          name={node.name}
                          color={node.color}
                          size={22}
                        />
                        <div className="min-w-0">
                          <div className="truncate text-[13px] font-semibold text-[var(--text-primary)]">
                            {node.name}
                          </div>
                          <div className="font-mono text-[11px] text-[var(--text-muted)]">
                            {stratName} &middot; {qsMeta.modeLabel}
                          </div>
                        </div>
                      </div>
                      {node.isActive ? (
                        <StatusPill tone="accent" dot pulse>
                          Live
                        </StatusPill>
                      ) : node.isError ? (
                        <StatusPill tone="danger" dot>
                          Error
                        </StatusPill>
                      ) : node.isLast ? (
                        <StatusPill tone="warning" dot>
                          Last route
                        </StatusPill>
                      ) : (
                        <StatusPill tone="neutral">Standby</StatusPill>
                      )}
                    </div>

                    <div className="space-y-1">
                      <div className="flex items-center justify-between font-mono text-xs tabular-nums">
                        <span className="text-[var(--success)]">
                          {node.active_units} {qsMeta.unitLabel}
                        </span>
                        <span
                          className={
                            node.cooling_units > 0
                              ? "text-[var(--warning)]"
                              : "text-[var(--text-muted)]"
                          }
                        >
                          {node.cooling_units} cooling
                        </span>
                      </div>
                      <div className="h-1.5 w-full overflow-hidden rounded-full bg-[var(--bg-elevated)]">
                        <div
                          className="h-full w-full origin-left rounded-full transition-transform duration-300 [transition-timing-function:var(--ease-out)]"
                          style={{
                            transform: `scaleX(${(node.active_units > 0 ? Math.max(8, readyPct) : 0) / 100})`,
                            backgroundColor: node.isActive ? "#22d3ee" : "var(--success)",
                          }}
                        />
                      </div>
                    </div>

                    <div className="flex items-center justify-between border-t border-[var(--border-subtle)] pt-2 font-mono text-[11px] text-[var(--text-muted)] tabular-nums">
                      <span>
                        {node.total_requests} req &middot;{" "}
                        {formatCompactNumber(node.total_tokens)} tok
                      </span>
                      {liveProxy ? (
                        <span className="font-semibold text-cyan-400">{liveProxy}</span>
                      ) : node.avg_tokens_per_sec > 0 ? (
                        <span className="font-semibold text-[var(--speed)]">
                          {formatTps(node.avg_tokens_per_sec)}
                        </span>
                      ) : (
                        <span>Click to configure</span>
                      )}
                    </div>
                  </div>
                );
              })()}
            </div>
          )}

          {/* Bottom-left Zoom Controls + Readout */}
          <div className="absolute bottom-3 left-3 z-20 flex items-center gap-2">
            <div className="flex overflow-hidden rounded-xl bg-[var(--bg-surface)]/92 shadow-sm">
              <button
                type="button"
                onClick={() => setZoom((z) => Math.min(2.0, z * 1.16))}
                className="flex items-center justify-center p-2 text-[var(--text-muted)] transition-colors hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                title="Zoom in"
                aria-label="Zoom in"
              >
                <Plus className="h-3.5 w-3.5" />
              </button>
              <button
                type="button"
                onClick={() => setZoom((z) => Math.max(0.45, z / 1.16))}
                className="flex items-center justify-center p-2 text-[var(--text-muted)] transition-colors hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                title="Zoom out"
                aria-label="Zoom out"
              >
                <Minus className="h-3.5 w-3.5" />
              </button>
              <button
                type="button"
                onClick={fitView}
                className="flex items-center justify-center p-2 text-[var(--text-muted)] transition-colors hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                title="Fit topology to view"
                aria-label="Fit view"
              >
                <Maximize2 className="h-3.5 w-3.5" />
              </button>
            </div>
            <span className="hidden rounded-lg bg-[var(--bg-surface)]/92 px-2.5 py-1 font-mono text-[11px] text-[var(--text-muted)] shadow-sm tabular-nums sm:inline">
              {Math.round(zoom * 100)}%
            </span>
            {is3D && (
              <span className="hidden rounded-lg bg-[var(--bg-surface)]/92 px-2.5 py-1 font-mono text-[11px] text-[var(--text-muted)] shadow-sm tabular-nums md:inline">
                X {Math.round(tilt.x)}° &middot; Z {Math.round(tilt.z)}°
              </span>
            )}
          </div>

          {/* Bottom-right Subtle Interaction Hint + Legend */}
          <div className="pointer-events-none absolute right-3 bottom-3 z-20 hidden items-center gap-3 rounded-xl bg-[var(--bg-surface)]/92 px-3 py-1.5 text-[11px] text-[var(--text-muted)] shadow-sm sm:flex">
            <span>{is3D ? "Drag to tilt · Hover icon" : "Drag to pan · Hover icon"}</span>
            <span className="text-[var(--border-strong)]">&middot;</span>
            <span className="inline-flex items-center gap-1.5">
              <span className="h-2 w-2 rounded-full bg-cyan-400" />
              Streaming
            </span>
            <span className="inline-flex items-center gap-1.5">
              <span className="h-2 w-2 rounded-full bg-[var(--warning)]" />
              Last route
            </span>
            <span className="inline-flex items-center gap-1.5">
              <span className="h-2 w-2 rounded-full bg-[var(--danger)]" />
              Error
            </span>
          </div>
      </div>

      {/* Active / Primary Combo Cascade Strip */}
      {activeCombo && (
        <div className="mx-4 mb-4 flex flex-wrap items-center justify-between gap-2 rounded-xl bg-[var(--bg-elevated)]/65 px-3.5 py-2.5 text-xs">
          <div className="flex flex-wrap items-center gap-2">
            <span className="inline-flex items-center gap-1.5 font-semibold text-[var(--text-primary)]">
              <Blocks className="h-3.5 w-3.5 text-[var(--accent)]" />
              Combo route: <span className="font-mono">{activeCombo.name}</span>
            </span>
            <span className="rounded bg-[var(--bg-surface)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--text-muted)]">
              {activeCombo.strategy}
            </span>
          </div>

          <div className="flex flex-wrap items-center gap-1.5 font-mono text-[11px]">
            {activeCombo.models.map((m, idx) => (
              <span key={`${m}-${idx}`} className="inline-flex items-center gap-1.5">
                {idx > 0 && <span className="text-[var(--text-muted)]">&rarr;</span>}
                <span className="rounded-md bg-[var(--bg-surface)] px-2 py-0.5 text-[var(--text-secondary)]">
                  <span className="mr-1 text-[var(--text-muted)]">{idx + 1}.</span>
                  {m}
                </span>
              </span>
            ))}
          </div>
        </div>
      )}
    </Card>
  );
});

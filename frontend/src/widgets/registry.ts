export type WidgetId =
  | "telemetry-metrics"
  | "live-topology"
  | "recent-requests"
  | "usage-chart"
  | "usage-by-provider"
  | "top-models"
  | "detailed-breakdown";

export type WidgetSpan = 6 | 12;

export interface WidgetLayoutItem {
  id: WidgetId;
  span: WidgetSpan;
}

export interface WidgetDefinition {
  id: WidgetId;
  title: string;
  description: string;
  defaultSpan: WidgetSpan;
  allowedSpans: WidgetSpan[];
}

export const WIDGET_DEFINITIONS: Record<WidgetId, WidgetDefinition> = {
  "telemetry-metrics": {
    id: "telemetry-metrics",
    title: "Telemetry Metrics",
    description: "5-card summary strip for requests, input/cached/output tokens, and generation speed.",
    defaultSpan: 12,
    allowedSpans: [12],
  },
  "live-topology": {
    id: "live-topology",
    title: "Live Routing Topology",
    description: "Interactive directed routing graph showing active providers, streams, and combo cascade.",
    defaultSpan: 6,
    allowedSpans: [6, 12],
  },
  "recent-requests": {
    id: "recent-requests",
    title: "Requests Activity",
    description: "Live streaming requests and recent completed 2xx requests with instant trace inspection.",
    defaultSpan: 6,
    allowedSpans: [6, 12],
  },
  "usage-chart": {
    id: "usage-chart",
    title: "Usage Over Time",
    description: "Time-series token throughput and request volume area chart.",
    defaultSpan: 12,
    allowedSpans: [6, 12],
  },
  "usage-by-provider": {
    id: "usage-by-provider",
    title: "Usage by Provider",
    description: "Token share, success rate, and TTFT distribution across providers.",
    defaultSpan: 6,
    allowedSpans: [6, 12],
  },
  "top-models": {
    id: "top-models",
    title: "Top Models",
    description: "Most active models ranked by token volume and average speed.",
    defaultSpan: 6,
    allowedSpans: [6, 12],
  },
  "detailed-breakdown": {
    id: "detailed-breakdown",
    title: "Detailed Breakdown",
    description: "Sortable multi-pivot table grouped by model, provider, API key, or proxy/IP.",
    defaultSpan: 12,
    allowedSpans: [12],
  },
};

export const ALL_WIDGET_IDS = Object.keys(WIDGET_DEFINITIONS) as WidgetId[];

export const DEFAULT_WIDGET_LAYOUT: WidgetLayoutItem[] = [
  { id: "telemetry-metrics", span: 12 },
  { id: "live-topology", span: 6 },
  { id: "recent-requests", span: 6 },
  { id: "usage-chart", span: 12 },
  { id: "usage-by-provider", span: 6 },
  { id: "top-models", span: 6 },
  { id: "detailed-breakdown", span: 12 },
];

const WIDGET_LAYOUT_STORAGE_KEY = "tesie_dashboard_widgets_v2";

function isValidWidgetId(val: unknown): val is WidgetId {
  return typeof val === "string" && val in WIDGET_DEFINITIONS;
}

export function loadWidgetLayout(): WidgetLayoutItem[] {
  try {
    const raw = localStorage.getItem(WIDGET_LAYOUT_STORAGE_KEY);
    if (!raw) return DEFAULT_WIDGET_LAYOUT;
    const parsed = JSON.parse(raw) as unknown;
    if (!Array.isArray(parsed)) return DEFAULT_WIDGET_LAYOUT;

    const seen = new Set<WidgetId>();
    const out: WidgetLayoutItem[] = [];
    for (const item of parsed) {
      if (!item || typeof item !== "object") continue;
      const candidate = item as { id?: unknown; span?: unknown };
      if (!isValidWidgetId(candidate.id) || seen.has(candidate.id)) continue;
      seen.add(candidate.id);
      const def = WIDGET_DEFINITIONS[candidate.id];
      const span: WidgetSpan =
        candidate.span === 6 && def.allowedSpans.includes(6)
          ? 6
          : candidate.span === 12 && def.allowedSpans.includes(12)
            ? 12
            : def.defaultSpan;
      out.push({ id: candidate.id, span });
    }
    return out;
  } catch {
    return DEFAULT_WIDGET_LAYOUT;
  }
}

export function saveWidgetLayout(items: WidgetLayoutItem[]): void {
  try {
    localStorage.setItem(WIDGET_LAYOUT_STORAGE_KEY, JSON.stringify(items));
  } catch {
    // ignore storage quota errors
  }
}

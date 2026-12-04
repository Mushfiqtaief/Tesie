import { memo } from "react";
import { UsageAreaChart } from "../components/UsageAreaChart";
import type { UsageTimeBucket } from "../types";

export const UsageChartWidget = memo(function UsageChartWidget({
  buckets,
}: {
  buckets: UsageTimeBucket[];
}) {
  return <UsageAreaChart buckets={buckets} />;
});

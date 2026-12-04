import { memo } from "react";
import { LiveTopologyMap } from "../components/LiveTopologyMap";
import type { ProviderCatalogItem, TopologyResponse } from "../types";

export const LiveTopologyWidget = memo(function LiveTopologyWidget({
  topology,
  providers,
  onSelectProvider,
}: {
  topology: TopologyResponse | null;
  providers?: ProviderCatalogItem[];
  onSelectProvider: (providerId: string) => void;
}) {
  return (
    <LiveTopologyMap
      topology={topology}
      providersCatalog={providers}
      onSelectProvider={onSelectProvider}
    />
  );
});

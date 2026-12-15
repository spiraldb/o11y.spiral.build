import { createContext, useContext } from "react";

import type { BrowserRuntime } from "./auth.ts";
import type { SignalQueries } from "./browser-query/index.ts";

/**
 * The reads of the sink a view shows. The app's own sinks use `runtime.queries`; a sink on the
 * hosted collector provides its Project-addressed reads here.
 */
export const SinkQueries = createContext<SignalQueries | undefined>(undefined);

export function useSinkQueries(runtime: BrowserRuntime): SignalQueries {
  return useContext(SinkQueries) ?? runtime.queries;
}

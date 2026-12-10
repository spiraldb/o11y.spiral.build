import { createContext, useContext, useEffect } from "react";
import { useQueries, useQuery, useQueryClient } from "@tanstack/react-query";
import { useSpiralQueryScope } from "@spiraldb/react/spiral";

export const ExplorationVisibility = createContext(true);

/** Explicit explorations fetch per invocation and discard retired result entries. */
export const explicitQueryPolicy = {
  refetchOnWindowFocus: false,
  refetchOnReconnect: false,
  refetchOnMount: false,
  retry: false,
  staleTime: Infinity,
  gcTime: 0,
} as const;

export function useScopedQuery<T>(
  key: readonly unknown[],
  operation: (signal: AbortSignal) => Promise<T>,
  enabled = true,
  policy: {
    refetchOnWindowFocus?: boolean;
    refetchOnReconnect?: boolean;
    refetchOnMount?: boolean;
    retry?: boolean;
    staleTime?: number;
    gcTime?: number;
  } = {},
  /** Optional bounded polling; return false to stop. */
  refetchInterval?: (data: T | undefined) => number | false,
) {
  const scope = useSpiralQueryScope();
  const isVisible = useContext(ExplorationVisibility);
  const cache = useQueryClient();
  const queryKey = [...scope.key, "o11y", ...key];
  const result = useQuery({
    queryKey,
    enabled: scope.enabled && enabled && isVisible,
    queryFn: ({ signal }) => scope.run(() => operation(signal), signal),
    ...policy,
    ...(refetchInterval
      ? { refetchInterval: (query: { state: { data: T | undefined } }) =>
          refetchInterval(query.state.data) }
      : {}),
  });
  useEffect(() => {
    if (!isVisible && result.fetchStatus !== "idle")
      void cache.cancelQueries({ queryKey, exact: true });
  }, [cache, isVisible, queryKey, result.fetchStatus]);
  return result;
}

type QueryPolicy = NonNullable<Parameters<typeof useScopedQuery>[3]>;

/** `useScopedQuery` for a list whose length changes, such as one query per explorer row. */
export function useScopedQueries<T>(
  queries: readonly {
    key: readonly unknown[];
    operation: (signal: AbortSignal) => Promise<T>;
    enabled: boolean;
  }[],
  policy: QueryPolicy = {},
) {
  const scope = useSpiralQueryScope();
  const isVisible = useContext(ExplorationVisibility);
  const cache = useQueryClient();
  const results = useQueries({
    queries: queries.map((query) => ({
      queryKey: [...scope.key, "o11y", ...query.key],
      enabled: scope.enabled && query.enabled && isVisible,
      queryFn: ({ signal }: { signal: AbortSignal }) =>
        scope.run(() => query.operation(signal), signal),
      ...policy,
    })),
  });
  const fetching = JSON.stringify(
    queries.flatMap((query, index) =>
      results[index]?.fetchStatus === "idle" ? [] : [[...scope.key, "o11y", ...query.key]],
    ),
  );
  useEffect(() => {
    if (isVisible) return;
    for (const queryKey of JSON.parse(fetching) as unknown[][])
      void cache.cancelQueries({ queryKey, exact: true });
  }, [cache, isVisible, fetching]);
  return results;
}

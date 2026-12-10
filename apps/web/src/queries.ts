import { createContext, useContext, useEffect, useState } from "react";
import { keepPreviousData, useQueries, useQuery, useQueryClient } from "@tanstack/react-query";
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
    /** Keep the last key's data, as placeholder data, while a new key loads. */
    keepPreviousData?: boolean;
  } = {},
  /** Optional bounded polling; return false to stop. */
  refetchInterval?: (data: T | undefined) => number | false,
) {
  const scope = useSpiralQueryScope();
  const isVisible = useContext(ExplorationVisibility);
  const cache = useQueryClient();
  const queryKey = [...scope.key, "o11y", ...key];
  const { keepPreviousData: keepsPreviousData, ...options } = policy;
  const result = useQuery({
    queryKey,
    enabled: scope.enabled && enabled && isVisible,
    queryFn: ({ signal }) => scope.run(() => operation(signal), signal),
    ...options,
    ...(keepsPreviousData ? { placeholderData: keepPreviousData } : {}),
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

/**
 * The latest defined `value`, or the last one before it while `value` is undefined. A view keeps
 * showing its last read, marked stale, while the next one loads instead of blanking to a loading
 * state. Pass a stable value (memoize objects): each new identity replaces the kept one.
 */
export function useKept<T>(value: T | undefined): T | undefined {
  const [kept, setKept] = useState(value);
  if (value !== undefined && value !== kept) setKept(value);
  return value ?? kept;
}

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
  // Rows can ask for the same entry, such as two queries of one metric's tag choices; each key is
  // observed once and its result shared.
  const keys = queries.map((query) => JSON.stringify(query.key));
  const unique = queries.filter((_, index) => keys.indexOf(keys[index]) === index);
  const uniqueKeys = unique.map((query) => JSON.stringify(query.key));
  const observed = useQueries({
    queries: unique.map((query) => ({
      queryKey: [...scope.key, "o11y", ...query.key],
      enabled:
        scope.enabled &&
        isVisible &&
        queries.some((other, index) => other.enabled && keys[index] === JSON.stringify(query.key)),
      queryFn: ({ signal }: { signal: AbortSignal }) =>
        scope.run(() => query.operation(signal), signal),
      ...policy,
    })),
  });
  const results = keys.map((key) => observed[uniqueKeys.indexOf(key)]!);
  const fetching = JSON.stringify(
    unique.flatMap((query, index) =>
      observed[index]?.fetchStatus === "idle" ? [] : [[...scope.key, "o11y", ...query.key]],
    ),
  );
  useEffect(() => {
    if (isVisible) return;
    for (const queryKey of JSON.parse(fetching) as unknown[][])
      void cache.cancelQueries({ queryKey, exact: true });
  }, [cache, isVisible, fetching]);
  return results;
}

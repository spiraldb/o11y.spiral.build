import { useQuery } from "@tanstack/react-query";
import { useSpiralQueryScope } from "@spiraldb/react/spiral";

export function useScopedQuery<T>(
  key: readonly unknown[],
  operation: (signal: AbortSignal) => Promise<T>,
  enabled = true,
  policy: {
    refetchOnWindowFocus?: boolean;
    refetchOnReconnect?: boolean;
    refetchOnMount?: boolean;
    retry?: boolean;
    gcTime?: number;
  } = {},
) {
  const scope = useSpiralQueryScope();
  return useQuery({
    queryKey: [...scope.key, "o11y", ...key],
    enabled: scope.enabled && enabled,
    queryFn: ({ signal }) => scope.run(() => operation(signal), signal),
    ...policy,
  });
}

import { useEffect, useRef, useState } from "react";
import type { Objects } from "@o11y/api";
import { useSpiralQueryScope } from "@spiraldb/react/spiral";

import { errorMessage } from "./errors.ts";

type Sink = Objects.O11ySink;

export function producerIds(text: string): string[] {
  const ids = [...new Set(text.split(/[\s,]+/).filter(Boolean))];
  if (ids.length > 64) throw new Error("Choose at most 64 producer Workloads.");
  if (ids.some((id) => !id.startsWith("work_") || id.length === 5))
    throw new Error("Each producer ID must start with work_.");
  return ids;
}
export function sinkName(value: string): string {
  const name = value.trim();
  if (!name || new TextEncoder().encode(name).length > 256)
    throw new Error("Use a name between 1 and 256 UTF-8 bytes.");
  return name;
}
export function useSave() {
  const scope = useSpiralQueryScope();
  const pending = useRef<AbortController | undefined>(undefined);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string>();
  useEffect(() => () => pending.current?.abort(), []);
  const run = async (
    operation: (signal: AbortSignal) => Promise<Sink>,
    success: (sink: Sink) => void,
  ) => {
    pending.current?.abort();
    const controller = new AbortController();
    pending.current = controller;
    setBusy(true);
    setError(undefined);
    try {
      const result = await scope.run(
        () => operation(controller.signal),
        controller.signal,
      );
      if (!controller.signal.aborted) success(result);
    } catch (error) {
      if (!controller.signal.aborted) setError(errorMessage(error));
    } finally {
      if (!controller.signal.aborted) setBusy(false);
    }
  };
  return { busy, error, run };
}

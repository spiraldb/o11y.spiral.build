// @vitest-environment jsdom
import { act, render, type RenderResult } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import { usePendingIndicator } from "./pending.ts";

beforeEach(() => vi.useFakeTimers());
afterEach(() => vi.useRealTimers());

function Probe({ isPending }: { isPending: boolean }) {
  return usePendingIndicator(isPending) ? "shown" : "hidden";
}

function advance(ms: number) {
  act(() => vi.advanceTimersByTime(ms));
}

function rerender(view: RenderResult, isPending: boolean) {
  view.rerender(<Probe isPending={isPending} />);
}

it("never shows an indicator for a wait shorter than the delay", () => {
  const view = render(<Probe isPending />);
  advance(200);
  rerender(view, false);
  advance(1000);
  expect(view.container.textContent).toBe("hidden");
});

it("shows once the delay passes and holds for the minimum duration", () => {
  const view = render(<Probe isPending />);
  advance(249);
  expect(view.container.textContent).toBe("hidden");
  advance(1);
  expect(view.container.textContent).toBe("shown");
  advance(50);
  rerender(view, false);
  advance(249);
  expect(view.container.textContent).toBe("shown");
  advance(1);
  expect(view.container.textContent).toBe("hidden");
});

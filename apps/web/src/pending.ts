import { useEffect, useRef, useState } from "react";

/**
 * Milliseconds a wait must last before its indicator shows, so a fast load goes straight to its
 * content. Inherited from appkit's `LoadingScreen`; it sits just under the 300 ms or so past which
 * a delay starts to read as lag, so a wait people notice always shows.
 */
const DELAY_MS = 250;

/**
 * Milliseconds an indicator stays once shown, even if the wait ends sooner, so one that appears
 * just before the content does not blink. Chosen, not measured: long enough to read as a
 * deliberate state, short enough not to hold back content noticeably. Lower it if content held
 * back behind a finished wait is reported as sluggish.
 */
const MIN_DURATION_MS = 300;

/**
 * Whether to show a loading indicator for a wait. It turns true once `isPending` has lasted
 * `DELAY_MS`, and once true stays so for at least `MIN_DURATION_MS`; a shorter wait never shows
 * one. Render the indicator while it is true, even after `isPending` turns false, and nothing
 * while it is false and `isPending` is true.
 */
export function usePendingIndicator(isPending: boolean): boolean {
  const [isShown, setIsShown] = useState(false);
  const shownAt = useRef(0);
  useEffect(() => {
    if (isPending && !isShown) {
      const timer = window.setTimeout(() => {
        shownAt.current = Date.now();
        setIsShown(true);
      }, DELAY_MS);
      return () => window.clearTimeout(timer);
    }
    if (!isPending && isShown) {
      const remaining = Math.max(0, MIN_DURATION_MS - (Date.now() - shownAt.current));
      const timer = window.setTimeout(() => setIsShown(false), remaining);
      return () => window.clearTimeout(timer);
    }
    return undefined;
  }, [isPending, isShown]);
  return isShown;
}

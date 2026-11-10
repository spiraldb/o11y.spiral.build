import { Glyph } from "./wordmark.tsx";
import "./loading-screen.css";

/** The full-page wait while a saved session and its installation are checked. */
export function LoadingScreen() {
  return (
    <main className="loading-screen" role="status">
      <span className="sr-only">Loading Spiral Observability…</span>
      <span className="loading-screen-mark" aria-hidden="true">
        <Glyph size={40} />
        <span className="loading-screen-dot" />
      </span>
    </main>
  );
}

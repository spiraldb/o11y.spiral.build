import { useEffect, useRef } from "react";

// Ported from spiraldb.com's prefooter dot field (src/components/layout/prefooter/dot-field.tsx).
// Differences: colors come from CSS variables so the field follows the console theme, and the
// pointer is tracked on the nearest `[data-dot-field-host]` instead of the site footer.

/** Fallback pitch; `--grid-dot` on the host is the source of truth. */
const DOT = 18;
const RADIUS = 1;
/** Radius at the center of the pull, in multiples of the resting one. */
const SWELL = 2.2;
/** How far the pull reaches, in dots. */
const REACH = 9;
/** Fraction of a cell a dot slides toward the pointer at full strength. */
const PULL = 0.2;
/** Per-frame approach to the target. Lower drags further behind the pointer. */
const EASE = 0.15;
/** Per-frame decay once the pointer has moved on. */
const RELEASE = 0.955;
/** Curve on the falloff out to `REACH`. */
const FALLOFF = 2;
/** Wavelength of the ripple, in dots, and how fast its crests travel. */
const WAVE_LENGTH = 3.4;
const WAVE_SPEED = 0.0042;
/** Below this the dot is at rest. */
const IDLE = 0.004;
/** Pointer samples kept behind the cursor, and how long each one lasts. */
const TRAIL = 10;
const TRAIL_MS = 520;
/** Minimum travel before a new sample, so a resting pointer keeps one. */
const TRAIL_STEP = 0.6;
/** Where the ramp leaves gray and starts turning Blue. */
const CORE_AT = 0.3;
const SHADES = 12;

const fallback = { ink: "#d4d4d2", pulled: "#8d8d8a", core: "#1d0fed" };

function mix(from: string, to: string, t: number) {
  const channel = (i: number) =>
    Math.round(
      Number.parseInt(from.slice(i, i + 2), 16) * (1 - t) +
        Number.parseInt(to.slice(i, i + 2), 16) * t,
    )
      .toString(16)
      .padStart(2, "0");
  return `#${channel(1)}${channel(3)}${channel(5)}`;
}

function hex(value: string, otherwise: string) {
  const trimmed = value.trim();
  return /^#[0-9a-f]{6}$/i.test(trimmed) ? trimmed : otherwise;
}

/**
 * A dot field pulled around by the pointer: dots near it swell and slide toward it, and because
 * each dot chases its own target the disturbance trails the cursor as a wave. Decoration only.
 * Colors: `--dot-ink`, `--dot-pulled` and `--dot-core` (six-digit hex) on the host element.
 * `themeKey` re-reads them when the theme changes.
 */
export function DotField({ themeKey }: { themeKey?: string }) {
  const canvasRef = useRef<HTMLCanvasElement>(null);

  useEffect(() => {
    const canvas = canvasRef.current;
    // Environments without layout observers (jsdom, very old browsers) leave the field empty.
    if (!canvas || typeof ResizeObserver !== "function") return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    const motion = window.matchMedia?.("(prefers-reduced-motion: reduce)");
    const scheme = window.matchMedia?.("(prefers-color-scheme: dark)");
    let reduced = motion?.matches ?? false;

    let cols = 0;
    let rows = 0;
    let pitch = DOT;
    let strength = new Float32Array(0);
    let raf = 0;
    let dpr = 1;
    let ink = fallback.ink;
    let ramp: string[] = [];
    const trail: { x: number; y: number; at: number }[] = [];
    let px = 0;
    let py = 0;
    let active = false;
    let onScreen = true;

    const host =
      canvas.closest<HTMLElement>("[data-dot-field-host]") ??
      canvas.parentElement ??
      canvas;

    const readColors = () => {
      const style = getComputedStyle(host);
      ink = hex(style.getPropertyValue("--dot-ink"), fallback.ink);
      const pulled = hex(style.getPropertyValue("--dot-pulled"), fallback.pulled);
      const core = hex(style.getPropertyValue("--dot-core"), fallback.core);
      ramp = Array.from({ length: SHADES }, (_, i) => {
        const t = i / (SHADES - 1);
        return t < CORE_AT
          ? mix(ink, pulled, t / CORE_AT)
          : mix(pulled, core, (t - CORE_AT) / (1 - CORE_AT));
      });
    };

    const draw = (time: number) => {
      const w = canvas.width / dpr;
      const h = canvas.height / dpr;
      ctx.clearRect(0, 0, w, h);
      ctx.fillStyle = ink;
      let fill = ink;
      for (let row = 0; row < rows; row++) {
        for (let col = 0; col < cols; col++) {
          const s = strength[row * cols + col];
          const x = col * pitch;
          const y = row * pitch;
          if (s < IDLE) {
            if (fill !== ink) {
              ctx.fillStyle = ink;
              fill = ink;
            }
            ctx.beginPath();
            ctx.arc(x, y, RADIUS, 0, Math.PI * 2);
            ctx.fill();
            continue;
          }
          const dx = px - x;
          const dy = py - y;
          const dist = Math.hypot(dx, dy) || 1;
          const ripple = Math.cos(dist / (pitch * WAVE_LENGTH) - time * WAVE_SPEED);
          const lift = s * (0.8 + 0.2 * ripple);
          const tone = ramp[Math.min(SHADES - 1, Math.floor(lift * SHADES))];
          if (fill !== tone) {
            ctx.fillStyle = tone;
            fill = tone;
          }
          const shift = PULL * pitch * lift;
          ctx.beginPath();
          ctx.arc(
            x + (dx / dist) * shift,
            y + (dy / dist) * shift,
            RADIUS * (1 + (SWELL - 1) * lift),
            0,
            Math.PI * 2,
          );
          ctx.fill();
        }
      }
    };

    const resize = () => {
      const w = Math.max(1, Math.round(canvas.clientWidth));
      const h = Math.max(1, Math.round(canvas.clientHeight));
      pitch = Number.parseFloat(getComputedStyle(host).getPropertyValue("--grid-dot")) || DOT;
      dpr = Math.min(window.devicePixelRatio || 1, 2);
      canvas.width = w * dpr;
      canvas.height = h * dpr;
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      cols = Math.floor(w / pitch) + 1;
      rows = Math.floor(h / pitch) + 1;
      strength = new Float32Array(cols * rows);
      draw(0);
    };

    const tick = (time: number) => {
      let live = false;
      const reach = pitch * REACH;
      while (trail.length && time - trail[0].at > TRAIL_MS) trail.shift();
      for (let row = 0; row < rows; row++) {
        for (let col = 0; col < cols; col++) {
          const i = row * cols + col;
          const x = col * pitch;
          const y = row * pitch;
          let target = 0;
          if (active) {
            for (const sample of trail) {
              const d = Math.hypot(sample.x - x, sample.y - y);
              if (d >= reach) continue;
              const age = 1 - (time - sample.at) / TRAIL_MS;
              const pull = (1 - d / reach) ** FALLOFF * age;
              if (pull > target) target = pull;
            }
          }
          const next =
            target > strength[i]
              ? strength[i] + (target - strength[i]) * EASE
              : strength[i] * RELEASE;
          strength[i] = next < IDLE ? 0 : next;
          if (strength[i] > 0) live = true;
        }
      }
      draw(time);
      raf = live ? requestAnimationFrame(tick) : 0;
    };

    const onMove = (event: PointerEvent) => {
      if (!onScreen) return;
      const box = canvas.getBoundingClientRect();
      px = event.clientX - box.left;
      py = event.clientY - box.top;
      active = true;
      const last = trail[trail.length - 1];
      if (!last || Math.hypot(px - last.x, py - last.y) > pitch * TRAIL_STEP) {
        trail.push({ x: px, y: py, at: performance.now() });
        if (trail.length > TRAIL) trail.shift();
      } else {
        last.at = performance.now();
      }
      if (!raf && !reduced) raf = requestAnimationFrame(tick);
    };

    const onLeave = () => {
      active = false;
      trail.length = 0;
      if (!raf && !reduced) raf = requestAnimationFrame(tick);
    };

    const onMotion = () => {
      reduced = motion?.matches ?? false;
      if (!reduced) return;
      cancelAnimationFrame(raf);
      raf = 0;
      active = false;
      trail.length = 0;
      strength.fill(0);
      draw(0);
    };

    // A theme that follows the system changes with it.
    const onScheme = () => {
      readColors();
      draw(0);
    };

    readColors();
    resize();
    motion?.addEventListener?.("change", onMotion);
    scheme?.addEventListener?.("change", onScheme);
    const ro = new ResizeObserver(resize);
    ro.observe(canvas);
    const io =
      typeof IntersectionObserver === "function"
        ? new IntersectionObserver(([entry]) => {
            onScreen = entry.isIntersecting;
            if (!onScreen) onLeave();
          })
        : undefined;
    io?.observe(canvas);
    // The canvas takes no pointer events, so it never swallows clicks on the content above it.
    host.addEventListener("pointermove", onMove);
    host.addEventListener("pointerleave", onLeave);

    return () => {
      cancelAnimationFrame(raf);
      motion?.removeEventListener?.("change", onMotion);
      scheme?.removeEventListener?.("change", onScheme);
      ro.disconnect();
      io?.disconnect();
      host.removeEventListener("pointermove", onMove);
      host.removeEventListener("pointerleave", onLeave);
    };
  }, [themeKey]);

  return (
    <canvas
      ref={canvasRef}
      aria-hidden="true"
      className="dot-field"
      style={{ display: "block", width: "100%", height: "100%" }}
    />
  );
}

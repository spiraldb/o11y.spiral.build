import type { ReactNode } from "react";

import { useAppearancePreference, type AppearancePreference } from "./appearance.tsx";
import { DotField } from "./dot-field.tsx";
import "./splash.css";

/** The signed-out page: one line on why Spiral, and the way in, over the site's dot field. */
export function Splash({
  action,
  note,
  notices,
}: {
  /** The sign-in button. */
  action: ReactNode;
  /** One line under the button: who approves access, or why sign-in is unavailable. */
  note: ReactNode;
  notices?: ReactNode;
}) {
  const appearance = useAppearancePreference();
  return (
    <main className="splash" data-dot-field-host="">
      <div className="splash-field" aria-hidden="true">
        <DotField themeKey={appearance?.preference} />
      </div>
      <div className="splash-glow" aria-hidden="true" />
      <div className="splash-content">
        <h1>Telemetry in Tables you own.</h1>
        <p className="splash-lede">
          Send OpenTelemetry from a stock Collector to your own Spiral Project,
          and explore it here.
        </p>
        {notices}
        <div className="splash-action">{action}</div>
        <p className="splash-note">{note}</p>
      </div>
    </main>
  );
}

const themeChoices: { value: AppearancePreference; label: string; icon: ReactNode }[] = [
  {
    value: "system",
    label: "System",
    icon: <path d="M3 5h18v11H3zM8 20h8M12 16v4" />,
  },
  {
    value: "light",
    label: "Light",
    icon: (
      <>
        <circle cx="12" cy="12" r="4" />
        <path d="M12 2v2M12 20v2M4.9 4.9l1.4 1.4M17.7 17.7l1.4 1.4M2 12h2M20 12h2M4.9 19.1l1.4-1.4M17.7 6.3l1.4-1.4" />
      </>
    ),
  },
  {
    value: "dark",
    label: "Dark",
    icon: <path d="M20 14.5A8 8 0 0 1 9.5 4a8 8 0 1 0 10.5 10.5z" />,
  },
];

/** The docs site's three-way theme switch, for pages outside the console. */
export function ThemeSwitch() {
  const appearance = useAppearancePreference();
  if (!appearance) return null;
  return (
    <div className="theme-switch" role="radiogroup" aria-label="Theme">
      {themeChoices.map((choice) => (
        <button
          key={choice.value}
          type="button"
          role="radio"
          aria-checked={appearance.preference === choice.value}
          aria-label={choice.label}
          title={choice.label}
          onClick={() => appearance.setPreference(choice.value)}
        >
          <svg
            aria-hidden="true"
            focusable="false"
            viewBox="0 0 24 24"
            width="16"
            height="16"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.75"
            strokeLinecap="round"
            strokeLinejoin="round"
          >
            {choice.icon}
          </svg>
        </button>
      ))}
    </div>
  );
}

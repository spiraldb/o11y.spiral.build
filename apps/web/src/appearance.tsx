import {
  createContext,
  useCallback,
  useContext,
  useState,
  type ReactNode,
} from "react";
import { Theme } from "@spiraldb/react/theme";

export type AppearancePreference = "system" | "light" | "dark";

const storageKey = "o11y.appearance";
const choices: readonly AppearancePreference[] = ["system", "light", "dark"];

function stored(): AppearancePreference {
  try {
    const value = localStorage.getItem(storageKey);
    return choices.find((choice) => choice === value) ?? "system";
  } catch {
    return "system";
  }
}

const AppearanceContext = createContext<{
  preference: AppearancePreference;
  setPreference: (preference: AppearancePreference) => void;
} | null>(null);

/** The console's color theme: follows the system unless the viewer picks one. Kept per browser. */
export function AppearanceTheme({
  density,
  children,
}: {
  density?: "default" | "compact";
  children: ReactNode;
}) {
  const [preference, setState] = useState(stored);
  const setPreference = useCallback((next: AppearancePreference) => {
    setState(next);
    try {
      localStorage.setItem(storageKey, next);
    } catch {
      // Private windows can refuse storage; the choice still applies until reload.
    }
  }, []);
  return (
    <AppearanceContext.Provider value={{ preference, setPreference }}>
      <Theme
        appearance={
          // Without media queries (tests, very old browsers) keep the console's dark default.
          preference === "system" && typeof window.matchMedia !== "function"
            ? "dark"
            : preference
        }
        density={density}
        className="app-theme"
      >
        {children}
      </Theme>
    </AppearanceContext.Provider>
  );
}

/** The theme choice, or `undefined` when the page renders outside `AppearanceTheme`. */
export function useAppearancePreference() {
  return useContext(AppearanceContext) ?? undefined;
}

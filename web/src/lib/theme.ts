import { useEffect, useSyncExternalStore } from "react";
import { embedded } from "./embed";

export type ThemePreference = "system" | "light" | "dark";
export type ResolvedTheme = "light" | "dark";

const KEY = "rillpay.theme";
const LIGHT_META = "#f6f7f9";
const DARK_META = "#0a0c10";

const listeners = new Set<() => void>();

function normalizeTheme(value: unknown): ThemePreference | null {
  if (value === "light" || value === "dark" || value === "system") return value;
  if (value === "auto") return "system";
  return null;
}

function readQueryTheme(): ThemePreference | null {
  if (typeof location === "undefined") return null;
  return normalizeTheme(new URLSearchParams(location.search).get("theme"));
}

function readPreference(): ThemePreference {
  const fromQuery = readQueryTheme();
  if (fromQuery) return fromQuery;
  // Embedded widgets default to light unless the host opts into dark/system,
  // preventing dark OS settings from rendering dark cards inside light hosts.
  if (embedded) return "light";
  try {
    const saved = normalizeTheme(localStorage.getItem(KEY));
    if (saved) return saved;
  } catch {
    // Ignore storage access failures in private/restricted frames.
  }
  return "system";
}

let preference: ThemePreference = readPreference();

function systemTheme(): ResolvedTheme {
  if (typeof window === "undefined" || !window.matchMedia) return "light";
  return window.matchMedia("(prefers-color-scheme: dark)").matches
    ? "dark"
    : "light";
}

export function resolveTheme(
  pref: ThemePreference = preference,
): ResolvedTheme {
  return pref === "system" ? systemTheme() : pref;
}

function applyTheme(resolved: ResolvedTheme, suppressTransitions: boolean) {
  if (typeof document === "undefined") return;
  const root = document.documentElement;
  if (suppressTransitions) {
    root.classList.add("theme-switching");
    // Flush style so transition: none takes effect before class swap.
    root.getBoundingClientRect();
  }
  root.classList.toggle("dark", resolved === "dark");
  root.style.colorScheme = resolved;
  if (!embedded) {
    const meta = document.querySelector<HTMLMetaElement>(
      'meta[name="theme-color"]',
    );
    if (meta) meta.content = resolved === "dark" ? DARK_META : LIGHT_META;
  }
  if (suppressTransitions) {
    requestAnimationFrame(() => {
      requestAnimationFrame(() => {
        root.classList.remove("theme-switching");
      });
    });
  }
}

export function setThemePreference(
  next: ThemePreference,
  { persist = !embedded }: { persist?: boolean } = {},
) {
  preference = next;
  if (persist) {
    try {
      if (next === "system") localStorage.removeItem(KEY);
      else localStorage.setItem(KEY, next);
    } catch {
      // Ignore storage errors.
    }
  }
  applyTheme(resolveTheme(next), true);
  listeners.forEach((fn) => fn());
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

let listenersAttached = false;
function attachListeners() {
  if (listenersAttached || typeof window === "undefined") return;
  listenersAttached = true;
  if (window.matchMedia) {
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    mq.addEventListener("change", () => {
      if (preference === "system") {
        applyTheme(resolveTheme("system"), true);
        listeners.forEach((fn) => fn());
      }
    });
  }
  if (embedded && window.parent !== window) {
    window.addEventListener(
      "message",
      (event: MessageEvent<{ type?: string; theme?: unknown }>) => {
        if (event.source !== window.parent) return;
        if (event.data?.type !== "rillpay.theme") return;
        const next = normalizeTheme(event.data.theme);
        if (next) setThemePreference(next, { persist: false });
      },
    );
  }
}

export function useTheme() {
  useEffect(() => {
    attachListeners();
    applyTheme(resolveTheme(preference), false);
  }, []);
  const pref = useSyncExternalStore<ThemePreference>(
    subscribe,
    () => preference,
    () => "light",
  );
  const resolved = resolveTheme(pref);
  return {
    preference: pref,
    resolved,
    setTheme: (next: ThemePreference) => setThemePreference(next),
  };
}

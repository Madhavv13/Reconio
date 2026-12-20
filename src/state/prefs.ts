// Display and input preferences the webview reads while it draws (table density, single-key
// shortcuts). Each one is a tiny external store, so a component that shows it re-renders when it
// changes and nothing else does.
//
// Where each one is kept:
//  - Table density is part of Rust's settings (Settings.performance.density, SET-05). The store
//    starts from `settings_get` and follows every save made in Settings.
//  - Single-key shortcuts (WCAG 2.1.4) have no field in Rust's Settings yet, and that struct is
//    Rust's to change. Until it has one, the webview keeps the switch in its own localStorage.
//    It is a per-device convenience, wrapped in try/catch so a blocked store means the default.
import { useEffect, useSyncExternalStore } from "react";
import { settingsGet, type Density } from "../ipc";

function store<T>(initial: T) {
  let value = initial;
  const subs = new Set<() => void>();
  return {
    get: () => value,
    set: (next: T) => {
      if (Object.is(next, value)) return;
      value = next;
      subs.forEach((cb) => cb());
    },
    subscribe: (cb: () => void) => {
      subs.add(cb);
      return () => subs.delete(cb);
    },
  };
}

// ---------- table density (SET-05, RES-02) ----------

const density = store<Density>("comfortable");
let densityLoaded = false;

/** Row height in pixels: the design system's --size-row (36) or --size-row-compact (28). The cell
 *  height includes the 1 px line under the row (border-box), so a row is exactly that tall. */
export const ROW_HEIGHT: Record<Density, number> = { comfortable: 36, compact: 28 };

/** The density the user chose in Settings → Performance. Read once from the core, then kept in
 *  step with every save (`setDensityPref`). */
export function useDensity(): Density {
  useEffect(() => {
    if (densityLoaded) return;
    densityLoaded = true;
    settingsGet().then((s) => density.set(s.performance.density), () => { densityLoaded = false; });
  }, []);
  return useSyncExternalStore(density.subscribe, density.get, density.get);
}

/** Called by Settings after the core accepted a new density. */
export function setDensityPref(d: Density) {
  densityLoaded = true;
  density.set(d);
}

// ---------- single-key shortcuts (WCAG 2.1.4) ----------

const SINGLE_KEY = "reconio.single-key-shortcuts";

function readSingleKey(): boolean {
  try {
    return localStorage.getItem(SINGLE_KEY) !== "off";
  } catch {
    return true;
  }
}

const singleKey = store<boolean>(readSingleKey());

/** True while shortcuts made of letters and symbols alone (G then L, "/") are on. On by default. */
export const singleKeyShortcuts = singleKey.get;

export function setSingleKeyShortcuts(on: boolean) {
  singleKey.set(on);
  try {
    if (on) localStorage.removeItem(SINGLE_KEY);
    else localStorage.setItem(SINGLE_KEY, "off");
  } catch {
    /* the choice holds for this session only */
  }
}

export function useSingleKeyShortcuts(): boolean {
  return useSyncExternalStore(singleKey.subscribe, singleKey.get, singleKey.get);
}

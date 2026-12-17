// Commands and keyboard shortcuts (NAV-02, NAV-03, SET-06).
//
// Screens and the shell register what the user can do with `useCommands`. The command palette
// lists the registered commands, Settings → Keyboard lists their shortcuts, and one global key
// handler runs a command when its shortcut is pressed. Nothing else listens for global keys.
import { createContext, useContext, useEffect, useMemo, useRef, useSyncExternalStore, type ReactNode } from "react";

export type CommandGroup = "Engagements" | "Run" | "Go to" | "Results" | "Saved filters" | "Export" | "Settings";

export type Command = {
  /** Unique and stable, such as "go.live" or "run.start". */
  id: string;
  group: CommandGroup;
  /** What the palette shows, such as "Run full pipeline". */
  label: string;
  /** Extra words the palette matches on but does not show. */
  keywords?: string;
  /** A shortcut: chords separated by spaces, such as "Ctrl+K", "Ctrl+Shift+C" or "G L". Ctrl
   *  means Cmd on macOS. Shown in the palette and in Settings → Keyboard. */
  keys?: string;
  /** Show the label in mono (saved filter queries). */
  mono?: boolean;
  /** False hides it from the palette and ignores its shortcut, such as Stop when nothing runs. */
  enabled?: boolean;
  run: () => void;
};

type Store = {
  /** Every registered command, latest registration last. */
  all: () => Command[];
  subscribe: (cb: () => void) => () => void;
  add: (owner: symbol, cmds: Command[]) => void;
  remove: (owner: symbol) => void;
};

function createStore(): Store {
  const owners = new Map<symbol, Command[]>();
  const subs = new Set<() => void>();
  let snapshot: Command[] = [];
  const emit = () => {
    // A command id registered twice keeps the latest registration (the screen on top).
    const byId = new Map<string, Command>();
    for (const list of owners.values()) for (const c of list) byId.set(c.id, c);
    snapshot = [...byId.values()];
    subs.forEach((cb) => cb());
  };
  return {
    all: () => snapshot,
    subscribe: (cb) => {
      subs.add(cb);
      return () => subs.delete(cb);
    },
    add: (owner, cmds) => {
      owners.set(owner, cmds);
      emit();
    },
    remove: (owner) => {
      if (owners.delete(owner)) emit();
    },
  };
}

const Ctx = createContext<Store | null>(null);

const IS_MAC = typeof navigator !== "undefined" && /Mac|iPhone|iPad/.test(navigator.platform);

/** "Ctrl+Shift+C" → normalised chord; "G L" → two chords. */
export function parseKeys(keys: string): string[] {
  return keys.trim().split(/\s+/).map(normChord);
}

function normChord(chord: string): string {
  const parts = chord.split("+").map((p) => p.trim().toLowerCase());
  const key = parts.pop() ?? "";
  const mods = new Set(parts.map((m) => (m === "cmd" || m === "meta" ? "ctrl" : m)));
  return [mods.has("ctrl") && "ctrl", mods.has("alt") && "alt", mods.has("shift") && "shift", key].filter(Boolean).join("+");
}

/** The chord a key event makes, in the same form as `normChord`. */
export function chordOf(e: KeyboardEvent): string | null {
  const k = e.key;
  if (k === "Control" || k === "Shift" || k === "Alt" || k === "Meta") return null;
  const key = k === " " ? "space" : k.length === 1 ? k.toLowerCase() : k.toLowerCase();
  const ctrl = IS_MAC ? e.metaKey : e.ctrlKey;
  return [ctrl && "ctrl", e.altKey && "alt", e.shiftKey && "shift", key].filter(Boolean).join("+");
}

/** A shortcut as the user reads it on this platform: "Ctrl+K" or "⌘K". */
export function showKeys(keys: string): string {
  return IS_MAC ? keys.replace(/Ctrl\+/g, "⌘").replace(/Shift\+/g, "⇧").replace(/Alt\+/g, "⌥") : keys;
}

const typing = (t: EventTarget | null) => {
  const el = t as HTMLElement | null;
  return !!el && (el.isContentEditable || ["INPUT", "TEXTAREA", "SELECT"].includes(el.tagName));
};

/** How long the second chord of a sequence ("G" then "L") may take. */
const SEQ_MS = 1200;

export function CommandsProvider({ children }: { children: ReactNode }) {
  const store = useMemo(createStore, []);

  useEffect(() => {
    let pending: string | null = null;
    let at = 0;
    const onKey = (e: KeyboardEvent) => {
      if (e.defaultPrevented || e.isComposing) return;
      const chord = chordOf(e);
      if (!chord) return;
      const modified = chord.startsWith("ctrl+") || chord.startsWith("alt+");
      // Plain keys belong to the field being typed in; a dialog keeps its own keys, except for
      // modified shortcuts such as Ctrl+K that are meant to work anywhere.
      if (!modified && (typing(e.target) || document.querySelector(".scrim"))) return;
      const seq = pending && Date.now() - at < SEQ_MS ? [pending, chord] : null;
      const cmds = store.all().filter((c) => c.keys && c.enabled !== false);
      const match = (want: string[]) => cmds.find((c) => {
        const k = parseKeys(c.keys!);
        return k.length === want.length && k.every((x, i) => x === want[i]);
      });
      const hit = (seq && match(seq)) || match([chord]);
      if (hit) {
        e.preventDefault();
        pending = null;
        hit.run();
        return;
      }
      // The first chord of a sequence waits for the second.
      const starts = !modified && cmds.some((c) => {
        const k = parseKeys(c.keys!);
        return k.length > 1 && k[0] === chord;
      });
      pending = starts ? chord : null;
      at = Date.now();
    };
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, [store]);

  return <Ctx.Provider value={store}>{children}</Ctx.Provider>;
}

function useStore(): Store {
  const s = useContext(Ctx);
  if (!s) throw new Error("useCommands needs CommandsProvider");
  return s;
}

/** Registers commands while the calling component is mounted. `cmds` may change on every
 *  render; the registry is updated when `deps` change. Each command's `run` always calls the
 *  latest function passed in. */
export function useCommands(cmds: Command[], deps: unknown[]) {
  const store = useStore();
  const owner = useRef(Symbol("commands")).current;
  const latest = useRef(cmds);
  latest.current = cmds;
  useEffect(() => {
    store.add(
      owner,
      latest.current.map((c) => ({ ...c, run: () => latest.current.find((x) => x.id === c.id)?.run() })),
    );
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, deps);
  useEffect(() => () => store.remove(owner), [store, owner]);
}

/** Every registered command, for the palette and Settings → Keyboard. */
export function useAllCommands(): Command[] {
  const store = useStore();
  return useSyncExternalStore(store.subscribe, store.all, store.all);
}

/** Shortcuts used by more than one command (SET-06 conflict check). */
export function shortcutConflicts(cmds: Command[]): Map<string, Command[]> {
  const by = new Map<string, Command[]>();
  for (const c of cmds) {
    if (!c.keys) continue;
    const k = parseKeys(c.keys).join(" ");
    by.set(k, [...(by.get(k) ?? []), c]);
  }
  return new Map([...by].filter(([, v]) => v.length > 1));
}

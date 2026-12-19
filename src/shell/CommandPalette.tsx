import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from "react";
import { flushSync } from "react-dom";
import gsap from "gsap";
import { Bookmark, Briefcase, Command as CommandIcon, Download, Globe, Play, Search, Settings as SettingsIcon, type LucideIcon } from "lucide-react";
import { keycaps, useAllCommands, showKeys, type Command, type CommandGroup } from "../state/commands";
import { announce, restoreFocus } from "../ui/a11y";
import { fuzzyMatch, highlight, type Match } from "../ui/fuzzy";

const ic = { className: "ic", strokeWidth: 1.5, "aria-hidden": true } as const;
const reduced = () => matchMedia("(prefers-reduced-motion: reduce)").matches;

/** The order the groups show in when nothing is typed (command-palette mockup). */
const GROUP_ORDER: CommandGroup[] = ["Engagements", "Run", "Go to", "Results", "Saved filters", "Export", "Settings", "General"];

const GROUP_ICON: Record<CommandGroup, LucideIcon> = {
  General: CommandIcon,
  Engagements: Briefcase,
  Run: Play,
  "Go to": Globe,
  Results: Search,
  "Saved filters": Bookmark,
  Export: Download,
  Settings: SettingsIcon,
};

type Hit = { cmd: Command; match: Match; disabled: boolean };
type Section = { group: CommandGroup; hits: Hit[] };

/** What the palette lists for `query`. Disabled commands show only when they say why. With no
 *  query they follow the ones that can run; with a query everything ranks by match, so the best
 *  match is first and the groups follow their best match. */
function search(all: Command[], query: string): Section[] {
  const hits: Hit[] = [];
  for (const cmd of all) {
    if (cmd.inPalette === false) continue;
    const disabled = cmd.enabled === false;
    if (disabled && !cmd.why) continue;
    const match = fuzzyMatch(query, cmd.label, cmd.keywords);
    if (match) hits.push({ cmd, match, disabled });
  }
  const typed = query.trim() !== "";
  const byGroup = new Map<CommandGroup, Hit[]>();
  for (const h of hits) byGroup.set(h.cmd.group, [...(byGroup.get(h.cmd.group) ?? []), h]);
  const sections: Section[] = [...byGroup].map(([group, list]) => ({
    group,
    // Array.sort is stable: with no query, or equal scores, registration order stays.
    hits: [...list].sort((a, b) => (typed ? b.match.score - a.match.score : Number(a.disabled) - Number(b.disabled))),
  }));
  const best = (s: Section) => s.hits[0].match.score;
  const order = (g: CommandGroup) => {
    const i = GROUP_ORDER.indexOf(g);
    return i < 0 ? GROUP_ORDER.length : i;
  };
  return sections.sort((a, b) => (typed ? best(b) - best(a) : 0) || order(a.group) - order(b.group));
}

function Label({ cmd, match }: { cmd: Command; match: Match }) {
  return (
    <span className={cmd.mono ? "mono cmdk-label" : "cmdk-label"}>
      {highlight(cmd.label, match.marks).map((r, i) => (r.hit ? <mark key={i}>{r.text}</mark> : r.text))}
    </span>
  );
}

// The command palette (NAV-02; mockup palette.html). A modal dialog with the ARIA combobox and
// listbox pattern: focus stays in the field, and the highlighted option is aria-activedescendant.
// Up and Down move, Home and End jump, Enter runs, Esc and Ctrl+K close and give focus back.
/** Opens the palette. Its open state lives in `PaletteHost`, not in the app shell, so opening it
 *  renders the palette alone and not the screen behind it (NAV-02: open in under 100 ms). */
let showPalette: ((open: boolean) => void) | null = null;
export function openPalette() {
  performance.mark("palette-open-start");
  showPalette?.(true);
}

/** Where the palette mounts. Render it once, in the app shell. */
export function PaletteHost() {
  const [open, setOpen] = useState(false);
  useEffect(() => {
    showPalette = setOpen;
    return () => {
      showPalette = null;
    };
  }, []);
  return open ? <CommandPalette onClose={() => setOpen(false)} /> : null;
}

export function CommandPalette({ onClose }: { onClose: () => void }) {
  const all = useAllCommands();
  const uid = useId();
  const listId = `${uid}-list`;
  const [query, setQuery] = useState("");
  const [sel, setSel] = useState(0);
  const input = useRef<HTMLInputElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const thumb = useRef<HTMLSpanElement>(null);
  const placed = useRef(false);
  // The control that had focus before the palette opened, read during the first render.
  const [opener] = useState(() => document.activeElement as HTMLElement | null);

  const sections = useMemo(() => search(all, query), [all, query]);
  const flat = useMemo(() => sections.flatMap((s) => s.hits), [sections]);
  const at = Math.min(sel, Math.max(0, flat.length - 1));
  const optId = (i: number) => `${uid}-o${i}`;

  // Focus the field, and time the opening (NAV-02: under 100 ms from the key to the first frame).
  useEffect(() => {
    input.current?.focus();
    const raf = requestAnimationFrame(() => {
      performance.mark("palette-open-end");
      try {
        performance.measure("palette-open", "palette-open-start", "palette-open-end");
      } catch {
        /* opened without the start mark */
      }
      performance.clearMarks("palette-open-start");
      performance.clearMarks("palette-open-end");
    });
    return () => cancelAnimationFrame(raf);
  }, []);

  // 2.4.3: focus goes back to where it was. A layout effect, so it runs in the same commit that
  // removes the palette, before a command that was chosen goes on to open a screen or dialog.
  const close = useRef(onClose);
  close.current = onClose;
  useLayoutEffect(() => () => restoreFocus(opener), [opener]);

  // The highlight slides to the selected option (design system: cmdk-thumb, 0.34 s expo.out).
  useLayoutEffect(() => {
    const el = list.current?.querySelector<HTMLElement>('[role="option"][aria-selected="true"]');
    if (!el || !thumb.current) return;
    el.scrollIntoView({ block: "nearest" });
    const to = { y: el.offsetTop, height: el.offsetHeight };
    if (!placed.current || reduced()) gsap.set(thumb.current, to);
    else gsap.to(thumb.current, { ...to, duration: 0.34, ease: "expo.out", overwrite: true });
    placed.current = true;
  }, [at, sections]);

  // What a screen reader hears about the list as the user types (4.1.3), after a short pause.
  useEffect(() => {
    if (!query.trim()) return;
    const t = window.setTimeout(() => announce(flat.length ? `${flat.length} ${flat.length === 1 ? "command matches" : "commands match"}.` : "No commands match."), 400);
    return () => window.clearTimeout(t);
  }, [query, flat.length]);

  const choose = (h: Hit | undefined) => {
    if (!h) return;
    if (h.disabled) {
      announce(`${h.cmd.label} is unavailable. ${h.cmd.why ?? ""}`);
      return;
    }
    // Close first, so focus is back on the screen when the command opens something.
    flushSync(() => close.current());
    h.cmd.run();
  };

  const move = (i: number) => setSel(Math.max(0, Math.min(flat.length - 1, i)));

  const onKeyDown = (e: React.KeyboardEvent) => {
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
      e.preventDefault();
      onClose();
      return;
    }
    if (e.nativeEvent.isComposing) return;
    switch (e.key) {
      case "ArrowDown":
        e.preventDefault();
        move(at + 1);
        break;
      case "ArrowUp":
        e.preventDefault();
        move(at - 1);
        break;
      case "Home":
        e.preventDefault();
        move(0);
        break;
      case "End":
        e.preventDefault();
        move(flat.length - 1);
        break;
      case "Enter":
        e.preventDefault();
        choose(flat[at]);
        break;
      case "Escape":
        e.preventDefault();
        onClose();
        break;
      case "Tab":
        // A modal with one control: Tab stays in it.
        e.preventDefault();
        break;
    }
  };

  let index = -1;
  return (
    <div className="scrim cmdk-scrim" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="cmdk" role="dialog" aria-modal="true" aria-label="Command palette">
        <input
          ref={input}
          className="cmdk-input"
          type="text"
          role="combobox"
          aria-label="Command"
          aria-autocomplete="list"
          aria-haspopup="listbox"
          aria-expanded={flat.length > 0}
          aria-controls={flat.length ? listId : undefined}
          aria-activedescendant={flat.length ? optId(at) : undefined}
          placeholder="Type a command, view or engagement"
          autoComplete="off"
          spellCheck={false}
          value={query}
          onChange={(e) => {
            setQuery(e.target.value);
            setSel(0);
          }}
          onKeyDown={onKeyDown}
        />
        {flat.length > 0 ? (
          <div className="cmdk-list" role="listbox" id={listId} aria-label="Commands" ref={list}>
            <span className="cmdk-thumb" ref={thumb} aria-hidden="true" />
            {sections.map((s) => {
              const hid = `${uid}-g${s.group.replace(/\W+/g, "")}`;
              return (
                <div key={s.group} role="group" aria-labelledby={hid}>
                  <div className="cmdk-group" id={hid}>{s.group}</div>
                  {s.hits.map((h) => {
                    const i = ++index;
                    const Icon = h.cmd.icon ?? GROUP_ICON[h.cmd.group];
                    return (
                      <div
                        key={h.cmd.id}
                        id={optId(i)}
                        role="option"
                        className="cmdk-item"
                        aria-selected={i === at}
                        aria-disabled={h.disabled || undefined}
                        onMouseDown={(e) => e.preventDefault()}
                        onMouseMove={() => i !== at && setSel(i)}
                        onClick={() => choose(h)}
                      >
                        <Icon {...ic} />
                        <Label cmd={h.cmd} match={h.match} />
                        {h.disabled && <span className="cmdk-why meta">{h.cmd.why}</span>}
                        {h.cmd.keys && !h.disabled && (
                          <>
                            <span className="kbd-group" aria-hidden="true">
                              {keycaps(h.cmd.keys).flat().map((k, n) => <span key={n} className="kbd">{k}</span>)}
                            </span>
                            <span className="sr-only">, shortcut {showKeys(h.cmd.keys)}</span>
                          </>
                        )}
                      </div>
                    );
                  })}
                </div>
              );
            })}
          </div>
        ) : (
          <div className="state cmdk-empty">
            <div className="state-title">No commands match</div>
            <div className="state-text">Try a view name, an engagement or a saved filter.</div>
          </div>
        )}
        <div className="row meta cmdk-foot">
          <span className="kbd" aria-hidden="true">↑</span><span className="kbd" aria-hidden="true">↓</span><span>Move</span>
          <span className="kbd">Enter</span><span>Run</span>
          <span className="kbd">Esc</span><span>Close</span>
        </div>
      </div>
    </div>
  );
}

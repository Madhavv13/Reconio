import { Fragment } from "react";
import { AlertTriangle } from "lucide-react";
import { isSingleKey, keycaps, parseKeys, shortcutConflicts, showKeys, useAllCommands, type Command, type CommandGroup } from "../../state/commands";
import { setSingleKeyShortcuts, useSingleKeyShortcuts } from "../../state/prefs";
import { announce } from "../../ui/a11y";
import { TableWrap } from "../../ui/TableWrap";
import { SetRow } from "./panel";

const ic = { className: "ic", strokeWidth: 1.5, "aria-hidden": true } as const;

/** The order the groups show in, as in the Keyboard mockup (settings.html). */
const ORDER: CommandGroup[] = ["General", "Run", "Results", "Go to", "Export", "Settings", "Engagements", "Saved filters"];

/** Keys that belong to a control rather than to a command, so no command lists them. They are
 *  built into the table, dialog, menu and inspector. `keys` are the keycaps shown, one list per
 *  alternative; `chords` are the same keys in the form commands use, so a command that takes one
 *  of them is reported as a conflict (SET-06). */
const BUILT_IN: { action: string; keys: string[][]; chords: string[] }[] = [
  { action: "Close a dialog, menu or the inspector", keys: [["Esc"]], chords: ["Escape"] },
  { action: "Move between rows of a results table", keys: [["↑"], ["↓"]], chords: ["ArrowUp", "ArrowDown"] },
  { action: "Go to the first or last row", keys: [["Home"], ["End"]], chords: ["Home", "End"] },
  { action: "Go up or down one page of rows", keys: [["PageUp"], ["PageDown"]], chords: ["PageUp", "PageDown"] },
  { action: "Open the highlighted row in the inspector", keys: [["Enter"]], chords: ["Enter"] },
  { action: "Check or uncheck the highlighted row", keys: [["Space"]], chords: ["Space"] },
  { action: "Check rows as you move", keys: [["Shift", "↑"], ["Shift", "↓"]], chords: ["Shift+ArrowUp", "Shift+ArrowDown"] },
  { action: "Check every row of the view", keys: [["Ctrl", "A"]], chords: ["Ctrl+A"] },
  { action: "Check a row without opening it", keys: [["Ctrl", "click"]], chords: [] },
  { action: "Zoom the app in and out", keys: [["Ctrl", "+"], ["Ctrl", "-"]], chords: [] },
];

/** Commands whose shortcut is one a control already uses. */
function builtInClashes(cmds: Command[]): [string, Command][] {
  const out: [string, Command][] = [];
  for (const b of BUILT_IN) {
    const mine = new Set(b.chords.map((c) => parseKeys(c)[0]));
    for (const c of cmds) if (c.keys && parseKeys(c.keys).length === 1 && mine.has(parseKeys(c.keys)[0])) out.push([b.action, c]);
  }
  return out;
}

/** `sep` is what a screen reader hears between the chords: "then" for a sequence, "or" for alternatives. */
function Caps({ chords, sep = "then" }: { chords: string[][]; sep?: "then" | "or" }) {
  return (
    <span className="row" style={{ gap: 6 }}>
      {chords.map((chord, i) => (
        <Fragment key={i}>
          {i > 0 && <span className="sr-only"> {sep} </span>}
          <span className="row" style={{ gap: 2 }}>
            {chord.map((k, n) => <span key={n} className="kbd">{k}</span>)}
          </span>
        </Fragment>
      ))}
    </span>
  );
}

// Settings → Keyboard (SET-06): every shortcut that is registered, grouped, with a warning when
// two commands share one, and the keys built into the controls. Rebinding is a later release (P1).
// Letter shortcuts can be turned off here, which WCAG 2.1.4 (Character Key Shortcuts) asks for.
export function KeyboardSection() {
  const all = useAllCommands();
  const plain = useSingleKeyShortcuts();
  const withKeys = all.filter((c) => c.keys);
  const conflicts = [...shortcutConflicts(all)];
  const clashes = builtInClashes(all);
  const groups = ORDER.map((g) => ({ group: g, cmds: withKeys.filter((c) => c.group === g) })).filter((g) => g.cmds.length > 0);
  // A group a later module adds still shows, after the known ones.
  for (const c of withKeys) if (!ORDER.includes(c.group) && !groups.some((g) => g.group === c.group)) groups.push({ group: c.group, cmds: withKeys.filter((x) => x.group === c.group) });

  return (
    <section className="panel">
      <div className="panel-head"><h2 className="panel-title">Keyboard</h2></div>
      <SetRow
        title="Single-key shortcuts"
        hintId="single-key-hint"
        hint="Shortcuts made of letters or symbols alone, such as G then L and /. Turn them off if they fire by accident, for example with speech input, a head pointer or a single switch. Shortcuts that use Ctrl or Alt stay on."
      >
        <input
          type="checkbox"
          className="switch"
          checked={plain}
          aria-label="Single-key shortcuts"
          aria-describedby="single-key-hint"
          onChange={(e) => {
            setSingleKeyShortcuts(e.target.checked);
            announce(e.target.checked ? "Single-key shortcuts are on." : "Single-key shortcuts are off. Shortcuts that use Ctrl or Alt still work.");
          }}
        />
      </SetRow>
      {(conflicts.length > 0 || clashes.length > 0) && (
        <div className="panel-body stack">
          {conflicts.map(([keys, cmds]) => (
            <div key={keys} className="callout callout-warn" role="group" aria-label="Shortcut conflict">
              <span><AlertTriangle {...ic} /></span>
              <div>
                <div className="callout-title">Shortcut conflict</div>
                <div className="muted">
                  {showKeys(cmds[0].keys ?? keys)} is set for both {cmds.map((c) => c.label).join(" and ")}. Only one of them runs.
                </div>
              </div>
            </div>
          ))}
          {clashes.map(([action, c]) => (
            <div key={`${action}-${c.id}`} className="callout callout-warn" role="group" aria-label="Shortcut conflict">
              <span><AlertTriangle {...ic} /></span>
              <div>
                <div className="callout-title">Shortcut conflict</div>
                <div className="muted">{showKeys(c.keys ?? "")} is set for {c.label}, and a control already uses it to {action.charAt(0).toLowerCase()}{action.slice(1)}.</div>
              </div>
            </div>
          ))}
        </div>
      )}
      <TableWrap label="Keyboard shortcuts">
        <table className="dt">
          <thead><tr><th>Action</th><th>Shortcut</th></tr></thead>
          {groups.map((g) => (
            <tbody key={g.group}>
              <tr><th scope="rowgroup" colSpan={2} className="muted">{g.group}</th></tr>
              {g.cmds.map((c) => (
                <tr key={c.id}>
                  <td>{c.group === "Go to" ? `Go to ${c.label}` : c.label}</td>
                  <td>
                    <span className="row" style={{ gap: 8 }}>
                      <Caps chords={keycaps(c.keys ?? "")} />
                      {!plain && isSingleKey(c.keys ?? "") && <span className="meta faint">Off</span>}
                    </span>
                  </td>
                </tr>
              ))}
            </tbody>
          ))}
          <tbody>
            <tr><th scope="rowgroup" colSpan={2} className="muted">In a control</th></tr>
            {BUILT_IN.map((b) => (
              <tr key={b.action}>
                <td>{b.action}</td>
                <td><Caps chords={b.keys} sep="or" /></td>
              </tr>
            ))}
          </tbody>
        </table>
      </TableWrap>
      <div className="panel-body">
        <p className="meta faint">Letter shortcuts such as G then L are ignored while you type in a field. Press the two keys within a second. Rebinding comes in a later release.</p>
      </div>
    </section>
  );
}

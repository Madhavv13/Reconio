import { Fragment } from "react";
import { AlertTriangle } from "lucide-react";
import { keycaps, shortcutConflicts, showKeys, useAllCommands, type CommandGroup } from "../../state/commands";
import { TableWrap } from "../../ui/TableWrap";

const ic = { className: "ic", strokeWidth: 1.5, "aria-hidden": true } as const;

/** The order the groups show in, as in the Keyboard mockup (settings.html). */
const ORDER: CommandGroup[] = ["General", "Run", "Results", "Go to", "Export", "Settings", "Engagements", "Saved filters"];

/** Keys that belong to a control rather than to a command, so no command lists them. They are
 *  built into the table, dialog, menu and inspector, and cannot clash with a shortcut. */
const BUILT_IN: { action: string; keys: string[][] }[] = [
  { action: "Close a dialog, menu or the inspector", keys: [["Esc"]] },
  { action: "Move between rows of a results table", keys: [["↑"], ["↓"]] },
  { action: "Open the highlighted row in the inspector", keys: [["Enter"]] },
  { action: "Zoom the app in and out", keys: [["Ctrl", "+"], ["Ctrl", "-"]] },
];

function Caps({ chords }: { chords: string[][] }) {
  return (
    <span className="row" style={{ gap: 6 }}>
      {chords.map((chord, i) => (
        <Fragment key={i}>
          {i > 0 && <span className="sr-only"> then </span>}
          <span className="row" style={{ gap: 2 }}>
            {chord.map((k, n) => <span key={n} className="kbd">{k}</span>)}
          </span>
        </Fragment>
      ))}
    </span>
  );
}

// Settings → Keyboard (SET-06): every shortcut that is registered, grouped, with a warning when
// two commands share one. Rebinding is a later release (P1).
export function KeyboardSection() {
  const all = useAllCommands();
  const withKeys = all.filter((c) => c.keys);
  const conflicts = [...shortcutConflicts(all)];
  const groups = ORDER.map((g) => ({ group: g, cmds: withKeys.filter((c) => c.group === g) })).filter((g) => g.cmds.length > 0);
  // A group a later module adds still shows, after the known ones.
  for (const c of withKeys) if (!ORDER.includes(c.group) && !groups.some((g) => g.group === c.group)) groups.push({ group: c.group, cmds: withKeys.filter((x) => x.group === c.group) });

  return (
    <section className="panel">
      <div className="panel-head"><h2 className="panel-title">Keyboard</h2></div>
      {conflicts.length > 0 && (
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
                  <td><Caps chords={keycaps(c.keys ?? "")} /></td>
                </tr>
              ))}
            </tbody>
          ))}
          <tbody>
            <tr><th scope="rowgroup" colSpan={2} className="muted">In a control</th></tr>
            {BUILT_IN.map((b) => (
              <tr key={b.action}>
                <td>{b.action}</td>
                <td><Caps chords={b.keys} /></td>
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

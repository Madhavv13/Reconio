import { AlertTriangle, FolderOpen } from "lucide-react";
import { useEngagement } from "../state/engagement";
import { asAppError, engagementRevealFolder } from "../ipc";
import { announce } from "../ui/a11y";

const ic = { className: "ic", strokeWidth: 1.5, "aria-hidden": true } as const;

/** NFR-R3: shown on every engagement screen when the database failed its integrity check after an
 *  unclean exit. The engagement is open read-only; this says what happened and how to recover. */
export function IntegrityBanner() {
  const { active } = useEngagement();
  const why = active?.integrity;
  if (!active || !why) return null;
  const copies = why.backups === 1 ? "1 copy" : `${why.backups} copies`;
  return (
    <section className="callout callout-err banner" aria-labelledby="integrity-title">
      <span><AlertTriangle {...ic} /></span>
      <div className="grow">
        <div className="callout-title" id="integrity-title">This engagement is read-only because its database may be damaged</div>
        <div className="muted">
          Reconio did not close this engagement properly last time, and a check of its database found a problem
          {why.detail ? <> (<span className="mono">{why.detail}</span>)</> : null}. You can still look at your results. Runs, scope changes and
          decisions are turned off so nothing makes it worse.
        </div>
        <div className="muted">
          To recover, close Reconio. In the engagement folder, replace <span className="mono">engagement.db</span> with the newest file
          from the <span className="mono">backups</span> folder ({why.backups ? `${copies} there` : "none there yet, so keep this folder as it is and ask for help"}),
          and delete <span className="mono">engagement.db-wal</span> and <span className="mono">engagement.db-shm</span> if they exist.
        </div>
      </div>
      <div className="callout-actions">
        <button
          type="button"
          className="btn btn-sm"
          onClick={() => {
            engagementRevealFolder(active.engagement.id).catch((e) => announce(asAppError(e).message));
          }}
        >
          <FolderOpen {...ic} />Open engagement folder
        </button>
      </div>
    </section>
  );
}

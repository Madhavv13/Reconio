import { useEffect, useState } from "react";
import { asAppError, thirdPartyList, thirdPartyPolicySet, type Policy, type ThirdPartyView } from "../../ipc";
import { Segmented } from "../../ui/Segmented";
import { announce } from "../../ui/a11y";
import { fmt } from "../../ui/format";

const WORD = { ask: "Ask", probe: "Probe", skip: "Skip" } as const;

// SCOPE-11, §12.4: what happens to hosts that point to a third party, for this engagement.
export function ThirdPartySettings({ onManage }: { onManage: () => void }) {
  const [v, setV] = useState<ThirdPartyView | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    thirdPartyList().then(setV).catch((e) => setError(asAppError(e).message));
  }, []);

  const save = async (policy: Policy, cdn: boolean) => {
    if (!v) return;
    setError(null);
    try {
      const p = await thirdPartyPolicySet({ policy, cdn_as_third_party: cdn });
      setV({ ...v, policy: p });
      announce(`Saved. ${p.cdn_as_third_party ? "CDN hosts are treated as third parties. " : ""}Hosts that point to a third party: ${WORD[p.policy]}. Applies from the next run.`);
    } catch (e) {
      setError(asAppError(e).message);
    }
  };

  const r = v?.remembered ?? [];
  const summary = r
    .slice(0, 3)
    .map((x) => `${x.value} ${x.decision === "probe" ? "probed" : "skipped"}`)
    .join(", ");
  return (
    <section className="panel" id="third-party" aria-labelledby="tp-settings">
      <div className="panel-head"><h2 className="panel-title" id="tp-settings">Third-party hosts</h2></div>
      {error && <div className="callout callout-err" role="alert" style={{ margin: "var(--space-3) var(--space-4) 0" }}><span>{error}</span></div>}
      <div className="set-row">
        <div className="set-text">
          <span className="body-strong" id="tp-l">Hosts that point to a third party</span>
          <span className="meta muted" id="tp-h">
            A host in scope by name whose CNAME points to a service such as Shopify or Zendesk. Ask holds it before the probe stage
            until you choose. Probe and Skip decide for every such host without asking. Applies from the next run.
          </span>
        </div>
        {v && (
          <Segmented
            label="Hosts that point to a third party"
            value={v.policy.policy}
            onChange={(p) => save(p, v.policy.cdn_as_third_party)}
            options={[
              { value: "ask", label: "Ask" },
              { value: "probe", label: "Probe" },
              { value: "skip", label: "Skip" },
            ]}
          />
        )}
      </div>
      <div className="set-row">
        <div className="set-text">
          <label className="body-strong" htmlFor="tp-cdn">Treat CDN hosts as third parties</label>
          <span className="meta muted" id="tp-cdn-h">
            Off: hosts behind a CDN such as CloudFront, Akamai or Cloudflare, or a cloud load balancer, are probed like any other.
            Turn on when the program excludes CDN-hosted assets.
          </span>
        </div>
        <input
          type="checkbox"
          className="switch"
          id="tp-cdn"
          aria-describedby="tp-cdn-h"
          checked={!!v?.policy.cdn_as_third_party}
          disabled={!v}
          onChange={(e) => v && save(v.policy.policy, e.target.checked)}
        />
      </div>
      <div className="set-row">
        <div className="set-text">
          <span className="body-strong">Remembered decisions</span>
          <span className="meta muted">
            {r.length
              ? `${fmt(r.length)} decision${r.length === 1 ? " applies" : "s apply"} automatically in later runs: ${summary}${r.length > 3 ? ", and more" : ""}.`
              : "None yet. Choices made with Remember for this engagement are listed here."}
          </span>
        </div>
        <button type="button" className="btn btn-sm" onClick={onManage}>Manage</button>
      </div>
    </section>
  );
}

// Accessibility check (WCAG 2.2 AA through WCAG2ICT; rules in ../../legal/01-accessibility-wcag.md).
//
// Renders the real React app against a fake Rust core (tests/a11y/mock.ts) in Microsoft Edge,
// walks every screen and dialog, and fails if any of these are found:
//   - an axe-core violation of WCAG 2.0, 2.1 or 2.2 level A or AA;
//   - content cut off or scrolling sideways at 720 x 450 (a 1440 x 900 window at 200% zoom);
//   - a keyboard path that does not work (menu, dialog, focus after a step or a delete).
// Screenshots of every state go to test-results/a11y/<viewport>/ for a visual check.
//
// Usage: npm run test:a11y            (needs Microsoft Edge or Google Chrome installed)
//        npm run test:a11y -- --only scope   (run scenarios whose name contains "scope")
import { mkdirSync, rmSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { createServer } from "vite";
import { chromium } from "playwright-core";
import { AxeBuilder } from "@axe-core/playwright";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const out = join(root, "test-results", "a11y");
const only = process.argv.includes("--only") ? process.argv[process.argv.indexOf("--only") + 1] : null;
const TAGS = ["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22a", "wcag22aa"];
const VIEWPORTS = [
  { label: "1440x900", width: 1440, height: 900 },
  { label: "720x450-zoom200", width: 720, height: 450 },
];

const failures = [];
const fail = (where, what) => failures.push(`${where}: ${what}`);

/** Elements that are cut off or scroll sideways. Wide data tables may scroll inside .table-wrap. */
async function clipped(page) {
  return page.evaluate(() => {
    const bad = [];
    const doc = document.documentElement;
    if (doc.scrollWidth > window.innerWidth + 1) bad.push(`page scrolls sideways (${doc.scrollWidth} > ${window.innerWidth})`);
    const sel = ".scrim, .scroll, .panel, .dialog, .bar, .sidebar, .set-row, .scope-row, .onb-card, .callout, .well, .pipebar";
    // Anything that sits partly off screen sideways (for example a dialog wider than the window).
    for (const el of document.querySelectorAll(".dialog, .panel, .bar, .sidebar, .menu, .pipebar")) {
      const r = el.getBoundingClientRect();
      if (r.width && (r.left < -1 || r.right > window.innerWidth + 1)) {
        bad.push(`.${el.className.toString().split(" ")[0]} runs off screen (${Math.round(r.left)} to ${Math.round(r.right)} of ${window.innerWidth})`);
      }
    }
    for (const el of document.querySelectorAll(sel)) {
      if (el.closest(".table-wrap") || el.closest(".preview")) continue;
      if (el.scrollWidth > el.clientWidth + 1) {
        const name = el.className.toString().split(" ").slice(0, 2).join(".");
        const text = (el.textContent ?? "").trim().slice(0, 40);
        bad.push(`.${name} is ${el.scrollWidth - el.clientWidth}px too wide ("${text}")`);
      }
    }
    return bad;
  });
}

async function scan(page, vp, name) {
  await page.waitForTimeout(350); // debounced previews (200 ms) and the GSAP thumb
  const where = `${vp.label} ${name}`;
  const r = await new AxeBuilder({ page }).withTags(TAGS).analyze();
  for (const v of r.violations) {
    for (const n of v.nodes) fail(where, `[${v.id}] ${v.help}: ${n.target.join(" ")}`);
  }
  if (vp.width < 1000) for (const c of await clipped(page)) fail(where, c);
  const dir = join(out, vp.label);
  mkdirSync(dir, { recursive: true });
  await page.screenshot({ path: join(dir, `${name}.png`) });
}

const activeIs = (page, js) => page.evaluate(js);
/** Waits up to 2 s for the focused element to match: focus that moves in the next frame. */
const focusMoves = (page, js) => page.waitForFunction(js, null, { timeout: 2000 }).then(() => true, () => false);
/** The host of a results row (Live hosts shows the URL, so its host is read from the URL). */
const sheetHost = async (_page, row) => {
  const t = ((await row.locator("td.host").textContent()) ?? "").trim();
  return t.includes("://") ? new URL(t).hostname : t;
};
const focusLost = (page) => activeIs(page, () => !document.activeElement || document.activeElement === document.body);
const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);
/** Waits up to 3 s for the clipboard to hold exactly `text`: a copy finishes after Rust answers. */
const clipIs = (page, text) => page.waitForFunction(async (t) => (await navigator.clipboard.readText()) === t, text, { timeout: 3000 }).then(() => true, () => false);

async function expect(where, cond, what) {
  if (!(await cond)) fail(where, what);
}

// ---------- keyboard helpers (NAV-02, NAV-03) ----------

const paletteDialog = (page) => page.getByRole("dialog", { name: "Command palette" });
const paletteField = (page) => page.getByRole("combobox", { name: "Command" });
/** The text of the option the palette field points at, and whether it is marked selected. */
const activeOption = (page) =>
  page.evaluate(() => {
    const c = document.querySelector('[role="combobox"]');
    const o = c && document.getElementById(c.getAttribute("aria-activedescendant") ?? "");
    return o ? { text: (o.textContent ?? "").replace(/\s+/g, " ").trim(), selected: o.getAttribute("aria-selected") === "true", disabled: o.getAttribute("aria-disabled") === "true" } : null;
  });
/** Opens the palette with Ctrl+K and returns how long it took, from the key to the first frame (the page's own marks). */
async function openPalette(page) {
  await page.evaluate(() => performance.clearMeasures("palette-open"));
  await page.keyboard.press("Control+K");
  await paletteDialog(page).waitFor();
  await page.waitForFunction(() => performance.getEntriesByName("palette-open").length > 0, null, { timeout: 2000 }).catch(() => {});
  return page.evaluate(() => performance.getEntriesByName("palette-open").at(-1)?.duration ?? null);
}
/** Waits for the announcer to say something that matches. */
const announced = (page, re) =>
  page.waitForFunction((src) => new RegExp(src).test(document.querySelector("#announcer")?.textContent ?? ""), re.source, { timeout: 3000 }).then(() => true, () => false);
/** The labels of every option in the palette, in order. */
const optionLabels = (page) => page.locator('[role="option"]').evaluateAll((els) => els.map((e) => (e.textContent ?? "").replace(/\s+/g, " ").trim()));

/** What the focused control is called, and whether it shows a focus ring: its own outline, or
 *  a ring on the field or control that wraps it (the kit draws one on .search and .seg). */
const focusInfo = (page) =>
  page.evaluate(async () => {
    const el = document.activeElement;
    if (!el || el === document.body) return { body: true, name: "the page body", ring: false };
    // The kit eases the focus styles in: read them once the transition has finished.
    getComputedStyle(el).borderTopColor;
    await Promise.all(el.getAnimations().map((a) => a.finished.catch(() => {})));
    const name = (el.getAttribute("aria-label") || el.labels?.[0]?.textContent || el.textContent || el.getAttribute("placeholder") || el.tagName).replace(/\s+/g, " ").trim().slice(0, 80);
    const outlined = (e) => { const c = getComputedStyle(e); return c.outlineStyle !== "none" && parseFloat(c.outlineWidth) > 0; };
    // A screen title takes focus when a screen opens; it is not a control and has no ring by design.
    // Text fields have no outline in the kit: focus turns the border accent and adds a glow (components.css).
    const probe = document.body.appendChild(document.createElement("i"));
    probe.style.color = "var(--accent)";
    const accent = getComputedStyle(probe).color;
    probe.remove();
    const field = el.matches(".input, .select, .textarea") && getComputedStyle(el).borderTopColor === accent && getComputedStyle(el).boxShadow !== "none";
    let ring = el.hasAttribute("data-screen-title") || field || el.matches(":focus-visible") && outlined(el);
    if (!ring) for (let p = el.parentElement, i = 0; p && i < 3; p = p.parentElement, i++) if (p.matches(".search, .seg, .check-row, label") && p.matches(":focus-within") && (outlined(p) || getComputedStyle(p).boxShadow !== "none")) ring = true;
    return { body: false, name, ring, tag: el.tagName.toLowerCase(), row: el.getAttribute("aria-rowindex"), cls: el.className?.toString?.() ?? "" };
  });

/** Tab (or Shift+Tab) until the focused control's name matches `re`, checking that every stop
 *  shows a focus ring and focus never falls to the page body. Returns false if not reached. */
async function tabTo(page, where, re, { max = 120, back = false, tag } = {}) {
  for (let i = 0; i <= max; i++) {
    const f = await focusInfo(page);
    if (!f.body && re.test(f.name) && (!tag || f.tag === tag)) return true;
    await page.keyboard.press(back ? "Shift+Tab" : "Tab");
    const g = await focusInfo(page);
    if (!g.body && !g.ring) fail(where, `no visible focus ring on "${g.name}" (${g.tag}.${g.cls.split(" ")[0]})`);
  }
  fail(where, `Tab never reached ${re} in ${max} presses`);
  return false;
}
/** Tab to a control and press a key on it (Enter by default). */
async function keyOn(page, where, re, key = "Enter", opts) {
  if (await tabTo(page, where, re, opts)) await page.keyboard.press(key);
}
const rowFocused = (page) => focusMoves(page, () => document.activeElement?.tagName === "TR" && document.activeElement.hasAttribute("aria-rowindex"));
/** NFR-A4: the glass surfaces are solid with reduced transparency, and translucent without it. */
async function checkTransparency(page, vp, reduced) {
  const w = `${vp.label} ${reduced ? "reduced" : "normal"} transparency`;
  await page.getByRole("heading", { name: "Results so far" }).waitFor();
  const alpha = (c) => {
    if (c.startsWith("rgba")) return parseFloat(c.split(",").pop());
    const m = /\/\s*([\d.]+)\s*\)/.exec(c);
    return m ? parseFloat(m[1]) : 1;
  };
  const surfaces = () =>
    page.evaluate(() => {
      // What the --ink-4 token paints, read from a probe so every colour syntax compares equal.
      const probe = document.createElement("div");
      probe.style.background = "var(--ink-4)";
      document.body.append(probe);
      const solid = getComputedStyle(probe).backgroundColor;
      probe.remove();
      const items = {};
      for (const sel of [".sidebar", ".pipebar"]) {
        const c = getComputedStyle(document.querySelector(sel));
        items[sel] = { filter: c.backdropFilter || c.webkitBackdropFilter || "none", color: c.backgroundColor, image: c.backgroundImage };
      }
      return { solid, items };
    });
  const dialog = async () => {
    await page.getByRole("button", { name: "Stop run 4" }).click();
    await page.getByRole("alertdialog", { name: "Stop run 4" }).waitFor();
    const r = await page.evaluate(() => {
      const d = getComputedStyle(document.querySelector(".dialog"));
      return { scrim: getComputedStyle(document.querySelector(".scrim")).backgroundColor, filter: d.backdropFilter || "none", image: d.backgroundImage };
    });
    await page.keyboard.press("Escape");
    await page.getByRole("alertdialog").waitFor({ state: "detached" });
    return r;
  };
  const hooked = () => page.evaluate(() => document.documentElement.dataset.reduceTransparency === "true");
  const g = await surfaces();
  const d = await dialog();
  if (reduced) {
    await expect(w, hooked(), "html has no data-reduce-transparency after the core reported the OS setting");
    for (const [sel, s] of Object.entries(g.items)) {
      await expect(w, Promise.resolve(s.filter === "none"), `${sel} still blurs the backdrop (${s.filter})`);
      await expect(w, Promise.resolve(s.image === "none" && s.color === g.solid), `${sel} is not the solid --ink-4 surface (${s.color}, ${s.image}; wanted ${g.solid})`);
    }
    await expect(w, Promise.resolve(alpha(d.scrim) === 1), `the dialog scrim is still see-through (${d.scrim})`);
    await expect(w, Promise.resolve(d.filter === "none" && d.image === "none"), `the dialog is still glass (${d.filter})`);
  } else {
    await expect(w, hooked().then((x) => !x), "data-reduce-transparency is set without the OS setting");
    for (const [sel, s] of Object.entries(g.items)) {
      await expect(w, Promise.resolve(/blur/.test(s.filter)), `control: ${sel} should blur the backdrop (${s.filter})`);
      await expect(w, Promise.resolve(alpha(s.color) < 1 || s.image !== "none"), `control: ${sel} should be translucent`);
    }
    await expect(w, Promise.resolve(alpha(d.scrim) < 1), `control: the dialog scrim should be see-through (${d.scrim})`);
    // A browser that implements the media feature gets the same result with no hook; ask Chromium for it.
    const cdp = await page.context().newCDPSession(page);
    const set = (value) => cdp.send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-reduced-transparency", value }] }).catch(() => {});
    await set("reduce");
    if (await page.evaluate(() => matchMedia("(prefers-reduced-transparency: reduce)").matches)) {
      const m = await surfaces();
      for (const [sel, s] of Object.entries(m.items)) {
        await expect(w, Promise.resolve(s.filter === "none" && s.color === m.solid), `${sel} is still glass under the prefers-reduced-transparency media query`);
      }
    }
    await set("no-preference");
  }
  await scan(page, vp, reduced ? "reduced-transparency" : "normal-transparency");
}

// ---------- scenarios ----------

const scenarios = [
  {
    name: "onboarding",
    state: "fresh",
    async run(page, vp) {
      await page.getByRole("button", { name: "Get started" }).waitFor();
      await scan(page, vp, "onb-1-welcome");
      await page.getByRole("button", { name: "Get started" }).press("Enter");
      await page.getByText("3 of 3 tools ready").waitFor();
      await expect(`${vp.label} onboarding`, focusLost(page).then((x) => !x), "focus fell to the page body after Get started");
      await scan(page, vp, "onb-2-tools");
      await page.getByRole("button", { name: "Continue" }).click();
      await page.getByRole("heading", { name: "API keys for passive sources" }).waitFor();
      await scan(page, vp, "onb-3-keys");
      await page.getByRole("button", { name: "Continue" }).click();
      await page.getByLabel("Name", { exact: true }).fill("acme.example");
      await page.getByLabel("In scope", { exact: true }).fill("acme.example\n*.acme.example\nhttps://portal.acme.example/login\nnot a host");
      await page.getByLabel("Out of scope", { exact: true }).fill("- *.legacy.acme.example");
      await page.getByText("Exclude it too").waitFor();
      await scan(page, vp, "onb-4-engagement");
      await page.getByRole("checkbox", { name: /I am authorized/ }).check();
      await page.getByRole("button", { name: "Create engagement" }).click();
      // J1 step 5: the user lands on the Pipeline screen.
      await page.getByRole("heading", { level: 1, name: "Pipeline" }).waitFor();
      await page.getByText("No runs yet").waitFor();
      await scan(page, vp, "pipeline-first");
      await page.getByRole("button", { name: /^Scope/ }).click();
      await page.getByRole("heading", { level: 1, name: "Scope" }).waitFor();
      await scan(page, vp, "scope-first");
    },
  },
  {
    name: "scope",
    state: "seeded",
    async run(page, vp) {
      await page.getByRole("heading", { level: 1, name: "Pipeline" }).waitFor();
      await page.getByRole("button", { name: /^Scope/ }).click();
      await page.getByRole("heading", { level: 1, name: "Scope" }).waitFor();
      await scan(page, vp, "scope");
      await page.getByLabel("Host, URL or IP to test").fill("www.acme.example");
      await page.getByText("Decided by").waitFor();
      await scan(page, vp, "scope-test");

      await page.getByRole("button", { name: "Add rule" }).focus();
      await page.keyboard.press("Enter");
      await page.getByRole("dialog", { name: "Add rule" }).waitFor();
      await page.getByLabel("Pattern").fill("*.shop.acme.example");
      await scan(page, vp, "dialog-add-rule");
      for (let i = 0; i < 12; i++) await page.keyboard.press("Tab");
      await expect(`${vp.label} add rule`, activeIs(page, () => !!document.activeElement?.closest(".dialog")), "Tab left the dialog");
      await page.keyboard.press("Escape");
      await expect(`${vp.label} add rule`, activeIs(page, () => document.activeElement?.textContent?.includes("Add rule")), "Esc did not return focus to Add rule");

      await page.getByRole("button", { name: "Bulk paste" }).click();
      await page.getByLabel("In-scope rules").fill("api.acme.example\n*.dev.acme.example");
      await page.getByText(/new in-scope rule/).waitFor();
      await scan(page, vp, "dialog-bulk-paste");
      await page.keyboard.press("Escape");

      // Deleting a rule removes the focused button; focus must stay on the screen.
      await page.getByRole("button", { name: "Remove status.acme.example" }).focus();
      await page.keyboard.press("Enter");
      await page.locator(".content").getByText("status.acme.example removed.").waitFor();
      // keepFocus() moves focus in the next frame: wait for it rather than a fixed delay.
      await expect(`${vp.label} delete rule`, focusMoves(page, () => !!document.activeElement && document.activeElement !== document.body), "focus fell to the page body after removing a rule");
    },
  },
  {
    name: "pipeline",
    state: "seeded",
    async run(page, vp) {
      await page.getByRole("heading", { level: 1, name: "Pipeline" }).waitFor();
      await page.getByText("Run 3, completed").waitFor();
      await scan(page, vp, "pipeline");
      await page.getByRole("group", { name: "Profile" }).getByRole("button", { name: "Passive only" }).click();
      await page.getByText("No HTTP request is sent to the target").first().waitFor();
      await scan(page, vp, "pipeline-passive");
    },
  },
  {
    name: "pipeline-run",
    state: "seeded",
    query: "&run=none",
    async run(page, vp) {
      await page.getByText("No runs yet").waitFor();
      await scan(page, vp, "pipeline-empty");
      // Ctrl+Enter starts the run, as the mockup shows.
      await page.keyboard.press("Control+Enter");
      await page.getByRole("heading", { name: "Results so far" }).waitFor();
      await page.getByText("Found 1,284 subdomains").waitFor();
      await expect(`${vp.label} start run`, focusLost(page).then((x) => !x), "focus fell to the page body after the run started");
      await scan(page, vp, "pipeline-running");
      const stop = page.getByRole("button", { name: "Stop run 4" });
      await stop.focus();
      await page.keyboard.press("Enter");
      await page.getByRole("alertdialog", { name: "Stop run 4" }).waitFor();
      await scan(page, vp, "dialog-stop");
      await page.keyboard.press("Escape");
      await expect(`${vp.label} stop dialog`, activeIs(page, () => document.activeElement?.getAttribute("aria-label") === "Stop run 4"), "Esc did not return focus to the Stop button");
      await stop.click();
      await page.getByRole("alertdialog").getByRole("button", { name: "Stop run" }).click();
      await page.locator(".pipe-count").getByText("Stopping").waitFor();
      await expect(`${vp.label} stop run`, focusLost(page).then((x) => !x), "focus fell to the page body after Stop");
    },
  },
  {
    name: "pipeline-running",
    state: "seeded",
    query: "&run=running",
    async run(page, vp) {
      await page.getByRole("heading", { name: "Results so far" }).waitFor();
      await page.getByText("Probe chunk 3 failed").waitFor();
      await scan(page, vp, "pipeline-running-reopened");
      // The pipeline bar stays on every screen while the run is going.
      await page.getByRole("button", { name: /^Scope/ }).click();
      await page.getByRole("heading", { level: 1, name: "Scope" }).waitFor();
      await page.getByRole("region", { name: "Pipeline" }).waitFor();
      await scan(page, vp, "scope-with-pipebar");
    },
  },
  {
    name: "pipeline-interrupted",
    state: "seeded",
    query: "&run=interrupted",
    async run(page, vp) {
      // J3: the interrupted run asks to be resumed or discarded on launch.
      await page.getByRole("alertdialog", { name: "Run 4 was interrupted" }).waitFor();
      await scan(page, vp, "dialog-interrupted");
      await page.getByRole("button", { name: "Decide later" }).click();
      await expect(`${vp.label} decide later`, focusLost(page).then((x) => !x), "focus fell to the page body after Decide later");
      await page.getByText("Run interrupted at").waitFor();
      await scan(page, vp, "pipeline-interrupted");
      await page.locator(".banner").getByRole("button", { name: "Discard the rest" }).click();
      await page.getByRole("alertdialog", { name: "Discard the rest of run 4" }).waitFor();
      await scan(page, vp, "dialog-discard");
      await page.keyboard.press("Escape");
      await expect(`${vp.label} discard dialog`, activeIs(page, () => document.activeElement?.textContent === "Discard the rest"), "Esc did not return focus to Discard the rest");
      await page.locator(".banner").getByRole("button", { name: "Resume run" }).click();
      await page.getByRole("heading", { name: "Results so far" }).waitFor();
      await expect(`${vp.label} resume`, focusLost(page).then((x) => !x), "focus fell to the page body after Resume");
    },
  },
  {
    name: "pipeline-pause",
    state: "seeded",
    query: "&run=running",
    async run(page, vp) {
      await page.getByRole("heading", { name: "Results so far" }).waitFor();
      // RUN-09: Skip removes the failed-chunk banner; focus stays on the screen.
      await page.getByText("Probe chunk 3 of 10 failed").waitFor();
      await page.locator(".banner").getByRole("button", { name: "Skip" }).click();
      await page.getByText("Probe chunk 3 of 10 failed").waitFor({ state: "detached" });
      await expect(`${vp.label} skip chunk`, focusLost(page).then((x) => !x), "focus fell to the page body after Skip");
      // RUN-06: Pause, then the paused state with Resume on the pipeline bar.
      await page.getByRole("button", { name: "Pause run 4" }).click();
      await page.getByText("Run 4 is paused").waitFor();
      await scan(page, vp, "pipeline-paused");
      await page.getByRole("region", { name: "Pipeline" }).getByRole("button", { name: "Resume" }).click();
      await page.getByText("Run 4 is paused").waitFor({ state: "detached" });
    },
  },
  {
    name: "pipeline-queued",
    state: "seeded",
    query: "&run=queued",
    async run(page, vp) {
      await page.getByText("Run 4 is queued, position 1").waitFor();
      await scan(page, vp, "pipeline-queued");
    },
  },
  {
    name: "run-details",
    state: "seeded",
    query: "&run=running",
    async run(page, vp) {
      await page.getByRole("heading", { name: "Results so far" }).waitFor();
      await page.getByRole("button", { name: "Run details" }).click();
      await page.getByRole("heading", { level: 1, name: "Run details" }).waitFor();
      await page.getByText("Exact arguments").waitFor();
      await scan(page, vp, "run-details");
      await page.getByRole("group", { name: "Stage" }).getByRole("button", { name: "Resolve" }).click();
      await page.getByRole("heading", { name: "Resolve chunks" }).waitFor();
      await page.getByRole("button", { name: "Back to pipeline" }).click();
      await page.getByRole("heading", { level: 1, name: "Pipeline" }).waitFor();
    },
  },
  {
    name: "results",
    state: "seeded",
    async run(page, vp) {
      const where = `${vp.label} results`;
      await page.getByRole("navigation", { name: "Main" }).getByRole("button", { name: /^Subdomains/ }).click();
      await page.getByRole("heading", { level: 1, name: "Subdomains" }).waitFor();
      // Rows are virtualized: wait for the first data row, not a host further down.
      await page.locator('tr[aria-rowindex="2"] td.host').getByText("admin-1.acme.example").waitFor();
      await scan(page, vp, "subdomains");
      // Sorting by keyboard: Enter on a header button sorts and keeps focus on it.
      const first = page.getByRole("button", { name: "First seen", exact: true });
      await first.focus();
      await page.keyboard.press("Enter");
      await expect(where, page.locator("th[aria-sort=ascending]").textContent().then((t) => t?.includes("First seen")), "First seen is not marked ascending");
      await page.keyboard.press("Enter");
      await expect(where, page.locator("th[aria-sort=descending]").textContent().then((t) => t?.includes("First seen")), "First seen is not marked descending");
      await expect(where, activeIs(page, () => document.activeElement?.classList.contains("th-sort")), "focus left the sort button");

      await page.getByRole("navigation", { name: "Main" }).getByRole("button", { name: /^Resolved/ }).click();
      await page.getByRole("heading", { level: 1, name: "Resolved" }).waitFor();
      await page.locator('tr[aria-rowindex="2"] td.host').waitFor();
      await scan(page, vp, "resolved");

      await page.getByRole("navigation", { name: "Main" }).getByRole("button", { name: /^Live hosts/ }).click();
      await page.getByRole("heading", { level: 1, name: "Live hosts" }).waitFor();
      await page.locator('tr[aria-rowindex="2"] td.host').waitFor();
      await scan(page, vp, "live");
      await page.getByRole("button", { name: "Status", exact: true }).click();
      await page.locator("th[aria-sort=ascending]").waitFor();
      // RES-03: scrolling to the end loads the last page; the last row knows its place.
      const total = Number(await page.locator("table.dt").getAttribute("aria-rowcount"));
      await page.locator(".scroll.table-view").evaluate((el) => el.scrollTo({ top: el.scrollHeight }));
      await page.locator(`tr[aria-rowindex="${total}"] td.host`).waitFor();
      await scan(page, vp, "live-end");
    },
  },
  {
    name: "results-filter",
    state: "seeded",
    async run(page, vp) {
      const where = `${vp.label} results-filter`;
      await page.getByRole("navigation", { name: "Main" }).getByRole("button", { name: /^Live hosts/ }).click();
      await page.getByRole("heading", { level: 1, name: "Live hosts" }).waitFor();
      await page.locator('tr[aria-rowindex="2"] td.host').waitFor();
      const count = page.locator("header.bar .count");
      const q = page.getByRole("searchbox", { name: "Filter query" }).or(page.getByRole("textbox", { name: "Filter query" }));
      // "/" jumps to the filter from anywhere that isn't a text field.
      await page.locator("h1").focus();
      await page.keyboard.press("/");
      await expect(where, activeIs(page, () => document.activeElement?.getAttribute("aria-label") === "Filter query"), '"/" did not focus the filter');
      await page.keyboard.type("status:2xx tech:nginx");
      await count.getByText(/ of /).waitFor();
      await scan(page, vp, "live-filtered");

      // RES-04: an error shows where and what, and the last valid rows stay.
      const before = await count.textContent();
      await q.fill("status:2xx tech:nginx status:abc");
      await page.keyboard.press("Enter");
      await page.locator(".filter-error").getByText(/Character 30/).waitFor();
      await expect(where, q.getAttribute("aria-invalid").then((v) => v === "true"), "the filter field is not marked invalid");
      await expect(where, count.textContent().then((t) => t === before), "the previous result did not stay on screen");
      await expect(where, page.locator('tr[aria-rowindex="2"] td.host').isVisible(), "rows disappeared on a filter error");
      await scan(page, vp, "live-filter-error");

      // Escape clears the filter; the chips edit the status term by keyboard.
      await page.keyboard.press("Escape");
      await page.locator(".filter-error").waitFor({ state: "detached" });
      await count.getByText(/ of /).waitFor({ state: "detached" });
      const chip = page.getByRole("group", { name: "Status class" }).getByRole("button", { name: "4xx" });
      await chip.focus();
      await page.keyboard.press("Space");
      await expect(where, chip.getAttribute("aria-pressed").then((v) => v === "true"), "the 4xx chip is not pressed");
      await expect(where, q.inputValue().then((v) => v === "status:4xx"), "the chip did not write status:4xx");
      await count.getByText(/ of /).waitFor();
      await page.keyboard.press("Enter");
      await count.getByText(/ of /).waitFor({ state: "detached" });

      // A filter that keeps nothing says so and offers to clear it.
      await q.fill("zzzz-nothing-matches");
      await page.getByText("No rows match this filter").waitFor();
      await scan(page, vp, "live-filter-none");
      await page.getByRole("button", { name: "Clear filter" }).click();
      await page.locator('tr[aria-rowindex="2"] td.host').waitFor();
      await expect(where, q.inputValue().then((v) => v === ""), "Clear filter left text in the field");

      // Each view keeps its own filter for the session.
      await page.getByRole("navigation", { name: "Main" }).getByRole("button", { name: /^Subdomains/ }).click();
      await page.getByRole("heading", { level: 1, name: "Subdomains" }).waitFor();
      await q.fill("source:github");
      await count.getByText(/ of /).waitFor();
      await scan(page, vp, "subdomains-filtered");
      await page.getByRole("navigation", { name: "Main" }).getByRole("button", { name: /^Resolved/ }).click();
      await page.getByRole("heading", { level: 1, name: "Resolved" }).waitFor();
      await expect(where, q.inputValue().then((v) => v === ""), "Resolved took the Subdomains filter");
      await page.getByRole("navigation", { name: "Main" }).getByRole("button", { name: /^Subdomains/ }).click();
      await count.getByText(/ of /).waitFor();
    },
  },
  {
    name: "results-inspector",
    state: "seeded",
    async run(page, vp) {
      const where = `${vp.label} results-inspector`;
      const nav = (name) => page.getByRole("navigation", { name: "Main" }).getByRole("button", { name });
      const sheet = page.getByRole("complementary", { name: "Inspector" });
      const q = page.getByRole("searchbox", { name: "Filter query" }).or(page.getByRole("textbox", { name: "Filter query" }));
      await nav(/^Live hosts/).click();
      await page.getByRole("heading", { level: 1, name: "Live hosts" }).waitFor();
      const row = (n) => page.locator(`tr[aria-rowindex="${n}"]`);
      await row(2).locator("td.host").waitFor();

      // RES-06: a click opens the host in the inspector and marks its row.
      const wide = vp.width >= 1000;
      const host2 = await sheetHost(page, row(2));
      await row(2).click();
      await sheet.getByRole("heading", { level: 2, name: host2 }).waitFor();
      await sheet.getByRole("heading", { name: "DNS records" }).waitFor();
      if (wide) await expect(where, row(2).getAttribute("aria-selected").then((v) => v === "true"), "the clicked row is not selected");
      // Narrow: the inspector replaces the table, so focus moves into it.
      else await expect(where, focusMoves(page, () => document.activeElement?.classList.contains("insp-title")), "focus did not move into the inspector");
      await scan(page, vp, "live-inspector");

      // The arrow keys move between rows (and the inspector follows while open); Enter moves
      // into the sheet; Escape closes it and returns to the row.
      if (wide) await row(2).focus();
      else {
        await page.keyboard.press("Escape");
        await sheet.waitFor({ state: "detached" });
        await expect(where, focusMoves(page, () => document.activeElement?.getAttribute("aria-rowindex") === "2"), "Escape did not return focus to the row");
      }
      await page.keyboard.press("ArrowDown");
      const host3 = await sheetHost(page, row(3));
      if (wide) await sheet.getByRole("heading", { level: 2, name: host3 }).waitFor();
      await expect(where, focusMoves(page, () => document.activeElement?.getAttribute("aria-rowindex") === "3"), "focus did not move to the next row");
      await page.keyboard.press("Enter");
      await sheet.getByRole("heading", { level: 2, name: host3 }).waitFor();
      await expect(where, focusMoves(page, () => document.activeElement?.classList.contains("insp-title")), "Enter did not move focus into the inspector");
      await page.keyboard.press("Escape");
      await sheet.waitFor({ state: "detached" });
      await expect(where, focusMoves(page, () => document.activeElement?.getAttribute("aria-rowindex") === "3"), "Escape did not return focus to the row");

      // A host on two ports shows both responses, every technology and its own Open button.
      await q.fill("host:auth-1.acme.example");
      await page.locator("header.bar .count").getByText(/ of /).waitFor();
      await row(2).click();
      await sheet.getByRole("heading", { name: "HTTP responses (2)" }).waitFor();
      await sheet.getByRole("button", { name: "Open in browser: https://auth-1.acme.example:8443" }).click();
      await scan(page, vp, "live-inspector-ports");

      // Show in Resolved opens that view filtered to the host.
      await sheet.getByRole("button", { name: "Show in Resolved" }).click();
      await page.getByRole("heading", { level: 1, name: "Resolved" }).waitFor();
      await expect(where, q.inputValue().then((v) => v === "host:auth-1.acme.example"), "Show in Resolved did not filter to the host");
      await row(2).locator("td.host").getByText("auth-1.acme.example").waitFor();

      // A third-party host shows its CNAME chain and who decided.
      await nav(/^Subdomains/).click();
      await page.getByRole("heading", { level: 1, name: "Subdomains" }).waitFor();
      await q.fill("host:shop.acme.example");
      await page.locator("header.bar .count").getByText(/ of /).waitFor();
      await row(2).click();
      await sheet.getByRole("heading", { name: "Third party" }).waitFor();
      await sheet.getByText("Decided by").waitFor();
      await scan(page, vp, "subdomains-inspector-third-party");
      await sheet.getByRole("button", { name: "Close inspector" }).click();
      await sheet.waitFor({ state: "detached" });
    },
  },
  {
    // RES-08: checked rows are separate from the row open in the inspector; copy builds its text in Rust.
    name: "results-select",
    state: "seeded",
    async run(page, vp) {
      const where = `${vp.label} results-select`;
      const nav = (name) => page.getByRole("navigation", { name: "Main" }).getByRole("button", { name });
      const sheet = page.getByRole("complementary", { name: "Inspector" });
      const row = (n) => page.locator(`tr[aria-rowindex="${n}"]`);
      const info = page.locator(".sel-info");
      const sel = (text) => page.locator(".sel-info", { hasText: new RegExp(`^${text}$`) });
      const count = page.locator("header.bar .count");
      const q = page.getByRole("textbox", { name: "Filter query" });
      const hostOf = async (n) => ((await row(n).locator("td.host").textContent()) ?? "").trim();
      const sorted = (list) => [...list].sort().join("\n");
      const header = page.getByRole("checkbox", { name: /^Select all/ });

      await nav(/^Subdomains/).click();
      await page.getByRole("heading", { level: 1, name: "Subdomains" }).waitFor();
      await row(2).locator("td.host").waitFor();
      const h = [];
      for (let n = 2; n <= 6; n++) h[n] = await hostOf(n);

      // The mouse: tick two rows. Ticking never opens the inspector.
      await row(2).getByRole("checkbox").check();
      await row(3).getByRole("checkbox").check();
      await sel("2 selected").waitFor();
      await expect(where, sheet.count().then((n) => n === 0), "ticking a row opened the inspector");
      await expect(where, row(2).getAttribute("data-checked").then((v) => v === "true"), "a ticked row is not marked");
      await expect(where, header.evaluate((el) => el.indeterminate && !el.checked), "the header checkbox is not in the mixed state");
      await scan(page, vp, "subdomains-checked");
      await page.getByRole("button", { name: "Copy hosts" }).click();
      await expect(where, clipIs(page, sorted([h[2], h[3]])), "Copy hosts did not copy the two ticked hosts");
      await sel("2 hosts copied").waitFor();

      // The keyboard: Space ticks the focused row, Shift and an arrow key extends it.
      await row(5).focus();
      await page.keyboard.press("Space");
      await sel("3 selected").waitFor();
      await page.keyboard.press("Shift+ArrowDown");
      await sel("4 selected").waitFor();
      await expect(where, focusMoves(page, () => document.activeElement?.getAttribute("aria-rowindex") === "6"), "Shift+Down did not move to the next row");
      await expect(where, row(6).getByRole("checkbox").isChecked(), "Shift+Down did not tick the row it reached");
      await expect(where, sheet.count().then((n) => n === 0), "Space or Shift+Down opened the inspector");
      // The shortcut copies the first kind of the view.
      await page.keyboard.press("Control+Shift+C");
      await expect(where, clipIs(page, sorted([h[2], h[3], h[5], h[6]])), "Ctrl+Shift+C did not copy the four ticked hosts");
      // Escape clears the ticks when no inspector is open.
      await page.keyboard.press("Escape");
      await info.waitFor({ state: "detached" });

      // Select all covers every row the filter keeps, loaded or not.
      await header.check();
      await sel("1,284 selected").waitFor();
      await expect(where, header.isChecked(), "select all did not tick the header");
      await row(2).getByRole("checkbox").uncheck();
      await sel("1,283 selected").waitFor();
      await expect(where, header.evaluate((el) => el.indeterminate), "unticking one row did not give the header a dash");
      await page.keyboard.press("Control+Shift+C");
      await expect(
        where,
        page.waitForFunction(async (host) => {
          const lines = (await navigator.clipboard.readText()).split("\n");
          return lines.length === 1283 && !lines.includes(host);
        }, h[2], { timeout: 3000 }).then(() => true, () => false),
        "copying after select all and one untick did not give 1,283 hosts without the unticked one",
      );
      await scan(page, vp, "subdomains-select-all");
      // Clear: focus must not fall to the page body.
      await page.getByRole("button", { name: "Clear selection" }).click();
      await info.waitFor({ state: "detached" });
      await expect(where, focusLost(page).then((x) => !x), "focus fell to the page body after Clear");

      // A new filter drops the ticks; select all then means the filtered rows only.
      await row(2).getByRole("checkbox").check();
      await sel("1 selected").waitFor();
      await q.fill("source:github");
      await q.press("Enter");
      await count.getByText(/ of /).waitFor();
      await info.waitFor({ state: "detached" });
      const kept = Number(((await count.textContent()) ?? "").split(" of ")[0].replace(/,/g, ""));
      await header.check();
      await sel(`${kept.toLocaleString("en-US")} selected`).waitFor();
      await page.getByRole("button", { name: "Copy hosts" }).click();
      await expect(
        where,
        page.waitForFunction(async (n) => (await navigator.clipboard.readText()).split("\n").length === n, kept, { timeout: 3000 }).then(() => true, () => false),
        "select all under a filter did not copy exactly the filtered rows",
      );
      await q.fill("");
      await q.press("Enter");
      await count.getByText(/ of /).waitFor({ state: "detached" });

      // Resolved offers hosts and IP addresses in a menu.
      await nav(/^Resolved/).click();
      await page.getByRole("heading", { level: 1, name: "Resolved" }).waitFor();
      await row(2).locator("td.host").waitFor();
      await row(2).getByRole("checkbox").check();
      await row(3).getByRole("checkbox").check();
      const copy = page.getByRole("button", { name: "Copy", exact: true });
      await copy.click();
      const menu = page.getByRole("group", { name: "Copy checked rows" });
      await scan(page, vp, "resolved-copy-menu");
      await menu.getByRole("button", { name: "Copy IP addresses" }).click();
      await expect(
        where,
        page.waitForFunction(async () => {
          const lines = (await navigator.clipboard.readText()).split("\n");
          return lines.length >= 2 && lines.every((l) => /^[0-9a-f:.]+$/i.test(l));
        }, null, { timeout: 3000 }).then(() => true, () => false),
        "Copy IP addresses did not copy addresses",
      );
      await expect(where, activeIs(page, () => document.activeElement?.textContent?.trim() === "Copy"), "focus did not return to the Copy button");

      // Live hosts: the inspector row and the ticked rows are different things; Ctrl+O opens a URL.
      await nav(/^Live hosts/).click();
      await page.getByRole("heading", { level: 1, name: "Live hosts" }).waitFor();
      await row(2).locator("td.host").waitFor();
      await row(4).getByRole("checkbox").check();
      await row(3).focus();
      await page.keyboard.press("Control+o");
      await page.locator("#announcer").getByText(/^Opened https:\/\/.+ in your browser\.$/).waitFor();
      if (vp.width >= 1000) {
        await row(2).click();
        await sheet.getByRole("heading", { level: 2 }).first().waitFor();
        await expect(where, row(2).getAttribute("aria-selected").then((v) => v === "true"), "the clicked row is not open in the inspector");
        await expect(where, row(2).getAttribute("data-checked").then((v) => v === null), "opening a row in the inspector ticked it");
        await expect(where, row(4).getAttribute("aria-selected").then((v) => v === "false"), "a ticked row opened in the inspector");
        await expect(where, row(4).getAttribute("data-checked").then((v) => v === "true"), "opening another row unticked the ticked row");
        await scan(page, vp, "live-checked-and-inspected");
      }
    },
  },
  {
    // RES-05: save a filter, apply it, delete it.
    name: "results-saved",
    state: "seeded",
    async run(page, vp) {
      const where = `${vp.label} results-saved`;
      const nav = (name) => page.getByRole("navigation", { name: "Main" }).getByRole("button", { name });
      const row = (n) => page.locator(`tr[aria-rowindex="${n}"]`);
      const count = page.locator("header.bar .count");
      const q = page.getByRole("textbox", { name: "Filter query" });
      const button = page.getByRole("button", { name: "Saved filters" });
      const panel = page.getByRole("group", { name: "Saved filters" });
      const onButton = () => activeIs(page, () => document.activeElement?.textContent?.includes("Saved filters") === true);

      await nav(/^Live hosts/).click();
      await page.getByRole("heading", { level: 1, name: "Live hosts" }).waitFor();
      await row(2).locator("td.host").waitFor();

      // Nothing saved and no filter: the menu says so and Save is off.
      await button.click();
      await panel.getByText("No saved filters in this view yet.").waitFor();
      await expect(where, panel.getByRole("button", { name: "Save current filter" }).isDisabled(), "Save current filter is on with no filter");
      await expect(where, button.getAttribute("aria-expanded").then((v) => v === "true"), "the button does not say the menu is open");
      await scan(page, vp, "live-saved-empty");
      await page.keyboard.press("Escape");
      await panel.waitFor({ state: "detached" });
      await expect(where, onButton(), "Esc did not return focus to Saved filters");

      // Save the current filter under a name.
      await q.fill("status:2xx tech:nginx");
      await q.press("Enter");
      await count.getByText(/ of /).waitFor();
      await button.click();
      await panel.getByRole("button", { name: "Save current filter" }).click();
      const dialog = page.getByRole("dialog", { name: "Save filter" });
      await dialog.waitFor();
      await expect(where, dialog.getByRole("button", { name: "Save filter" }).isDisabled(), "Save filter is on with no name");
      await scan(page, vp, "dialog-save-filter");
      await dialog.getByLabel("Name").fill("Nginx 2xx");
      await dialog.getByLabel("Name").press("Enter");
      await dialog.waitFor({ state: "detached" });
      await expect(where, focusMoves(page, () => document.activeElement?.textContent?.includes("Saved filters") === true), "focus did not return to Saved filters after saving");

      // A name that is taken (ignoring case) is refused where the user is looking.
      await button.click();
      await panel.getByRole("button", { name: "Save current filter" }).click();
      await dialog.getByLabel("Name").fill("nginx 2XX");
      await dialog.getByRole("button", { name: "Save filter" }).click();
      await dialog.getByRole("alert").getByText(/already exists/).waitFor();
      await expect(where, dialog.getByLabel("Name").getAttribute("aria-invalid").then((v) => v === "true"), "the name field is not marked invalid");
      await scan(page, vp, "dialog-save-filter-error");
      await dialog.getByRole("button", { name: "Cancel" }).click();
      await dialog.waitFor({ state: "detached" });

      // Apply it again after clearing the filter.
      await q.fill("");
      await q.press("Enter");
      await count.getByText(/ of /).waitFor({ state: "detached" });
      await button.click();
      await scan(page, vp, "live-saved-menu");
      await panel.getByRole("button", { name: /^Nginx 2xx/ }).click();
      await panel.waitFor({ state: "detached" });
      await expect(where, q.inputValue().then((v) => v === "status:2xx tech:nginx"), "the saved filter was not applied");
      await count.getByText(/ of /).waitFor();
      await expect(where, onButton(), "focus did not return to Saved filters after applying");

      // Delete it: the menu is empty again and focus stays on the button.
      await button.click();
      await panel.getByRole("button", { name: "Delete saved filter Nginx 2xx" }).click();
      await panel.waitFor({ state: "detached" });
      await expect(where, onButton(), "focus did not return to Saved filters after deleting");
      await button.click();
      await panel.getByText("No saved filters in this view yet.").waitFor();
      await page.keyboard.press("Escape");
    },
  },
  {
    // RES-02: show, hide, reorder and resize columns; the layout is kept for the view.
    name: "results-columns",
    state: "seeded",
    async run(page, vp) {
      const where = `${vp.label} results-columns`;
      const nav = (name) => page.getByRole("navigation", { name: "Main" }).getByRole("button", { name });
      const row = (n) => page.locator(`tr[aria-rowindex="${n}"]`);
      const heads = () => page.locator("thead th:not(.check-col):not(.fill)").evaluateAll((els) => els.map((e) => (e.textContent ?? "").trim()));
      const button = page.getByRole("button", { name: "Columns", exact: true });
      const panel = page.getByRole("group", { name: "Columns" });
      const sep = page.getByRole("separator", { name: "Resize Host column" });
      const widthOf = (loc) => loc.evaluate((el) => Math.round(el.parentElement.getBoundingClientRect().width));

      await nav(/^Subdomains/).click();
      await page.getByRole("heading", { level: 1, name: "Subdomains" }).waitFor();
      await row(2).locator("td.host").waitFor();
      await expect(where, heads().then((h) => same(h, ["Host", "Sources", "Resolved", "First seen", "Last seen", "Notes"])), "the default columns are wrong");

      await button.click();
      await expect(where, panel.getByRole("checkbox", { name: "Host" }).isDisabled(), "the host column can be hidden");
      await scan(page, vp, "subdomains-columns-menu");
      // Hide a column with the keyboard.
      await panel.getByRole("checkbox", { name: "Sources" }).focus();
      await page.keyboard.press("Space");
      await expect(where, heads().then((h) => same(h, ["Host", "Resolved", "First seen", "Last seen", "Notes"])), "unticking Sources did not hide the column");
      // Move Last seen before First seen; focus stays on the button used.
      await panel.getByRole("button", { name: "Move Last seen up" }).click();
      await expect(where, heads().then((h) => same(h, ["Host", "Resolved", "Last seen", "First seen", "Notes"])), "Move Last seen up did not reorder");
      await expect(where, activeIs(page, () => document.activeElement?.getAttribute("aria-label") === "Move Last seen up"), "focus left the Move up button");
      // A column that reaches the top: its Move up button turns off, so focus passes to Move down.
      await panel.getByRole("button", { name: "Move Sources up" }).click();
      await expect(where, activeIs(page, () => document.activeElement?.getAttribute("aria-label") === "Move Sources down"), "focus was lost when Move Sources up turned off");
      await expect(where, heads().then((h) => same(h, ["Host", "Resolved", "Last seen", "First seen", "Notes"])), "moving a hidden column changed the visible order");
      await page.keyboard.press("Escape");
      await panel.waitFor({ state: "detached" });
      await expect(where, activeIs(page, () => document.activeElement?.getAttribute("aria-label") === "Columns"), "Esc did not return focus to Columns");

      // Resize with the keyboard: Left and Right, Shift for bigger steps, Home and End.
      const w0 = Number(await sep.getAttribute("aria-valuenow"));
      await sep.focus();
      for (let i = 0; i < 3; i++) await page.keyboard.press("ArrowRight");
      await expect(where, sep.getAttribute("aria-valuenow").then((v) => Number(v) === w0 + 30), "ArrowRight did not widen the column by 10 px each");
      await expect(where, widthOf(sep).then((w) => Math.abs(w - (w0 + 30)) <= 1), "the header cell is not as wide as aria-valuenow says");
      await page.keyboard.press("Shift+ArrowLeft");
      await expect(where, sep.getAttribute("aria-valuenow").then((v) => Number(v) === w0 - 20), "Shift+ArrowLeft did not narrow the column by 50 px");
      await page.keyboard.press("Home");
      await expect(where, sep.getAttribute("aria-valuenow").then((v) => Number(v) === 80), "Home did not set the narrowest width");
      await expect(where, sep.getAttribute("aria-valuemax").then((v) => Number(v) === 800), "the separator does not give its largest width");
      await scan(page, vp, "subdomains-resize-focus");
      // The pointer: drag the edge 100 px to the right.
      const box = await sep.boundingBox();
      await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
      await page.mouse.down();
      await page.mouse.move(box.x + box.width / 2 + 100, box.y + box.height / 2, { steps: 4 });
      await page.mouse.up();
      await expect(where, sep.getAttribute("aria-valuenow").then((v) => Math.abs(Number(v) - 180) <= 1), "dragging 100 px did not widen the column by 100 px");
      // Double click puts the column back to its own width.
      await sep.dblclick();
      await expect(where, sep.getAttribute("aria-valuenow").then((v) => Number(v) === w0), "double click did not reset the width");
      await page.keyboard.press("ArrowRight");
      await page.keyboard.press("ArrowRight");

      // The layout is kept for the view: leave and come back.
      await nav(/^Resolved/).click();
      await page.getByRole("heading", { level: 1, name: "Resolved" }).waitFor();
      await row(2).locator("td.host").waitFor();
      await expect(where, heads().then((h) => same(h, ["Host", "A", "AAAA", "CNAME", "Records", "First seen", "Notes"])), "Resolved took the Subdomains layout");
      await nav(/^Subdomains/).click();
      await page.getByRole("heading", { level: 1, name: "Subdomains" }).waitFor();
      await row(2).locator("td.host").waitFor();
      await expect(where, heads().then((h) => same(h, ["Host", "Resolved", "Last seen", "First seen", "Notes"])), "the column layout was not kept");
      await expect(where, sep.getAttribute("aria-valuenow").then((v) => Number(v) === w0 + 20), "the column width was not kept");

      // Reset brings every column back.
      await button.click();
      await panel.getByRole("button", { name: "Reset columns" }).click();
      await expect(where, heads().then((h) => same(h, ["Host", "Sources", "Resolved", "First seen", "Last seen", "Notes"])), "Reset columns did not restore the default");
      await expect(where, sep.getAttribute("aria-valuenow").then((v) => Number(v) === w0), "Reset columns did not restore the widths");
    },
  },
  {
    // RES-10: a run adds rows; they are counted, not inserted above the viewport.
    name: "results-new-rows",
    state: "seeded",
    query: "&run=running&grow=1",
    async run(page, vp) {
      const where = `${vp.label} results-new-rows`;
      const nav = (name) => page.getByRole("navigation", { name: "Main" }).getByRole("button", { name });
      const row = (n) => page.locator(`tr[aria-rowindex="${n}"]`);
      const info = page.locator(".sel-info");
      const sel = (text) => page.locator(".sel-info", { hasText: new RegExp(`^${text}$`) });
      const pill = page.getByRole("button", { name: /new rows?, show$/ });
      const rowCount = async () => Number(await page.locator("table.dt").getAttribute("aria-rowcount"));
      const firstHosts = () => page.locator("tbody tr[data-key] td.host").evaluateAll((els) => els.slice(0, 8).map((e) => (e.textContent ?? "").trim()));
      // Everything the live region says, with the time it said it.
      await page.evaluate(() => {
        window.__said = [];
        let last = "";
        new MutationObserver(() => {
          const t = document.getElementById("announcer")?.textContent ?? "";
          if (t && t !== last) window.__said.push({ t, at: Date.now() });
          last = t;
        }).observe(document.body, { childList: true, characterData: true, subtree: true });
      });

      await nav(/^Live hosts/).click();
      await page.getByRole("heading", { level: 1, name: "Live hosts" }).waitFor();
      await row(2).locator("td.host").waitFor();
      const start = await rowCount();

      // A ticked row is in use, so new rows wait behind the button. The keyboard ticks it: the
      // table must not load new rows in the middle of a click, so a click could race with that.
      await row(3).focus();
      await page.keyboard.press("Space");
      await sel("1 selected").waitFor();
      const before = await firstHosts();
      await pill.waitFor({ timeout: 15000 });
      await expect(where, firstHosts().then((h) => same(h, before)), "rows moved while new rows were waiting");
      await expect(where, rowCount().then((n) => n === start), "the table grew before the button was used");
      await scan(page, vp, "live-new-rows");

      // The screen reader hears about them, but not more often than every 5 seconds (NFR-A3).
      await page.waitForTimeout(7000);
      const said = (await page.evaluate(() => window.__said)).filter((m) => /new rows?\. Use Show new rows/.test(m.t));
      await expect(where, said.length >= 1, "new rows were not announced");
      for (let i = 1; i < said.length; i++) {
        await expect(where, said[i].at - said[i - 1].at >= 4800, `new rows were announced twice within ${said[i].at - said[i - 1].at} ms`);
      }
      await expect(where, pill.evaluate((el) => !el.closest("[aria-live]")), "the button is inside a live region");

      // The button loads them: focus goes to the first row, and the tick stays.
      const shown = Number((await pill.textContent())?.replace(/[^0-9]/g, ""));
      await pill.click();
      // The run keeps adding rows, so a new count may already be on the button: the table is what shows it worked.
      await expect(
        where,
        page.waitForFunction((n) => Number(document.querySelector("table.dt")?.getAttribute("aria-rowcount")) > n, start, { timeout: 5000 }).then(() => true, () => false),
        "show did not load the new rows",
      );
      await expect(where, focusMoves(page, () => document.activeElement?.getAttribute("aria-rowindex") === "2"), "focus did not move to the first row after show");
      await expect(where, info.textContent().then((t) => t?.includes("1 selected")), "the tick was lost when new rows loaded");
      await expect(where, shown > 0, "the button did not say how many rows");

      // At the top with nothing ticked, new rows just load.
      await page.getByRole("button", { name: "Clear selection" }).click();
      await info.waitFor({ state: "detached" });
      await page.locator("h1").focus();
      const loaded = await rowCount();
      await expect(
        where,
        page.waitForFunction((n) => Number(document.querySelector("table.dt")?.getAttribute("aria-rowcount")) > n, loaded, { timeout: 15000 }).then(() => true, () => false),
        "rows did not load by themselves at the top with nothing ticked",
      );
    },
  },
  {
    name: "results-empty",
    state: "seeded",
    query: "&run=none",
    async run(page, vp) {
      await page.getByRole("navigation", { name: "Main" }).getByRole("button", { name: /^Live hosts/ }).click();
      await page.getByText("No live hosts yet").waitFor();
      await scan(page, vp, "live-empty");
      await page.getByRole("button", { name: "Go to pipeline" }).click();
      await page.getByRole("heading", { level: 1, name: "Pipeline" }).waitFor();
    },
  },
  {
    name: "dropped",
    state: "seeded",
    async run(page, vp) {
      await page.getByRole("button", { name: /^Dropped by scope/ }).click();
      await page.getByRole("heading", { level: 1, name: "Dropped by scope" }).waitFor();
      await page.getByText("*.legacy.acme.example").first().waitFor();
      await scan(page, vp, "dropped");
      await page.getByRole("group", { name: "Stage" }).getByRole("button", { name: /Check 3, resolve/ }).click();
      await page.getByText("203.0.113.200/29").first().waitFor();
      await scan(page, vp, "dropped-resolve");
    },
  },
  {
    name: "dropped-empty",
    state: "seeded",
    query: "&run=none",
    async run(page, vp) {
      await page.getByRole("button", { name: /^Dropped by scope/ }).click();
      await page.getByText("Nothing dropped by scope").waitFor();
      await scan(page, vp, "dropped-empty");
    },
  },
  {
    name: "third-party",
    state: "seeded",
    query: "&run=running",
    async run(page, vp) {
      await page.getByRole("heading", { name: "Results so far" }).waitFor();
      await page.getByRole("button", { name: "7 held, review" }).click();
      await page.getByRole("heading", { level: 1, name: "Third-party hosts" }).waitFor();
      await page.getByText("7 hosts point to a third party").waitFor();
      await scan(page, vp, "third-party");
      // J6: Skip for Shopify, Probe for one unknown host, remembered.
      await page.getByRole("button", { name: "Skip all 2" }).first().click();
      await page.getByRole("group", { name: "Decision for careers.acme.example" }).getByRole("button", { name: "Probe" }).click();
      await page.getByRole("checkbox", { name: "Remember for this engagement" }).check();
      await page.getByRole("button", { name: "Apply 3 decisions" }).click();
      await page.getByText("4 hosts point to a third party").waitFor();
      await expect(`${vp.label} apply decisions`, focusLost(page).then((x) => !x), "focus fell to the page body after Apply");
      await page.getByRole("group", { name: "Show" }).getByRole("button", { name: "All" }).click();
      await page.getByRole("heading", { name: "Decided in this run" }).waitFor();
      await scan(page, vp, "third-party-all");
      await page.getByRole("button", { name: "Forget Heroku" }).click();
      await page.getByRole("button", { name: "Forget Heroku" }).waitFor({ state: "detached" });
      await expect(`${vp.label} forget`, focusLost(page).then((x) => !x), "focus fell to the page body after Forget");
    },
  },
  {
    name: "third-party-empty",
    state: "seeded",
    query: "&run=none",
    async run(page, vp) {
      await page.getByRole("button", { name: "Engagement settings" }).click();
      await page.getByRole("heading", { name: "Third-party hosts" }).waitFor();
      await page.getByRole("group", { name: "Hosts that point to a third party" }).getByRole("button", { name: "Skip" }).click();
      await page.getByText(/Hosts that point to a third party: Skip/).waitFor({ state: "attached" });
      await page.getByRole("button", { name: "Manage" }).click();
      await page.getByRole("heading", { level: 1, name: "Third-party hosts" }).waitFor();
      await page.getByText("No hosts are held").waitFor();
      await scan(page, vp, "third-party-empty");
    },
  },
  {
    name: "export",
    state: "seeded",
    async run(page, vp) {
      const where = `${vp.label} export`;
      await page.context().grantPermissions(["clipboard-read", "clipboard-write"]);
      const nav = page.getByRole("navigation", { name: "Main" });
      const tag = page.locator(".panel-head .tag .mono");
      const preview = page.locator("pre.preview");
      const spoken = page.locator("#announcer");
      const radio = (name) => page.getByRole("radio", { name: new RegExp(`^${name}`) });
      const pressed = (name) => page.getByRole("group", { name: "Format" }).getByRole("button", { name }).getAttribute("aria-pressed");

      // A filter set on Live hosts is the one the export uses (EXP-01).
      await nav.getByRole("button", { name: /^Live hosts/ }).click();
      await page.getByRole("heading", { level: 1, name: "Live hosts" }).waitFor();
      await page.locator('tr[aria-rowindex="2"] td.host').waitFor();
      await page.getByRole("searchbox", { name: "Filter query" }).or(page.getByRole("textbox", { name: "Filter query" })).fill("status:2xx tech:nginx");
      await page.keyboard.press("Enter");
      await page.locator("header.bar .count").getByText(/ of /).waitFor();

      await nav.getByRole("button", { name: /^Export/ }).click();
      await page.getByRole("heading", { level: 1, name: "Export" }).waitFor();
      await tag.getByText("acme.example-live-urls.txt").waitFor();
      await expect(where, preview.textContent().then((t) => /^https:\/\/\S+\n/.test(t ?? "")), "the URL list preview does not start with a URL");
      await expect(where, page.locator(".panel-head .meta").textContent().then((t) => /^First 50 of [\d,]+ lines$/.test(t ?? "")), "the preview does not say how many lines it shows");
      await expect(where, page.getByRole("group", { name: "Filter" }).textContent().then((t) => /status:2xx tech:nginx/.test(t ?? "") && /\d URLs?/.test(t ?? "")), "the view's filter and the row count are not shown");
      await expect(where, radio("URL list").isChecked(), "URL list is not the default preset");
      await scan(page, vp, "export");

      // Preset, format and view change with the keyboard alone, and the preview follows.
      await radio("URL list").focus();
      await page.keyboard.press("ArrowUp");
      await tag.getByText("acme.example-live-hosts.txt").waitFor();
      await expect(where, preview.textContent().then((t) => !t?.includes("://") && /^\S+\.acme\.example\n/.test(t ?? "")), "Host list does not show host names");
      await expect(where, activeIs(page, () => document.activeElement?.getAttribute("type") === "radio"), "focus left the preset group");
      for (let i = 0; i < 2; i++) await page.keyboard.press("ArrowDown");
      await tag.getByText("acme.example-live-nuclei.txt").waitFor();
      await page.keyboard.press("ArrowDown");
      await tag.getByText("acme.example-live-csv.csv").waitFor();
      // Choosing a preset sets its format; txt can't hold every column.
      await expect(where, pressed("csv").then((v) => v === "true"), "Full CSV did not set the csv format");
      await expect(where, page.getByRole("button", { name: "txt", exact: true }).isDisabled(), "txt is offered for Full CSV");
      await expect(where, preview.textContent().then((t) => /^url,host,status,/.test(t ?? "")), "Full CSV preview has no header row");
      const format = page.getByRole("group", { name: "Format" });
      await format.getByRole("button", { name: "json", exact: true }).focus();
      await page.keyboard.press("Enter");
      await tag.getByText("acme.example-live-csv.json").waitFor();
      await expect(where, preview.textContent().then((t) => t?.includes('"meta"') && t.includes('"rows"')), "JSON preview has no meta header");
      await scan(page, vp, "export-json");
      for (const f of ["jsonl", "md"]) {
        await format.getByRole("button", { name: f, exact: true }).click();
        await tag.getByText(`acme.example-live-csv.${f}`).waitFor();
      }
      await expect(where, preview.textContent().then((t) => t?.startsWith("| url | host |")), "Markdown preview is not a table");

      // URL lists exist only for Live hosts: another view falls back to the host list, and says so.
      await radio("URL list").check();
      await page.getByLabel("View", { exact: true }).selectOption("resolved");
      await tag.getByText("acme.example-resolved-hosts.txt").waitFor();
      await expect(where, radio("Host list").isChecked(), "Resolved did not fall back to Host list");
      await expect(where, radio("URL list").isDisabled(), "URL list is offered for Resolved");
      await expect(where, spoken.textContent().then((t) => /Preset changed to Host list/.test(t ?? "")), "the preset change was not announced");
      await scan(page, vp, "export-resolved");
      await page.getByLabel("View", { exact: true }).selectOption("live");
      await radio("URL list").check();
      await tag.getByText("acme.example-live-urls.txt").waitFor();

      // EXP-06: Copy puts the export on the clipboard and reads out the result.
      const copy = page.getByRole("button", { name: "Copy" });
      await copy.focus();
      await page.keyboard.press("Enter");
      await expect(where, page.waitForFunction(() => /^[\d,]+ URLs? copied\.$/.test(document.querySelector("#announcer")?.textContent ?? ""), null, { timeout: 3000 }).then(() => true, () => false), "Copy did not announce that it copied the URLs");
      const clip = await page.evaluate(() => navigator.clipboard.readText()).catch((e) => `error: ${e.message}`);
      await expect(where, /^https:\/\/\S+\r?\n/.test(clip), `the clipboard does not hold the URL list: ${JSON.stringify(clip.slice(0, 80))}`);
      await expect(where, focusLost(page).then((x) => !x), "focus fell to the page body after Copy");

      // EXP-01: Save asks Rust for a file, then says where it went.
      const save = page.getByRole("button", { name: "Save file" });
      await save.focus();
      await page.keyboard.press("Enter");
      await page.getByText(/Saved [\d,]+ URLs? to/).waitFor();
      // The announcer fills a moment after the message is sent (a11y.ts clears it first).
      await expect(where, page.waitForFunction(() => /^Saved [\d,]+ URLs? to .*acme\.example-live-urls\.txt\.$/.test(document.querySelector("#announcer")?.textContent ?? ""), null, { timeout: 3000 }).then(() => true, () => false), "Save did not announce the file");
      await expect(where, activeIs(page, () => document.activeElement?.textContent?.includes("Save file")), "focus left the Save button");
      await scan(page, vp, "export-saved");

      // "Change it in Live hosts" goes to the view that owns the filter.
      await page.getByRole("button", { name: "Change it in Live hosts" }).click();
      await page.getByRole("heading", { level: 1, name: "Live hosts" }).waitFor();
    },
  },
  {
    // Hosts still waiting for a scope decision are shown in the views and left out of every export;
    // the screen says how many (SCOPE-10).
    name: "export-pending",
    state: "seeded",
    async run(page, vp) {
      const where = `${vp.label} export-pending`;
      await page.getByRole("navigation", { name: "Main" }).getByRole("button", { name: /^Export/ }).click();
      await page.getByRole("heading", { level: 1, name: "Export" }).waitFor();
      const note = page.locator("#export-excluded");
      // Live hosts have no pending hosts: only the rule about hidden results.
      await page.locator(".panel-head .tag .mono").getByText("acme.example-live-urls.txt").waitFor();
      await expect(where, note.textContent().then((t) => !/pending/.test(t ?? "") && /hidden by scope are never exported/.test(t ?? "")), "the note names pending hosts where there are none");
      await page.getByLabel("View", { exact: true }).selectOption("subdomains");
      await page.locator(".panel-head .tag .mono").getByText("acme.example-subdomains-hosts.txt").waitFor();
      await note.getByText(/^\d+ pending hosts? not included/).waitFor();
      await expect(where, note.textContent().then((t) => /still waiting for a scope decision/.test(t ?? "")), "the note does not say why pending hosts are left out");
      // The host list holds every non-pending host: the note's count is not in the file.
      const lines = Number(((await page.locator(".panel-head .meta").textContent()) ?? "").match(/of ([\d,]+) lines/)?.[1].replace(/,/g, ""));
      const pending = Number(((await note.textContent()) ?? "").match(/^(\d+) pending/)?.[1]);
      await expect(where, Number.isFinite(lines) && pending > 0 && lines > 0, "the preview or the note has no numbers");
      await scan(page, vp, "export-pending");
    },
  },
  {
    // EXP-03: while a run adds rows the preview is read again, so its counts do not go stale.
    name: "export-preview-refresh",
    state: "seeded",
    query: "&run=running&grow=1",
    async run(page, vp) {
      const where = `${vp.label} export-preview-refresh`;
      await page.getByRole("navigation", { name: "Main" }).getByRole("button", { name: /^Export/ }).click();
      await page.getByRole("heading", { level: 1, name: "Export" }).waitFor();
      await page.getByLabel("View", { exact: true }).selectOption("subdomains");
      const meta = page.locator(".panel-head .meta");
      await meta.getByText(/^First 50 of [\d,]+ lines$/).waitFor();
      const total = async () => Number(((await meta.textContent()) ?? "").match(/of ([\d,]+) lines/)?.[1].replace(/,/g, ""));
      const start = await total();
      // The mock run adds 8 rows a second; the preview follows without any choice changing.
      await expect(where, page.waitForFunction((n) => Number((document.querySelector(".panel-head .meta")?.textContent ?? "").match(/of ([\d,]+) lines/)?.[1].replace(/,/g, "")) > n, start, { timeout: 15000 }).then(() => true, () => false), "the preview did not follow the run");
      // A refresh is not a change of choices: the buttons stay usable and the lines stay on screen.
      await expect(where, page.getByRole("button", { name: "Save file" }).getAttribute("aria-disabled").then((v) => v !== "true"), "Save file went off during a refresh");
      await expect(where, page.locator("pre.preview").textContent().then((t) => (t ?? "").length > 0), "the preview emptied during a refresh");
      await scan(page, vp, "export-preview-refresh");
    },
  },
  {
    // EXP-06: a copy above 50,000 lines is refused, says why, and points to the file.
    name: "export-clipboard-refused",
    state: "seeded",
    query: "&bigexport=1",
    async run(page, vp) {
      const where = `${vp.label} export-clipboard-refused`;
      await page.getByRole("navigation", { name: "Main" }).getByRole("button", { name: /^Export/ }).click();
      await page.getByRole("heading", { level: 1, name: "Export" }).waitFor();
      await page.locator(".panel-head .tag .mono").getByText("acme.example-live-urls.txt").waitFor();
      const copy = page.getByRole("button", { name: "Copy" });
      await copy.focus();
      await page.keyboard.press("Enter");
      const alert = page.getByRole("alert").filter({ hasText: "more than the clipboard can take" });
      await alert.waitFor();
      await expect(where, alert.textContent().then((t) => /more than 50,000 lines/.test(t ?? "") && /Save it as a file instead/.test(t ?? "")), "the refusal does not give the limit and the way out");
      await expect(where, activeIs(page, () => document.activeElement?.textContent?.includes("Copy")), "focus left the Copy button");
      // The way out works: the file is not limited.
      await page.getByRole("button", { name: "Save file" }).click();
      await page.getByText(/Saved [\d,]+ URLs? to/).waitFor();
      await scan(page, vp, "export-clipboard-refused");
    },
  },
  {
    // EXP-01: closing the save dialog is not a failure. Nothing is saved and nothing is shown but a
    // polite announcement; focus stays on the button.
    name: "export-save-cancelled",
    state: "seeded",
    query: "&save=cancel",
    async run(page, vp) {
      const where = `${vp.label} export-save-cancelled`;
      await page.getByRole("navigation", { name: "Main" }).getByRole("button", { name: /^Export/ }).click();
      await page.getByRole("heading", { level: 1, name: "Export" }).waitFor();
      await page.locator(".panel-head .tag .mono").getByText("acme.example-live-urls.txt").waitFor();
      const save = page.getByRole("button", { name: "Save file" });
      await save.focus();
      await page.keyboard.press("Enter");
      await expect(where, page.waitForFunction(() => /^Save cancelled\.$/.test(document.querySelector("#announcer")?.textContent ?? ""), null, { timeout: 3000 }).then(() => true, () => false), "a cancelled save was not announced");
      await expect(where, page.getByRole("alert").count().then((n) => n === 0), "a cancelled save is shown as an error");
      await expect(where, page.getByText(/^Saved [\d,]+ /).count().then((n) => n === 0), "a cancelled save says it saved");
      await expect(where, save.getAttribute("aria-disabled").then((v) => v !== "true"), "Save file stayed busy after the dialog closed");
      await expect(where, activeIs(page, () => document.activeElement?.textContent?.includes("Save file")), "focus left the Save button");
      await scan(page, vp, "export-save-cancelled");
    },
  },
  {
    // SCOPE-07: hosts a scope change put out of scope are not in the table or its count; the screen
    // says how many there are.
    name: "results-hidden-by-scope",
    state: "seeded",
    query: "&hidden=3",
    async run(page, vp) {
      const where = `${vp.label} results-hidden-by-scope`;
      await page.getByRole("navigation", { name: "Main" }).getByRole("button", { name: /^Subdomains/ }).click();
      await page.getByRole("heading", { level: 1, name: "Subdomains" }).waitFor();
      const note = page.locator("#hidden-by-scope");
      await note.waitFor();
      await expect(where, note.textContent().then((t) => /^3 hosts hidden by scope\./.test(t ?? "") && /come back if the rule is removed/.test(t ?? "")), "the note does not give the count and the way back");
      await scan(page, vp, "results-hidden-by-scope");
    },
  },
  {
    name: "export-empty",
    state: "seeded",
    query: "&run=none",
    async run(page, vp) {
      await page.getByRole("navigation", { name: "Main" }).getByRole("button", { name: /^Export/ }).click();
      await page.getByRole("heading", { level: 1, name: "Export" }).waitFor();
      await page.getByText("Nothing to export").waitFor();
      for (const name of ["Copy", "Save file"]) {
        await expect(`${vp.label} export-empty`, page.getByRole("button", { name }).getAttribute("aria-disabled").then((v) => v === "true"), `${name} is not disabled when there is nothing to export`);
      }
      await scan(page, vp, "export-empty");
    },
  },
  {
    name: "switcher",
    state: "seeded",
    async run(page, vp) {
      const sw = page.locator(".switcher");
      await sw.waitFor();
      await sw.focus();
      await page.keyboard.press("Enter");
      await page.getByRole("menu").waitFor();
      await expect(`${vp.label} switcher`, activeIs(page, () => document.activeElement?.getAttribute("role") === "menuitemradio"), "Enter did not move focus into the menu");
      await page.keyboard.press("ArrowDown");
      await expect(`${vp.label} switcher`, activeIs(page, () => document.activeElement?.textContent?.includes("globex.example")), "ArrowDown did not move to the next engagement");
      await page.keyboard.press("End");
      await expect(`${vp.label} switcher`, activeIs(page, () => document.activeElement?.textContent?.includes("New engagement")), "End did not move to the last item");
      await scan(page, vp, "switcher-menu");
      await page.keyboard.press("Escape");
      await expect(`${vp.label} switcher`, activeIs(page, () => document.activeElement?.classList.contains("switcher")), "Esc did not return focus to the switcher");

      await sw.click();
      await page.getByRole("menuitem", { name: "New engagement" }).click();
      await page.getByRole("heading", { level: 1, name: "New engagement" }).waitFor();
      await scan(page, vp, "engagement-new");
    },
  },
  {
    name: "engagement-settings",
    state: "seeded",
    async run(page, vp) {
      await page.getByRole("button", { name: "Engagement settings" }).click();
      await page.getByRole("heading", { level: 1, name: "Engagement settings" }).waitFor();
      await scan(page, vp, "engagement-settings");
      await page.getByRole("button", { name: "Delete engagement" }).click();
      await page.getByRole("alertdialog").waitFor();
      await page.getByLabel(/to confirm/).fill("acme.example");
      await scan(page, vp, "dialog-delete");
      await page.getByRole("alertdialog").getByRole("button", { name: "Delete engagement" }).click();
      await page.getByText("globex.example").first().waitFor();
      await page.waitForTimeout(200);
      await expect(`${vp.label} delete engagement`, page.getByRole("alertdialog").count().then((n) => n === 0), "the delete dialog stayed open after deleting");
    },
  },
  {
    // NFR-R3: a database that failed its integrity check after an unclean exit opens read-only.
    name: "integrity",
    state: "seeded",
    query: "&integrity=damaged",
    async run(page, vp) {
      await page.getByRole("heading", { level: 1, name: "Pipeline" }).waitFor();
      const notice = page.getByRole("region", { name: /read-only because its database may be damaged/ });
      await notice.waitFor();
      await expect(`${vp.label} integrity`, notice.getByText("backups", { exact: true }).count().then((n) => n > 0), "the notice does not name the backups folder");
      await scan(page, vp, "integrity-pipeline");
      // It stays on the other engagement screens, below the same landmarks.
      await page.getByRole("navigation", { name: "Main" }).getByRole("button", { name: /^Live hosts/ }).click();
      await page.getByRole("heading", { level: 1, name: "Live hosts" }).waitFor();
      await notice.waitFor();
      await scan(page, vp, "integrity-live");
      await page.getByRole("button", { name: /^Scope/ }).click();
      await page.getByRole("heading", { level: 1, name: "Scope" }).waitFor();
      await notice.waitFor();
      // The button works from the keyboard and focus stays on it.
      const open = notice.getByRole("button", { name: "Open engagement folder" });
      await open.focus();
      await page.keyboard.press("Enter");
      await expect(`${vp.label} integrity`, activeIs(page, () => document.activeElement?.textContent?.includes("Open engagement folder")), "focus left the Open engagement folder button");
      // Settings is not about the engagement, so the notice is not there.
      await page.getByRole("button", { name: "Settings", exact: true }).click();
      await page.getByRole("heading", { level: 1, name: "Settings" }).waitFor();
      await expect(`${vp.label} integrity`, notice.count().then((n) => n === 0), "the notice shows on Settings");
    },
  },
  {
    name: "settings",
    state: "seeded",
    async run(page, vp) {
      await page.getByRole("button", { name: "Settings", exact: true }).click();
      await page.getByRole("heading", { level: 1, name: "Settings" }).waitFor();
      for (const section of ["API keys", "Tools", "Resolvers", "Performance", "Data", "Privacy", "About"]) {
        await page.locator(".subnav").getByRole("button", { name: section }).click();
        await page.waitForTimeout(150);
        await scan(page, vp, `settings-${section.toLowerCase().replace(" ", "-")}`);
      }
      // A rejected value marks its field invalid and points it at the error.
      await page.locator(".subnav").getByRole("button", { name: "Tools" }).click();
      const f = page.getByLabel("httpx threads");
      await f.fill("999");
      await f.press("Enter");
      await page.getByRole("alert").waitFor();
      await expect(`${vp.label} settings`, f.getAttribute("aria-invalid").then((v) => v === "true"), "rejected field is not marked aria-invalid");
      await scan(page, vp, "settings-tools-error");
    },
  },
  {
    // ENG-09, ENG-10: the optional Program section of New engagement, with problems on three fields.
    name: "program-new",
    state: "seeded",
    async run(page, vp) {
      const w = `${vp.label} program on new engagement`;
      await page.locator(".switcher").click();
      await page.getByRole("menuitem", { name: "New engagement" }).click();
      await page.getByRole("heading", { level: 1, name: "New engagement" }).waitFor();
      const toggle = page.getByRole("button", { name: "Program (optional)" });
      await expect(w, toggle.getAttribute("aria-expanded").then((v) => v === "false"), "the Program section is not collapsed at first");
      await toggle.click();
      await expect(w, toggle.getAttribute("aria-expanded").then((v) => v === "true"), "aria-expanded did not change when the section opened");
      await page.getByLabel("Platform").selectOption("intigriti");
      await page.getByLabel("Program URL").fill("ftp://app.intigriti.com/programs/acme");
      await page.getByLabel("Your handle").fill("pentester");
      await page.getByLabel("Program rules").fill("Automated tooling: max. 10 requests /sec.\nNo denial-of-service testing.");
      await page.getByLabel("httpx rate cap").fill("10");
      await page.getByRole("button", { name: "Add header" }).click();
      await expect(w, focusMoves(page, () => document.activeElement?.getAttribute("aria-label") === "Header 1 name"), "focus did not move to the new header row");
      await page.getByLabel("Header 1 name").fill("Host");
      await page.getByLabel("Header 1 value").fill("{handle}");
      await scan(page, vp, "program-new-filled");

      // Create with problems: nothing is created, the problems sit on their fields, focus goes to the first.
      await page.getByLabel("Name", { exact: true }).fill("initech.example");
      await page.getByLabel("In scope", { exact: true }).fill("initech.example");
      await page.getByRole("checkbox", { name: /I am authorized/ }).check();
      await page.getByRole("button", { name: "Create engagement" }).click();
      await page.getByText("The program URL must start with https://").waitFor();
      await expect(w, focusMoves(page, () => document.activeElement?.id === "e-pu"), "focus did not move to the first invalid field");
      await expect(w, page.getByLabel("Program URL").getAttribute("aria-invalid").then((v) => v === "true"), "the URL field is not marked aria-invalid");
      await expect(w, page.getByLabel("Program URL").getAttribute("aria-describedby").then((v) => v === "e-pu-h"), "the URL field is not described by its error");
      await expect(w, page.getByLabel("Header 1 name").getAttribute("aria-invalid").then((v) => v === "true"), "the Host header is not marked aria-invalid");
      await expect(w, page.getByRole("alert").count().then((n) => n === 2), "each problem should be one role=alert message");
      await expect(w, page.getByRole("heading", { level: 1, name: "New engagement" }).count().then((n) => n === 1), "the engagement was created although the program had problems");
      await scan(page, vp, "program-new-errors");

      // Fixing a field clears its message. Removing the row puts focus on Add header.
      await page.getByLabel("Program URL").fill("https://app.intigriti.com/programs/acme/acme");
      await expect(w, page.getByLabel("Program URL").getAttribute("aria-invalid").then((v) => v === null), "a fixed field still shows its error");
      await page.getByRole("button", { name: "Remove header 1" }).click();
      await expect(w, activeIs(page, () => document.activeElement?.textContent?.includes("Add header")), "focus did not move to Add header after removing a row");
      await page.getByRole("button", { name: "Create engagement" }).click();
      await page.getByRole("heading", { level: 1, name: "Pipeline" }).waitFor();
    },
  },
  {
    // ENG-09, ENG-10: the Program panel of Engagement settings.
    name: "program-settings",
    state: "seeded",
    query: "&program=set",
    async run(page, vp) {
      const w = `${vp.label} program settings`;
      await page.getByRole("button", { name: "Engagement settings" }).click();
      await page.getByRole("heading", { level: 1, name: "Engagement settings" }).waitFor();
      await page.getByLabel("Program URL").waitFor();
      await scan(page, vp, "program-settings");
      await expect(w, page.getByRole("button", { name: "Save program" }).getAttribute("aria-disabled").then((v) => v === "true"), "Save program is available with nothing changed");

      await page.getByLabel("httpx rate cap").fill("5000");
      await page.getByLabel("Program URL").fill("ftp://app.intigriti.com/programs/acme");
      await page.getByRole("button", { name: "Add header" }).click();
      await page.getByLabel("Header 2 name").fill("Host");
      await page.getByLabel("Header 2 value").fill("acme.example");
      await page.getByRole("button", { name: "Save program" }).click();
      await page.locator("#program").getByText("Not saved. Fix the 3 fields marked above.").waitFor();
      await expect(w, focusMoves(page, () => document.activeElement?.id === "s-pu"), "focus did not move to the first invalid field");
      await expect(w, page.locator('[aria-invalid="true"]').count().then((n) => n === 3), "three fields should be marked aria-invalid");
      await scan(page, vp, "program-settings-errors");

      await page.getByLabel("Program URL").fill("https://app.intigriti.com/programs/acme/acme");
      await page.getByLabel("httpx rate cap").fill("10");
      await page.getByRole("button", { name: "Remove header 2" }).click();
      await page.getByLabel("Your handle").fill("pentester-2");
      const save = page.getByRole("button", { name: "Save program" });
      await save.click();
      await page.getByText("Saved.", { exact: true }).waitFor();
      await expect(w, activeIs(page, () => document.activeElement?.textContent?.includes("Save program")), "focus left Save program after saving");
      await expect(w, save.getAttribute("aria-disabled").then((v) => v === "true"), "Save program stayed available after saving");
    },
  },
  {
    // ENG-09: the program card on Scope: rules as plain text, the page link, the stale hint.
    name: "program-scope",
    state: "seeded",
    query: "&program=set",
    async run(page, vp) {
      const w = `${vp.label} program card`;
      await page.getByRole("button", { name: /^Scope/ }).click();
      await page.getByRole("heading", { level: 1, name: "Scope" }).waitFor();
      await page.getByRole("heading", { level: 2, name: "Program", exact: true }).waitFor();
      await expect(w, page.getByText("It may have changed.").count().then((n) => n === 0), "the stale hint shows for a scope copied 18 days ago");
      await page.getByText("httpx 10/s · 1 header").waitFor();
      await scan(page, vp, "program-card");
      const more = page.getByRole("button", { name: "Show all 5 lines" });
      await expect(w, more.getAttribute("aria-expanded").then((v) => v === "false"), "Show all is not collapsed at first");
      await more.click();
      await page.getByRole("button", { name: "Show fewer" }).waitFor();
      // Rules are plain text: a tag-like word stays as typed.
      await page.getByText("<security@acme.example>").waitFor();
      await scan(page, vp, "program-card-all");
      await page.getByRole("button", { name: /Open in browser/ }).click();
      await expect(w, page.getByRole("alert").count().then((n) => n === 0), "opening the program page showed an error");
    },
  },
  {
    name: "program-scope-stale",
    state: "seeded",
    query: "&program=stale",
    async run(page, vp) {
      const w = `${vp.label} stale program scope`;
      await page.getByRole("button", { name: /^Scope/ }).click();
      await page.getByRole("heading", { level: 1, name: "Scope" }).waitFor();
      await page.getByText("Program scope copied 92 days ago. It may have changed.").waitFor();
      await scan(page, vp, "program-card-stale");
      await page.getByRole("button", { name: "Update the date" }).click();
      await page.getByRole("heading", { level: 1, name: "Engagement settings" }).waitFor();
      await expect(w, focusMoves(page, () => document.activeElement?.id === "s-prog-t"), "focus did not move to the Program panel");
      await scan(page, vp, "program-settings-from-scope");
    },
  },
  {
    // ENG-10, RUN-11: the caps line on the pipeline bar and the Program caps panel of run details.
    name: "program-caps",
    state: "seeded",
    query: "&run=running&program=set",
    async run(page, vp) {
      const w = `${vp.label} program caps`;
      await page.getByRole("heading", { name: "Results so far" }).waitFor();
      await page.getByRole("region", { name: "Pipeline" }).getByText("Program caps applied: httpx 10/s · 1 header").waitFor();
      await scan(page, vp, "program-caps-pipebar");
      await page.getByRole("button", { name: "Run details" }).click();
      await page.getByRole("heading", { level: 1, name: "Run details" }).waitFor();
      await page.getByRole("heading", { level: 2, name: "Program caps" }).waitFor();
      await expect(w, page.getByText("X-Intigriti-Username: pentester").count().then((n) => n === 1), "the header sent is not listed once");
      await scan(page, vp, "program-caps-details");
    },
  },

  {
    // NAV-02: the command palette, from opening to running a command, by keyboard.
    name: "palette",
    state: "seeded",
    async run(page, vp) {
      const w = `${vp.label} palette`;
      await page.getByRole("heading", { level: 1, name: "Pipeline" }).waitFor();
      // The sidebar button opens it too, and names its shortcut.
      await expect(w, page.getByRole("navigation", { name: "Main" }).getByRole("button", { name: /^Command palette/ }).getAttribute("aria-keyshortcuts").then((v) => /Control\+K/.test(v ?? "")), "the sidebar's Command palette button does not name its shortcut");

      // NAV-02: opens in under 100 ms, with focus in the field. The first open is the cold one; the
      // median of three keeps one slow frame on a busy machine from failing the check.
      const times = [await openPalette(page)];
      for (let i = 0; i < 2; i++) {
        await page.keyboard.press("Escape");
        await paletteDialog(page).waitFor({ state: "detached" });
        times.push(await openPalette(page));
      }
      const ms = [...times].sort((a, b) => a - b)[1];
      await expect(w, Promise.resolve(ms !== null && ms < 100), `the palette took ${times.map((t) => `${t?.toFixed(0)} ms`).join(", ")} to open (median over 100 ms)`);
      await expect(w, activeIs(page, () => document.activeElement?.getAttribute("role") === "combobox"), "focus is not in the palette field");
      await expect(w, page.getByRole("combobox", { name: "Command" }).getAttribute("aria-expanded").then((v) => v === "true"), "the combobox is not expanded");
      const labels = await optionLabels(page);
      const has = (t) => labels.some((l) => l.startsWith(t));
      for (const t of ["Open globex.example", "New engagement", "Run full pipeline", "Pause run", "Stop run", "Live hosts", "Resolved", "Subdomains", "Dropped by scope", "Scope", "Export URL list", "Export Nuclei-ready URL list", "Open settings", "API keys", "Keyboard"]) {
        await expect(w, Promise.resolve(has(t)), `the palette does not list "${t}"`);
      }
      await expect(w, Promise.resolve(!has("Open acme.example")), "the palette offers to open the engagement that is already open");
      // Items that cannot run say why and are marked disabled; the ones that can run are not.
      await expect(w, page.getByRole("option", { name: /^Pause run/ }).getAttribute("aria-disabled").then((v) => v === "true"), "Pause run is not marked disabled with no run");
      await expect(w, page.getByRole("option", { name: /^Pause run/ }).textContent().then((t) => /No run is active/.test(t ?? "")), "Pause run does not say why it is unavailable");
      await expect(w, page.getByRole("option", { name: /^Run full pipeline/ }).getAttribute("aria-disabled").then((v) => v === null), "Run full pipeline is disabled although it can start");
      // Each group has its heading, and each shortcut shows beside its item.
      for (const g of ["Engagements", "Run", "Go to", "Export", "Settings"]) await page.getByRole("group", { name: g, exact: true }).waitFor();
      await expect(w, page.getByRole("option", { name: /^Live hosts/ }).textContent().then((t) => /G\s*L/.test(t ?? "")), "Live hosts does not show G L");
      await expect(w, page.getByRole("option", { name: /^Run full pipeline/ }).textContent().then((t) => /Ctrl\s*Enter/.test(t ?? "")), "Run full pipeline does not show Ctrl Enter");
      await scan(page, vp, "palette-open");

      // Up, Down, Home and End move the highlight; the field keeps focus; aria-activedescendant follows.
      const first = await activeOption(page);
      await expect(w, Promise.resolve(first?.selected && first.text.startsWith("Open globex.example")), `the first option is not highlighted (${first?.text})`);
      await page.keyboard.press("ArrowDown");
      const second = await activeOption(page);
      await expect(w, Promise.resolve(second?.selected && second.text.startsWith("New engagement")), `ArrowDown did not move to the next option (${second?.text})`);
      await page.keyboard.press("ArrowUp");
      await page.keyboard.press("End");
      const last = await activeOption(page);
      await expect(w, Promise.resolve(last?.selected && last.text.startsWith(labels.at(-1)?.slice(0, 8) ?? "?")), `End did not move to the last option (${last?.text}, expected ${labels.at(-1)})`);
      await page.keyboard.press("Home");
      await expect(w, activeOption(page).then((o) => o?.text.startsWith("Open globex.example")), "Home did not move to the first option");
      await expect(w, activeIs(page, () => document.activeElement?.getAttribute("role") === "combobox"), "focus left the field while moving");

      // Fuzzy: letters in order, ranked; the matched letters are marked.
      await page.keyboard.type("lvh");
      await expect(w, activeOption(page).then((o) => o?.text.startsWith("Live hosts")), "typing lvh does not put Live hosts first");
      await expect(w, page.getByRole("option", { name: /^Live hosts/ }).locator("mark").allTextContents().then((m) => m.join("") === "Lvh" || m.join("").toLowerCase() === "lvh"), "the matched letters of Live hosts are not marked");
      await paletteField(page).fill("scope");
      await expect(w, activeOption(page).then((o) => o?.text.startsWith("Scope")), "the prefix match Scope is not first for \"scope\"");
      await paletteField(page).fill("nuclei");
      await expect(w, activeOption(page).then((o) => o?.text.startsWith("Export Nuclei-ready URL list")), "a keyword/label match for nuclei is not first");
      await paletteField(page).fill("zzzqq");
      await page.getByText("No commands match").waitFor();
      await expect(w, announced(page, /No commands match/), "no results was not announced");
      await scan(page, vp, "palette-empty");
      await paletteField(page).fill("pause");
      await expect(w, activeOption(page).then((o) => o?.disabled && /No run is active/.test(o.text)), "a disabled match is not marked and explained");
      // Enter on an unavailable command explains and keeps the palette open.
      await page.keyboard.press("Enter");
      await expect(w, announced(page, /Pause run is unavailable/), "Enter on a disabled item did not say it is unavailable");
      await expect(w, paletteDialog(page).isVisible(), "the palette closed on a disabled item");
      await scan(page, vp, "palette-disabled");

      // Esc closes it and focus goes back to where it was; Ctrl+K toggles.
      await page.keyboard.press("Escape");
      await paletteDialog(page).waitFor({ state: "detached" });
      await expect(w, focusMoves(page, () => document.activeElement?.hasAttribute("data-screen-title")), "Esc did not return focus to the screen title");
      await openPalette(page);
      await page.keyboard.press("Control+K");
      await paletteDialog(page).waitFor({ state: "detached" });
      await expect(w, focusMoves(page, () => document.activeElement?.hasAttribute("data-screen-title")), "Ctrl+K did not close the palette and return focus");

      // Enter runs the highlighted command: go to Scope, and focus lands on the new screen.
      await openPalette(page);
      await page.keyboard.type("scope");
      await page.keyboard.press("Enter");
      await page.getByRole("heading", { level: 1, name: "Scope" }).waitFor();
      await paletteDialog(page).waitFor({ state: "detached" });
      await expect(w, focusMoves(page, () => document.activeElement?.hasAttribute("data-screen-title") && document.activeElement.textContent === "Scope"), "focus is not on the Scope title after Go to Scope");

      // From a field: Ctrl+K works while typing, and Esc gives the field back.
      await page.getByRole("button", { name: "Add rule" }).focus();
      await page.keyboard.press("Enter");
      await page.getByRole("dialog", { name: "Add rule" }).waitFor();
      await page.keyboard.press("Control+K");
      await expect(w, paletteDialog(page).count().then((n) => n === 0), "the palette opened over a dialog");
      await page.keyboard.press("Escape");
      await page.getByRole("dialog", { name: "Add rule" }).waitFor({ state: "detached" });

      // Switching engagement from the palette.
      await openPalette(page);
      await page.keyboard.type("globex");
      await page.keyboard.press("Enter");
      await expect(w, page.locator(".switcher").textContent().then((t) => /globex\.example/.test(t ?? "")), "Open globex.example did not switch the engagement");
      await expect(w, announced(page, /Opened globex\.example/), "the switch was not announced");
      await openPalette(page);
      await expect(w, optionLabels(page).then((l) => l.some((x) => x.startsWith("Open acme.example")) && !l.some((x) => x.startsWith("Open globex.example"))), "the palette does not list the other engagement after switching");
      await page.keyboard.press("Escape");

      // A Settings section opens straight on that section.
      await openPalette(page);
      await page.keyboard.type("resolvers");
      await page.keyboard.press("Enter");
      await page.getByRole("heading", { level: 1, name: "Settings" }).waitFor();
      await page.getByRole("heading", { level: 2, name: "Resolvers" }).waitFor();
    },
  },
  {
    // NAV-02: the Run group follows the run's state, and Stop asks first.
    name: "palette-run",
    state: "seeded",
    query: "&run=none",
    async run(page, vp) {
      const w = `${vp.label} palette run`;
      await page.getByText("No runs yet").waitFor();
      // Run full pipeline from the palette, from a screen that is not Pipeline.
      await page.keyboard.press("g");
      await page.keyboard.press("p");
      await page.getByRole("heading", { level: 1, name: "Scope" }).waitFor();
      await openPalette(page);
      await page.keyboard.type("run full");
      await page.keyboard.press("Enter");
      await page.getByRole("region", { name: "Pipeline" }).waitFor();
      await expect(w, announced(page, /Run 4 started/), "starting the run was not announced");
      await expect(w, focusLost(page).then((x) => !x), "focus fell to the page body after starting from the palette");
      // With a run going, starting another is unavailable and says so.
      await openPalette(page);
      await page.keyboard.type("run full");
      await expect(w, activeOption(page).then((o) => o?.disabled && /already active/.test(o.text)), "Run full pipeline is available while a run is active");
      await page.keyboard.press("Escape");
      // Ctrl+Enter does nothing now either.
      await page.keyboard.press("Control+Enter");
      await page.waitForTimeout(150);
      await expect(w, page.getByRole("alert").count().then((n) => n === 0), "Ctrl+Enter during a run raised an error");

      // Pause, then Resume, from the palette.
      await openPalette(page);
      await page.keyboard.type("pause");
      await page.keyboard.press("Enter");
      await page.locator(".pipe-count").getByText(/Paused|Pausing/).waitFor();
      await expect(w, announced(page, /Pausing run 4|Run 4 paused/), "pausing was not announced");
      await scan(page, vp, "palette-paused");
      await openPalette(page);
      await page.keyboard.type("resume");
      await expect(w, activeOption(page).then((o) => !o?.disabled), "Resume run is not available for a paused run");
      await page.keyboard.press("Enter");
      await page.locator(".pipe-count").getByText(/Paused|Pausing/).waitFor({ state: "detached" });

      // Stop run opens the same confirmation as the Stop button; Keep running returns focus.
      await openPalette(page);
      await page.keyboard.type("stop");
      await page.keyboard.press("Enter");
      await page.getByRole("alertdialog", { name: "Stop run 4" }).waitFor();
      await expect(w, activeIs(page, () => !!document.activeElement?.closest(".dialog")), "focus did not move into the Stop dialog");
      await scan(page, vp, "palette-stop-dialog");
      // Shortcuts stay off while a dialog is open.
      await page.keyboard.press("Control+K");
      await page.keyboard.press("g");
      await page.keyboard.press("l");
      await expect(w, page.getByRole("alertdialog", { name: "Stop run 4" }).isVisible(), "the Stop dialog closed on a shortcut");
      await expect(w, paletteDialog(page).count().then((n) => n === 0), "the palette opened over the Stop dialog");
      await page.keyboard.press("Escape");
      await page.getByRole("alertdialog").waitFor({ state: "detached" });
      await expect(w, focusLost(page).then((x) => !x), "focus fell to the page body after closing the Stop dialog");
      // The Stop dialog does not come back when the next run starts.
      await openPalette(page);
      await page.keyboard.type("stop");
      await page.keyboard.press("Enter");
      await page.getByRole("alertdialog", { name: "Stop run 4" }).getByRole("button", { name: "Stop run" }).click();
      await page.locator(".pipe-count").getByText("Stopping").waitFor();
    },
  },
  {
    // NAV-03: every shortcut works, and none fires while typing.
    name: "shortcuts",
    state: "seeded",
    async run(page, vp) {
      const w = `${vp.label} shortcuts`;
      const h1 = (name) => page.getByRole("heading", { level: 1, name });
      await h1("Pipeline").waitFor();
      for (const [keys, name] of [["g l", "Live hosts"], ["g r", "Resolved"], ["g s", "Subdomains"], ["g d", "Dropped by scope"], ["g p", "Scope"]]) {
        const [a, b] = keys.split(" ");
        await page.keyboard.press(a);
        await page.keyboard.press(b);
        await h1(name).waitFor().catch(() => fail(w, `${keys.toUpperCase()} did not open ${name}`));
        await expect(w, focusLost(page).then((x) => !x), `focus fell to the page body after ${keys.toUpperCase()}`);
      }
      await page.keyboard.press("Control+,");
      await h1("Settings").waitFor().catch(() => fail(w, "Ctrl+, did not open Settings"));

      // "/" focuses the filter on a results view, and only there.
      await page.keyboard.press("g");
      await page.keyboard.press("l");
      await h1("Live hosts").waitFor();
      await page.locator('tr[aria-rowindex="2"] td.host').waitFor();
      await page.locator("h1").focus();
      await page.keyboard.press("/");
      await expect(w, activeIs(page, () => document.activeElement?.id === "results-filter"), "/ did not focus the filter");
      // Typing in the field is typing: G L, "/" and the other letters go into it.
      await page.keyboard.type("g l/ p");
      await expect(w, page.locator("#results-filter").inputValue().then((v) => v === "g l/ p"), "keys typed in the filter were taken as shortcuts or lost");
      await h1("Live hosts").waitFor();
      await page.keyboard.press("Control+A");
      await page.keyboard.press("Delete");
      // Ctrl+K works from inside the field, and Esc puts the cursor back in it.
      await page.keyboard.press("Control+K");
      await paletteDialog(page).waitFor();
      await page.keyboard.press("Escape");
      await expect(w, focusMoves(page, () => document.activeElement?.id === "results-filter"), "Esc did not return focus to the filter");
      // On Scope there is no filter: "/" does nothing.
      await page.keyboard.press("Escape");
      await page.locator("h1").focus();
      await page.keyboard.press("g");
      await page.keyboard.press("p");
      await h1("Scope").waitFor();
      await page.keyboard.press("/");
      await expect(w, focusLost(page).then((x) => !x), "focus fell to the page body after / on Scope");
      await expect(w, activeIs(page, () => document.activeElement?.id !== "results-filter"), "/ focused something on Scope");
      // A text field on another screen takes G L as text too.
      await page.getByLabel("Host, URL or IP to test").focus();
      await page.keyboard.type("gl");
      await expect(w, page.getByLabel("Host, URL or IP to test").inputValue().then((v) => v === "gl"), "G L in the scope test field was taken as a shortcut");
      await h1("Scope").waitFor();
      // Ctrl+Enter, which runs the pipeline, is also left alone while typing in a field.
      await page.keyboard.press("Control+Enter");
      await page.waitForTimeout(250);
      await expect(w, page.getByRole("region", { name: "Pipeline" }).count().then((n) => n === 0), "Ctrl+Enter inside a text field started a run");
      // A dialog keeps its keys: G L inside it does not leave the screen.
      await page.getByRole("button", { name: "Add rule" }).focus();
      await page.keyboard.press("Enter");
      await page.getByRole("dialog", { name: "Add rule" }).waitFor();
      await page.keyboard.press("g");
      await page.keyboard.press("l");
      await h1("Scope").waitFor();
      await page.keyboard.press("Escape");
      // Two keys must come together: a lone G then a late L does nothing.
      await page.locator("h1").focus();
      await page.keyboard.press("g");
      await page.waitForTimeout(1400);
      await page.keyboard.press("l");
      await expect(w, h1("Scope").isVisible(), "G then L more than a second later still navigated");
    },
  },
  {
    // SET-06: Settings → Keyboard lists every shortcut and warns about conflicts.
    name: "settings-keyboard",
    state: "seeded",
    async run(page, vp) {
      const w = `${vp.label} settings keyboard`;
      await page.getByRole("heading", { level: 1, name: "Pipeline" }).waitFor();
      await page.keyboard.press("Control+,");
      await page.getByRole("heading", { level: 1, name: "Settings" }).waitFor();
      await keyOn(page, w, /^Keyboard$/, "Enter");
      await page.getByRole("heading", { level: 2, name: "Keyboard" }).waitFor();
      await scan(page, vp, "settings-keyboard");
      const rows = await page.locator('table[aria-label], .table-wrap table').first().evaluate((t) =>
        [...t.querySelectorAll("tbody tr")].map((r) => [...r.children].map((c) => (c.textContent ?? "").replace(/\s+/g, " ").trim())));
      const has = (action, keys) => rows.some((r) => r[0] === action && r[1].replace(/then|\s/g, "") === keys.replace(/\s/g, ""));
      for (const [action, keys] of [["Command palette", "CtrlK"], ["Run full pipeline", "CtrlEnter"], ["Focus the filter", "/"], ["Go to Live hosts", "GL"], ["Go to Resolved", "GR"], ["Go to Subdomains", "GS"], ["Go to Dropped by scope", "GD"], ["Go to Scope", "GP"], ["Open settings", "Ctrl,"]]) {
        await expect(w, Promise.resolve(has(action, keys)), `the list does not show ${action} with ${keys}`);
      }
      // The shipped set has no conflicts.
      await expect(w, page.getByText("Shortcut conflict").count().then((n) => n === 0), "the shipped shortcuts conflict with each other");
      const all = rows.filter((r) => r[1] && r[1] !== "Shortcut").map((r) => r[1]);
      const builtIn = rows.findIndex((r) => r[0] === "In a control");
      const keyed = rows.slice(0, builtIn).filter((r) => r[1] && r[1] !== "Shortcut").map((r) => r[1].replace(/\s*Off$/, ""));
      for (const [action, keys] of [["Go to the first or last row", "HomeorEnd"], ["Check every row of the view", "CtrlA"], ["Check or uncheck the highlighted row", "Space"], ["Go up or down one page of rows", "PageUporPageDown"], ["Check rows as you move", "Shift↑orShift↓"]]) {
        await expect(w, Promise.resolve(rows.some((r) => r[0] === action && r[1].replace(/\s/g, "") === keys)), `the list of built-in keys is missing ${action}`);
      }
      await expect(w, Promise.resolve(new Set(keyed).size === keyed.length), `a shortcut is listed twice: ${keyed.join(", ")}`);
    },
  },

  // NAV-03: the keyboard-only walkthrough of journeys J1 to J6 (PRD section 6). Nothing here
  // clicks: every step is Tab, Shift+Tab, arrows, Enter, Space, a shortcut or the palette. Each
  // Tab stop must show a focus ring (tabTo), and focus must never fall to the page body.
  {
    name: "keyboard-j1-first-run",
    state: "fresh",
    async run(page, vp) {
      const w = `${vp.label} J1 by keyboard`;
      await page.getByRole("button", { name: "Get started" }).waitFor();
      await keyOn(page, w, /^Get started/, "Enter");
      await page.getByText("3 of 3 tools ready").waitFor();
      await keyOn(page, w, /^Continue/, "Enter");
      await page.getByRole("heading", { name: "API keys for passive sources" }).waitFor();
      await expect(w, focusLost(page).then((x) => !x), "focus fell to the page body after the tool check");
      await keyOn(page, w, /^Continue/, "Enter");
      // Step 4: name, scope in two boxes, the authorization checkbox.
      if (await tabTo(page, w, /^Name$/)) await page.keyboard.type("kb.example");
      if (await tabTo(page, w, /^In scope/)) await page.keyboard.type("kb.example\n*.kb.example");
      if (await tabTo(page, w, /^Out of scope/)) await page.keyboard.type("- *.legacy.kb.example");
      await page.getByText("Exclude it too").waitFor().catch(() => {});
      await keyOn(page, w, /authorized/, "Space");
      await expect(w, page.getByRole("checkbox", { name: /I am authorized/ }).isChecked(), "Space did not tick the authorization checkbox");
      await keyOn(page, w, /^Create engagement/, "Enter");
      // Step 5: the Pipeline screen, with Run full pipeline as the one primary action.
      await page.getByRole("heading", { level: 1, name: "Pipeline" }).waitFor();
      await expect(w, focusLost(page).then((x) => !x), "focus fell to the page body after creating the engagement");
      await tabTo(page, w, /^Run full pipeline/, { tag: "button" });
      await expect(w, activeIs(page, () => document.activeElement?.getAttribute("aria-keyshortcuts") === "Control+Enter"), "the primary button does not name its Ctrl+Enter shortcut");
      await page.keyboard.press("Enter");
      await page.getByRole("heading", { name: "Results so far" }).waitFor();
      await expect(w, focusLost(page).then((x) => !x), "focus fell to the page body after starting the first run");
    },
  },
  {
    name: "keyboard-j2-routine-run",
    state: "seeded",
    async run(page, vp) {
      const w = `${vp.label} J2 by keyboard`;
      await page.getByRole("heading", { level: 1, name: "Pipeline" }).waitFor();
      // Step 1: open an engagement from the switcher, with the arrow keys.
      await keyOn(page, w, /switch engagement/, "ArrowDown");
      await page.getByRole("menu").waitFor();
      await page.keyboard.press("ArrowDown");
      await page.keyboard.press("Enter");
      await expect(w, page.locator(".switcher").textContent().then((t) => /globex\.example/.test(t ?? "")), "the switcher did not open globex.example");
      await expect(w, activeIs(page, () => document.activeElement?.classList.contains("switcher")), "focus did not return to the switcher");
      // ... and back, from the palette.
      await openPalette(page);
      await page.keyboard.type("open acme");
      await page.keyboard.press("Enter");
      await expect(w, page.locator(".switcher").textContent().then((t) => /acme\.example/.test(t ?? "")), "the palette did not reopen acme.example");
      // Step 2: pick a profile with Space, then press Run full pipeline.
      await keyOn(page, w, /^Passive only/, "Space");
      await expect(w, page.getByRole("button", { name: "Passive only" }).getAttribute("aria-pressed").then((v) => v === "true"), "Space did not pick Passive only");
      await keyOn(page, w, /^Default/, "Enter");
      await expect(w, page.getByRole("button", { name: "Default", exact: true }).getAttribute("aria-pressed").then((v) => v === "true"), "Enter did not pick Default");
      await keyOn(page, w, /^Run full pipeline/, "Enter", { tag: "button" });
      // Step 3: the run streams in; the pipeline bar is reachable and Live hosts opens with G L.
      await page.getByRole("heading", { name: "Results so far" }).waitFor();
      await page.getByRole("region", { name: "Pipeline" }).waitFor();
      await page.locator("h1").focus();
      await page.keyboard.press("g");
      await page.keyboard.press("l");
      await page.getByRole("heading", { level: 1, name: "Live hosts" }).waitFor();
      await page.locator('tr[aria-rowindex="2"] td.host').waitFor();
      // Step 4: filter with "/", move to a row with Tab, open it with Enter, copy, close with Esc.
      await page.keyboard.press("/");
      await page.keyboard.type("status:2xx tech:nginx");
      await page.keyboard.press("Enter");
      await page.locator("header.bar .count").getByText(/ of /).waitFor();
      await tabTo(page, w, /./, { tag: "tr" });
      await page.keyboard.press("ArrowDown");
      await page.keyboard.press("Enter");
      const sheet = page.getByRole("complementary", { name: "Inspector" });
      await sheet.waitFor();
      await expect(w, focusMoves(page, () => document.activeElement?.classList.contains("insp-title")), "Enter on a row did not move focus into the inspector");
      await page.context().grantPermissions(["clipboard-read", "clipboard-write"]);
      await keyOn(page, w, /^Copy host/, "Enter");
      await expect(w, announced(page, /Host copied/), "Copy host did not announce that it copied");
      await page.keyboard.press("Escape");
      await sheet.waitFor({ state: "detached" });
      await expect(w, rowFocused(page), "Esc did not return focus to the row");
      // The pipeline bar's buttons are in the Tab order, with names that say which run they act on.
      await keyOn(page, w, /^Pause run 4/, "Enter");
      await page.locator(".pipe-count").getByText(/Paused|Pausing/).waitFor();
      await keyOn(page, w, /^Resume/, "Enter");
      await page.locator(".pipe-count").getByText(/Paused|Pausing/).waitFor({ state: "detached" });
      // keepFocus() moves focus in the next frame, so wait for it.
      await expect(w, focusMoves(page, () => !!document.activeElement && document.activeElement !== document.body), "focus fell to the page body after Resume");
    },
  },
  {
    name: "keyboard-j3-interrupted",
    state: "seeded",
    query: "&run=interrupted",
    async run(page, vp) {
      const w = `${vp.label} J3 by keyboard`;
      await page.getByRole("alertdialog", { name: "Run 4 was interrupted" }).waitFor();
      await expect(w, activeIs(page, () => !!document.activeElement?.closest(".dialog")), "focus is not in the interrupted-run dialog");
      // Resume continues from the last finished chunk; reach it with Tab alone.
      await keyOn(page, w, /^Resume run/, "Enter");
      await page.getByRole("heading", { name: "Results so far" }).waitFor();
      await expect(w, focusLost(page).then((x) => !x), "focus fell to the page body after Resume");
    },
  },
  {
    name: "keyboard-j4-return-visit",
    state: "seeded",
    async run(page, vp) {
      const w = `${vp.label} J4 by keyboard`;
      await page.getByRole("heading", { level: 1, name: "Pipeline" }).waitFor();
      await page.keyboard.press("g");
      await page.keyboard.press("l");
      await page.getByRole("heading", { level: 1, name: "Live hosts" }).waitFor();
      await page.locator('tr[aria-rowindex="2"] td.host').waitFor();
      // Step 2: filter new:true with "/".
      await page.keyboard.press("/");
      await page.keyboard.type("new:true");
      await page.keyboard.press("Enter");
      await page.locator("header.bar .count").getByText(/ of /).waitFor();
      // Step 3: export them as a URL list, from the palette; the Export screen takes the view's filter.
      await openPalette(page);
      await page.keyboard.type("export url");
      await page.keyboard.press("Enter");
      await page.getByRole("heading", { level: 1, name: "Export" }).waitFor();
      await expect(w, page.getByRole("group", { name: "Filter" }).textContent().then((t) => /new:true/.test(t ?? "")), "the export does not use the filter set on Live hosts");
      await page.context().grantPermissions(["clipboard-read", "clipboard-write"]);
      await keyOn(page, w, /^Copy$/, "Enter", { tag: "button" });
      await expect(w, announced(page, /URLs? copied/), `Copy did not announce the URLs (heard "${await page.locator("#announcer").textContent()}")`);
      await keyOn(page, w, /^Save file/, "Enter", { tag: "button" });
      await expect(w, announced(page, /Saved [\d,]+ URLs? to/), "Save file did not announce the file");
      await expect(w, focusLost(page).then((x) => !x), "focus fell to the page body after Save");
    },
  },
  {
    name: "keyboard-j5-scope",
    state: "seeded",
    async run(page, vp) {
      const w = `${vp.label} J5 by keyboard`;
      await page.getByRole("heading", { level: 1, name: "Pipeline" }).waitFor();
      await page.keyboard.press("g");
      await page.keyboard.press("p");
      await page.getByRole("heading", { level: 1, name: "Scope" }).waitFor();
      // Step 2: add an out-of-scope rule from the keyboard.
      await keyOn(page, w, /^Add rule/, "Enter", { tag: "button" });
      await page.getByRole("dialog", { name: "Add rule" }).waitFor();
      await expect(w, activeIs(page, () => document.activeElement?.id === "a-p"), "the Pattern field did not take focus when the dialog opened");
      await page.keyboard.type("*.beta.acme.example");
      await keyOn(page, w, /^Out of scope/, "Space");
      await page.getByText("Detected kind: wildcard").waitFor();
      await keyOn(page, w, /^Add rule$/, "Enter", { tag: "button" });
      await page.getByRole("dialog", { name: "Add rule" }).waitFor({ state: "detached" });
      await expect(w, announced(page, /rule added/), "adding the rule was not announced");
      await expect(w, focusLost(page).then((x) => !x), "focus fell to the page body after adding the rule");
      await page.getByText("*.beta.acme.example").first().waitFor();
      // Step 3: matching hosts appear under Dropped by scope.
      await page.keyboard.press("g");
      await page.keyboard.press("d");
      await page.getByRole("heading", { level: 1, name: "Dropped by scope" }).waitFor();
    },
  },
  {
    name: "keyboard-j6-third-party",
    state: "seeded",
    query: "&run=running",
    async run(page, vp) {
      const w = `${vp.label} J6 by keyboard`;
      await page.getByRole("heading", { name: "Results so far" }).waitFor();
      // Step 3: the pipeline bar says "7 held, review"; Tab to it.
      await keyOn(page, w, /^7 held, review/, "Enter", { tag: "button" });
      await page.getByRole("heading", { level: 1, name: "Third-party hosts" }).waitFor();
      // Step 4: Skip for a provider, Probe for one host, remember, apply.
      await keyOn(page, w, /^Skip all 2/, "Enter", { tag: "button" });
      const probe = page.getByRole("group", { name: "Decision for careers.acme.example" }).getByRole("button", { name: "Probe" });
      await probe.focus();
      await page.keyboard.press("Enter");
      await expect(w, probe.getAttribute("aria-pressed").then((v) => v === "true"), "Enter did not choose Probe for the host");
      await keyOn(page, w, /Remember for this engagement/, "Space");
      await keyOn(page, w, /^Apply 3 decisions/, "Enter", { tag: "button" });
      await page.getByText("4 hosts point to a third party").waitFor();
      await expect(w, focusLost(page).then((x) => !x), "focus fell to the page body after Apply");
      // Step 5: a remembered decision can be forgotten from the keyboard too.
      await keyOn(page, w, /^Forget Heroku/, "Enter", { tag: "button" });
      await page.getByRole("button", { name: "Forget Heroku" }).waitFor({ state: "detached" });
      await expect(w, focusLost(page).then((x) => !x), "focus fell to the page body after Forget");
    },
  },
  {
    // PRD 15.3: the terms are accepted before onboarding, by keyboard alone, and again when they change.
    name: "terms",
    state: "fresh",
    query: "&terms=new",
    async run(page, vp) {
      const w = `${vp.label} terms`;
      const heading = page.getByRole("heading", { level: 1, name: "Terms of Service and Acceptable Use Policy" });
      await heading.waitFor();
      await expect(w, focusMoves(page, () => document.activeElement?.id === "terms-title"), "focus did not start at the terms heading");
      await page.getByText("Placeholder text").waitFor();
      await scan(page, vp, "terms");
      // Nothing can be accepted before the box is checked.
      const accept = page.getByRole("button", { name: "Accept and continue" });
      await expect(w, accept.isDisabled(), "Accept is enabled before the terms are agreed to");
      // The terms text scrolls with the keyboard, and the box and button are reachable in order.
      await page.keyboard.press("Tab");
      await expect(w, activeIs(page, () => document.activeElement?.getAttribute("role") === "region"), "the terms text is not focusable");
      await page.keyboard.press("Tab");
      await expect(w, activeIs(page, () => document.activeElement?.classList.contains("check") ?? false), "Tab did not reach the checkbox");
      await page.keyboard.press("Space");
      await expect(w, accept.isEnabled(), "Accept stayed disabled after the box was checked");
      await page.keyboard.press("Tab");
      await page.keyboard.press("Enter");
      // Onboarding follows, starting at the welcome screen.
      await page.getByRole("button", { name: "Get started" }).waitFor();
      await expect(w, focusLost(page).then((x) => !x), "focus fell to the page body after accepting");
      await scan(page, vp, "terms-then-welcome");
    },
  },
  {
    // PRD 15.3: a new terms version asks again, before the app.
    name: "terms-changed",
    state: "seeded",
    query: "&terms=changed",
    async run(page, vp) {
      await page.getByRole("heading", { level: 1, name: "Terms of Service and Acceptable Use Policy" }).waitFor();
      await page.getByText("These terms have changed since you last accepted them").waitFor();
      await scan(page, vp, "terms-changed");
      await page.getByRole("checkbox", { name: /I have read and accept/ }).check();
      await page.getByRole("button", { name: "Accept and continue" }).click();
      await page.getByRole("heading", { level: 1, name: "Pipeline" }).waitFor();
    },
  },
  {
    // SET-08, UPD-01: the destinations table, and Updates that say they are not set up.
    name: "settings-privacy-updates",
    state: "seeded",
    async run(page, vp) {
      const w = `${vp.label} privacy and updates`;
      await page.getByRole("button", { name: "Settings", exact: true }).click();
      await page.getByRole("heading", { level: 1, name: "Settings" }).waitFor();
      await page.locator(".subnav").getByRole("button", { name: "Privacy" }).click();
      const table = page.getByRole("region", { name: "Network destinations" });
      await table.waitFor();
      await expect(w, table.getByText("Not set up in this build").count().then((n) => n >= 4), "the destinations that do not exist yet are not marked");
      await expect(w, page.getByText("always run with -duc").count().then((n) => n === 1), "the -duc statement is missing");
      await expect(w, table.getByText("The passive sources you enable in subfinder").count().then((n) => n === 1), "the passive sources row is missing");
      await scan(page, vp, "settings-privacy-destinations");

      await page.locator(".subnav").getByRole("button", { name: "About" }).click();
      await page.getByText("Updates are not set up in this build").first().waitFor();
      const check = page.getByRole("button", { name: "Check now" });
      await expect(w, check.getAttribute("aria-disabled").then((v) => v === "true"), "Check now is not disabled while updates are not set up");
      await page.getByRole("checkbox", { name: "Check for updates, in Updates" }).check();
      await expect(w, page.getByRole("checkbox", { name: "Check for updates, in Updates" }).isChecked(), "the update switch did not turn on");
      await scan(page, vp, "settings-about-updates");

      // SET-09: the licenses open in a dialog, Esc closes it, and focus returns to the button.
      const open = page.getByRole("button", { name: "Open source licenses" });
      await open.focus();
      await page.keyboard.press("Enter");
      const dialog = page.getByRole("dialog", { name: "Open source licenses" });
      await dialog.waitFor();
      await expect(w, dialog.getByText("Copyright (c) 2021 ProjectDiscovery, Inc.").count().then((n) => n === 3), "each tool's MIT text is not shown");
      await scan(page, vp, "settings-about-licenses");
      await page.keyboard.press("Escape");
      await expect(w, focusMoves(page, () => document.activeElement?.textContent?.includes("Open source licenses") ?? false), "focus did not return to the licenses button");
      await page.getByRole("button", { name: "Terms of Service" }).click();
      await page.getByRole("dialog", { name: "Terms of Service and Acceptable Use Policy" }).waitFor();
      await scan(page, vp, "settings-about-terms");
    },
  },
  {
    // SET-04: Test resolvers drops the ones that do not answer, and keeps the list when none do.
    name: "settings-resolvers",
    state: "seeded",
    query: "&resolvers=partial",
    async run(page, vp) {
      const w = `${vp.label} resolvers`;
      await page.getByRole("button", { name: "Settings", exact: true }).click();
      await page.getByRole("heading", { level: 1, name: "Settings" }).waitFor();
      await page.locator(".subnav").getByRole("button", { name: "Resolvers" }).click();
      await page.getByRole("button", { name: "Test resolvers" }).click();
      await page.getByText("3 of 4 resolvers answered").waitFor();
      await scan(page, vp, "settings-resolvers-partial");
      await page.getByRole("button", { name: "Remove it" }).click();
      await expect(w, focusMoves(page, () => document.activeElement?.getAttribute("aria-label") === "Resolvers, one per line"), "focus did not return to the list after removing");
      await expect(w, page.getByLabel("Resolvers, one per line").inputValue().then((v) => !v.includes("8.8.4.4") && v.includes("8.8.8.8")), "the silent resolver was not removed");
      await page.getByText("Saved").first().waitFor();
    },
  },
  {
    name: "settings-resolvers-none",
    state: "seeded",
    query: "&resolvers=none",
    async run(page, vp) {
      const w = `${vp.label} resolvers none`;
      await page.getByRole("button", { name: "Settings", exact: true }).click();
      await page.getByRole("heading", { level: 1, name: "Settings" }).waitFor();
      await page.locator(".subnav").getByRole("button", { name: "Resolvers" }).click();
      await page.getByRole("button", { name: "Test resolvers" }).click();
      await page.getByText("No resolver answered").waitFor();
      await expect(w, page.getByRole("button", { name: /^Remove/ }).count().then((n) => n === 0), "Remove is offered when no resolver answered, which would empty the list");
      await expect(w, page.getByLabel("Resolvers, one per line").inputValue().then((v) => v.split("\n").length === 4), "the list was changed");
      await scan(page, vp, "settings-resolvers-none");
    },
  },
  {
    // SET-02: with no keychain, keys cannot be saved until the user chooses session-only keys.
    name: "settings-keys-no-keychain",
    state: "seeded",
    query: "&keychain=none",
    async run(page, vp) {
      const w = `${vp.label} no keychain`;
      await page.getByRole("button", { name: "Settings", exact: true }).click();
      await page.getByRole("heading", { level: 1, name: "Settings" }).waitFor();
      await page.getByText("never stores keys in plain text").waitFor();
      await expect(w, page.getByLabel("GitHub API key").isDisabled(), "a key field is enabled while there is no keychain");
      await scan(page, vp, "settings-keys-no-keychain");
      const choose = page.getByRole("button", { name: "Keep keys for this session only" });
      await choose.focus();
      await page.keyboard.press("Enter");
      await page.getByText("held in memory for this session only").waitFor();
      await expect(w, focusMoves(page, () => document.activeElement?.getAttribute("aria-label")?.endsWith("API key") ?? false), "focus did not move to the first key field");
      await expect(w, page.getByLabel("GitHub API key").isEnabled(), "key fields stayed disabled after choosing session-only keys");
      await scan(page, vp, "settings-keys-session-only");
    },
  },
  {
    // SET-01: Test key. Works, Rejected and Could not check, each next to its key and announced; one test at a time.
    name: "settings-keys-test",
    state: "seeded",
    query: "&keytest=on",
    async run(page, vp) {
      const w = `${vp.label} key test`;
      await page.getByRole("button", { name: "Settings", exact: true }).click();
      await page.getByRole("heading", { level: 1, name: "Settings" }).waitFor();
      await page.getByRole("button", { name: "Test GitHub key" }).waitFor();
      await scan(page, vp, "settings-keys-test-idle");

      // Busy: the pressed button says so and keeps focus; the other Test buttons wait their turn.
      await page.getByRole("button", { name: "Test GitHub key" }).click();
      const busy = page.getByRole("button", { name: "Testing GitHub key" });
      await busy.waitFor();
      await expect(w, busy.getAttribute("aria-disabled").then((v) => v === "true"), "the Test button does not say it is busy (aria-disabled)");
      await expect(w, page.getByRole("button", { name: "Test SecurityTrails key" }).getAttribute("aria-disabled").then((v) => v === "true"), "another key can be tested while one test runs");
      await expect(w, focusMoves(page, () => document.activeElement?.textContent?.startsWith("Testing") ?? false), "focus left the Test button while it was busy");
      await page.locator(".set-text").getByText("Testing the key with GitHub").waitFor();
      await scan(page, vp, "settings-keys-test-busy");

      // Works: shown next to the key, and read out politely.
      await page.locator(".set-text").getByText("Works. The source accepted it.").waitFor();
      await expect(w, announced(page, /^GitHub key: Works\.$/), "Works was not announced");
      await expect(w, focusMoves(page, () => document.activeElement?.textContent?.startsWith("Test") ?? false), "focus left the Test button after the result");
      await scan(page, vp, "settings-keys-test-works");

      // Rejected, with the provider's name.
      await page.getByRole("button", { name: "Test SecurityTrails key" }).click();
      await page.locator(".set-text").getByText("Rejected by SecurityTrails").waitFor();
      await expect(w, announced(page, /^SecurityTrails key: Rejected by SecurityTrails\.$/), "Rejected was not announced");
      await scan(page, vp, "settings-keys-test-rejected");

      // Could not check, with the reason.
      await page.getByRole("button", { name: "Test VirusTotal key" }).click();
      await page.locator(".set-text").getByText("Couldn't check: VirusTotal did not answer in time").waitFor();
      await expect(w, announced(page, /^VirusTotal key: Couldn't check: VirusTotal did not answer in time\.$/), "Could not check was not announced");
      await scan(page, vp, "settings-keys-test-unchecked");

      // The webview never holds the key: only the masked form is on the page, results included.
      const text = await page.locator("body").innerText();
      await expect(w, Promise.resolve(!/abcdefghijklmnop|0123456789abcdef/.test(text)), "a key, or most of one, is on the page");
    },
  },
  {
    // SET-01: Test key is refused while a run uses the passive sources, and says why.
    name: "settings-keys-test-refused",
    state: "seeded",
    query: "&keytest=busy",
    async run(page, vp) {
      const w = `${vp.label} key test refused`;
      await page.getByRole("button", { name: "Settings", exact: true }).click();
      await page.getByRole("heading", { level: 1, name: "Settings" }).waitFor();
      await page.getByRole("button", { name: "Test GitHub key" }).click();
      await page.getByRole("alert").filter({ hasText: "A run is using the passive sources" }).waitFor();
      await expect(w, page.getByRole("button", { name: "Test GitHub key" }).getAttribute("aria-disabled").then((v) => v == null), "the Test button stayed busy after the refusal");
      await scan(page, vp, "settings-keys-test-refused");
    },
  },
  {
    // SET-03: the origin of each tool.
    name: "settings-tools-origin",
    state: "seeded",
    query: "&origin=pack",
    async run(page, vp) {
      await page.getByRole("button", { name: "Settings", exact: true }).click();
      await page.getByRole("heading", { level: 1, name: "Settings" }).waitFor();
      await page.locator(".subnav").getByRole("button", { name: "Tools" }).click();
      await expect(`${vp.label} tool origin`, page.getByRole("cell", { name: "Tool pack", exact: true }).count().then((n) => n === 3), "the origin of each tool is not shown");
      await page.getByText("Tool packs are not set up in this build").waitFor();
      await scan(page, vp, "settings-tools-origin");
    },
  },
  // ---------- ONB-05: empty states that explain the next step (fixed outside the results screens) ----------
  {
    name: "empty-pipeline",
    state: "seeded",
    query: "&run=none&rules=none",
    async run(page, vp) {
      const w = `${vp.label} empty pipeline`;
      await page.getByRole("heading", { level: 1, name: "Pipeline" }).waitFor();
      await page.getByText("No root domain in scope. Add a domain rule in Scope").waitFor();
      await page.getByText("Nothing has run in this engagement yet.").waitFor();
      await page.getByText("No runs yet").waitFor();
      await scan(page, vp, "empty-pipeline");
      await page.getByRole("button", { name: /^Scope/ }).click();
      await page.getByRole("heading", { level: 1, name: "Scope" }).waitFor();
      await page.getByText("No scope rules yet").waitFor();
      await expect(w, page.getByRole("button", { name: "Add rule" }).first().isVisible(), "an empty scope has no Add rule action");
      await scan(page, vp, "empty-scope");
    },
  },
  {
    name: "empty-scope-out",
    state: "seeded",
    query: "&rules=in",
    async run(page, vp) {
      await page.getByRole("button", { name: /^Scope/ }).click();
      await page.getByRole("heading", { level: 1, name: "Scope" }).waitFor();
      await page.getByText("No out-of-scope rules. Add the program's exclusions").waitFor();
      await scan(page, vp, "empty-scope-out");
    },
  },
  {
    name: "empty-settings-data",
    state: "seeded",
    query: "&engagements=none",
    async run(page, vp) {
      await page.getByRole("button", { name: "Settings", exact: true }).click();
      await page.getByRole("heading", { level: 1, name: "Settings" }).waitFor();
      await page.locator(".subnav").getByRole("button", { name: "Data" }).click();
      await page.getByText("No engagements yet, so nothing is stored.").waitFor();
      await scan(page, vp, "empty-settings-data");
    },
  },
  {
    name: "empty-run-details",
    state: "seeded",
    query: "&run=queued&details=empty",
    async run(page, vp) {
      const w = `${vp.label} empty run details`;
      await page.getByText("Run 4 is queued, position 1").waitFor();
      await page.getByRole("button", { name: "Run details" }).click();
      await page.getByRole("heading", { level: 1, name: "Run details" }).waitFor();
      await page.getByText("No stage has started, so no tool has been used yet.").waitFor();
      await page.getByText("No stage has started yet. The exact arguments").waitFor();
      await page.getByText("No chunks yet.").waitFor();
      await expect(w, page.getByRole("button", { name: "Copy all" }).getAttribute("aria-disabled").then((v) => v === "true"), "Copy all is available with nothing to copy");
      await scan(page, vp, "empty-run-details");
    },
  },

  // ---------- NFR-A4: reduced motion and reduced transparency ----------
  {
    name: "reduced-motion",
    state: "seeded",
    query: "&run=running",
    async run(page, vp) {
      const w = `${vp.label} reduced motion`;
      await page.getByRole("heading", { name: "Results so far" }).waitFor();
      // The longest animation or transition any element would run.
      const longest = () =>
        page.evaluate(() => {
          let t = 0;
          for (const el of document.querySelectorAll("*")) {
            const c = getComputedStyle(el);
            const ds = [...c.transitionDuration.split(","), ...(c.animationName === "none" ? [] : c.animationDuration.split(","))];
            for (const d of ds) t = Math.max(t, parseFloat(d) * (d.trim().endsWith("ms") ? 0.001 : 1));
          }
          return t;
        });
      const looping = () =>
        page.evaluate(
          () => [...document.querySelectorAll(".pipe-stage .live, .progress.indeterminate > span, .skeleton")].filter((el) => getComputedStyle(el).animationName !== "none").length,
        );
      await page.getByRole("button", { name: "Run details" }).click();
      await page.getByRole("heading", { level: 1, name: "Run details" }).waitFor();
      // Clicks a stage button and samples the GSAP thumb on every frame for 700 ms: the positions it passed through.
      const slide = (label) =>
        page.evaluate(async (label) => {
          const seg = document.querySelector('[role="group"][aria-label="Stage"]');
          const btn = [...seg.querySelectorAll("button")].find((b) => b.textContent.trim() === label);
          const thumb = seg.querySelector(".seg-thumb");
          const read = () => Math.round(new DOMMatrix(getComputedStyle(thumb).transform).m41);
          const from = read();
          const seen = new Set([from]);
          btn.click();
          const end = performance.now() + 700;
          await new Promise((done) => {
            const tick = () => {
              seen.add(read());
              if (performance.now() < end) requestAnimationFrame(tick);
              else done(null);
            };
            requestAnimationFrame(tick);
          });
          return { from, to: btn.offsetLeft, steps: [...seen] };
        }, label);
      // Control: without the setting the app does animate, so the checks below mean something.
      await page.emulateMedia({ reducedMotion: "no-preference" });
      const normal = await longest();
      await expect(w, Promise.resolve(normal >= 0.05), `control: without the setting nothing animates (longest ${normal}s)`);
      const a = await slide("Resolve");
      await expect(w, Promise.resolve(a.steps.length > 2), `control: the GSAP thumb should pass through positions on its way (${JSON.stringify(a)})`);
      // Reduced motion: CSS transitions and animations are gone, and the GSAP thumb jumps.
      await page.emulateMedia({ reducedMotion: "reduce" });
      const max = await longest();
      await expect(w, Promise.resolve(max <= 0.001), `with reduced motion an element still animates for ${max}s`);
      await expect(w, looping().then((n) => n === 0), "a looping animation (live dot, indeterminate bar, skeleton) still runs under reduced motion");
      const b = await slide("Probe");
      await expect(w, Promise.resolve(b.steps.length === 2 && b.steps.includes(b.to)), `the GSAP thumb animated under reduced motion instead of jumping (${JSON.stringify(b)})`);
      await scan(page, vp, "reduced-motion");
      await page.getByRole("button", { name: "Back to pipeline" }).click();
      await page.getByRole("heading", { name: "Results so far" }).waitFor();
      await expect(w, looping().then((n) => n === 0), "a looping animation still runs on the Pipeline screen under reduced motion");
      await scan(page, vp, "reduced-motion-pipeline");
    },
  },
  {
    // Without the setting: the glass blurs and is see-through (the control for the next scenario).
    name: "normal-transparency",
    state: "seeded",
    query: "&run=running",
    async run(page, vp) {
      await checkTransparency(page, vp, false);
    },
  },
  {
    // With the OS setting, which reaches the page through the core (system_prefs): solid surfaces.
    name: "reduced-transparency",
    state: "seeded",
    query: "&run=running&transparency=reduce",
    async run(page, vp) {
      await checkTransparency(page, vp, true);
    },
  },
  // ---------- S3 review fixes ----------
  {
    // WCAG 2.1.4: letter shortcuts can be turned off in Settings, Keyboard, and the choice is kept.
    name: "settings-single-key",
    state: "seeded",
    async run(page, vp) {
      const w = `${vp.label} single-key shortcuts`;
      const h1 = (name) => page.getByRole("heading", { level: 1, name });
      const nav = (name) => page.getByRole("navigation", { name: "Main" }).getByRole("button", { name });
      const sw = page.getByRole("checkbox", { name: "Single-key shortcuts" });
      const openKeyboard = async () => {
        await page.keyboard.press("Control+,");
        await h1("Settings").waitFor();
        await keyOn(page, w, /^Keyboard$/, "Enter");
        await page.getByRole("heading", { level: 2, name: "Keyboard" }).waitFor();
      };
      await h1("Pipeline").waitFor();
      await openKeyboard();
      await expect(w, sw.isChecked(), "Single-key shortcuts is not on by default");
      await expect(w, page.getByText(/fire by accident/).count().then((n) => n === 1), "the switch has no plain-words hint");
      await scan(page, vp, "settings-keyboard-single-key-on");
      await sw.focus();
      await page.keyboard.press("Space");
      await expect(w, sw.isChecked().then((x) => !x), "the switch did not turn off");
      await expect(w, announced(page, /Single-key shortcuts are off/), "turning the switch off was not announced");
      await scan(page, vp, "settings-keyboard-single-key-off");
      // G then L does nothing now; a shortcut with Ctrl still works.
      await nav(/^Pipeline/).click();
      await h1("Pipeline").waitFor();
      await page.locator("h1").focus();
      await page.keyboard.press("g");
      await page.keyboard.press("l");
      await page.waitForTimeout(300);
      await expect(w, h1("Live hosts").count().then((n) => n === 0), "G then L still navigated with single-key shortcuts off");
      await page.keyboard.press("Control+,");
      await h1("Settings").waitFor().catch(() => fail(w, "Ctrl+, stopped working with single-key shortcuts off"));
      // The choice survives a reload.
      await page.reload();
      await h1("Pipeline").waitFor();
      await page.locator("h1").focus();
      await page.keyboard.press("g");
      await page.keyboard.press("l");
      await page.waitForTimeout(300);
      await expect(w, h1("Live hosts").count().then((n) => n === 0), "the switch was not kept after a reload");
      await openKeyboard();
      await expect(w, sw.isChecked().then((x) => !x), "the switch shows on after a reload");
      await sw.focus();
      await page.keyboard.press("Space");
      await nav(/^Pipeline/).click();
      await h1("Pipeline").waitFor();
      await page.locator("h1").focus();
      await page.keyboard.press("g");
      await page.keyboard.press("l");
      await h1("Live hosts").waitFor().catch(() => fail(w, "G then L did not work after the switch was turned back on"));
    },
  },
  {
    // NFR-P3: a stream of log batches must not re-render the shell, the screen or the table.
    // The dev build counts renders (src/ui/renderCount.ts); the counts are printed.
    name: "perf-log-stream",
    state: "seeded",
    query: "&run=running",
    async run(page, vp) {
      const w = `${vp.label} log stream`;
      await page.getByRole("heading", { name: "Results so far" }).waitFor();
      // Log panel: keys stay with their lines while the 2,000-line cap trims the oldest.
      await page.waitForFunction(() => document.querySelectorAll(".log-line").length > 5);
      await page.evaluate(() => window.__mock.streamLog(100, 30, 2)); // 3,000 lines
      await page.waitForTimeout(200);
      const rows = await page.locator(".log-line").count();
      await expect(w, Promise.resolve(rows <= 2000 && rows >= 1900), `the log holds ${rows} rows instead of about 2,000`);
      await page.evaluate(() => {
        const last = [...document.querySelectorAll(".log-line")].at(-1);
        last.__probe = last.querySelector(".log-msg").textContent;
      });
      await page.evaluate(() => window.__mock.streamLog(1, 5, 0));
      await page.waitForTimeout(150);
      const kept = await page.evaluate(() => {
        const mine = [...document.querySelectorAll(".log-line")].find((l) => l.__probe);
        return !!mine && mine.querySelector(".log-msg").textContent === mine.__probe;
      });
      await expect(w, Promise.resolve(kept), "a log row's DOM node was reused for another line (index keys)");
      // Results table: render counts while a run streams 20 batches in a second.
      await page.getByRole("navigation", { name: "Main" }).getByRole("button", { name: /^Live hosts/ }).click();
      await page.getByRole("heading", { level: 1, name: "Live hosts" }).waitFor();
      await page.locator('tr[aria-rowindex="2"] td.host').waitFor();
      await page.waitForTimeout(500);
      await page.evaluate(() => { window.__renders = {}; });
      await page.evaluate(() => window.__mock.streamLog(20, 10, 50));
      await page.waitForTimeout(300);
      const r = await page.evaluate(() => ({ ...window.__renders }));
      console.log(`  render counts, 20 log batches, ${vp.label}: ${JSON.stringify(r)}`);
      await expect(w, Promise.resolve((r.Shell ?? 0) <= 1), `the shell rendered ${r.Shell} times while the log streamed`);
      // The results screen itself polls for new rows while a run goes (RES-10), so it may render a time or two.
      await expect(w, Promise.resolve((r.ResultsView ?? 0) <= 2), `the results screen rendered ${r.ResultsView} times while the log streamed`);
      await expect(w, Promise.resolve((r.ResultsTable ?? 0) <= 1), `the results table rendered ${r.ResultsTable} times while the log streamed`);
    },
  },
  {
    // L8: the first log batch of a new run can arrive before run_start answers.
    name: "pipeline-log-early",
    state: "seeded",
    query: "&earlylog=1",
    async run(page, vp) {
      const w = `${vp.label} early log`;
      await page.getByRole("heading", { level: 1, name: "Pipeline" }).waitFor();
      await page.getByText("Last run").waitFor();
      await page.locator("h1").focus();
      await page.keyboard.press("Control+Enter");
      await page.getByRole("heading", { name: "Results so far" }).waitFor();
      await page.waitForTimeout(700);
      const n = await page.locator(".log-line").filter({ hasText: "Run 4 started with the Default profile" }).count();
      await expect(w, Promise.resolve(n === 1), `the first log batch of the new run shows ${n} times, not once`);
    },
  },
  {
    // M3: a failed startup call shows an error with Retry, not a blank window.
    name: "startup-error",
    state: "seeded",
    query: "&fail=terms",
    async run(page, vp) {
      const w = `${vp.label} startup error`;
      const title = page.getByRole("heading", { level: 1, name: "Reconio could not start" });
      await title.waitFor();
      await expect(w, page.getByRole("alert").getByText(/terms could not be read/).count().then((n) => n === 1), "the error does not say what failed");
      await expect(w, focusMoves(page, () => document.activeElement?.id === "startup-error-title"), "focus is not on the error heading");
      await scan(page, vp, "startup-error");
      await page.evaluate(() => window.__mock.heal());
      await keyOn(page, w, /^Retry$/, "Enter");
      await page.getByRole("heading", { level: 1, name: "Pipeline" }).waitFor();
      await expect(w, focusLost(page).then((x) => !x), "focus fell to the page body after Retry");
    },
  },
  {
    name: "startup-error-engagements",
    state: "seeded",
    query: "&fail=engagements",
    async run(page, vp) {
      const w = `${vp.label} startup error, engagements`;
      await page.getByRole("heading", { level: 1, name: "Reconio could not start" }).waitFor();
      await expect(w, page.getByText(/engagement list could not be read/).count().then((n) => n === 1), "the error does not say what failed");
      await page.evaluate(() => window.__mock.heal());
      await page.getByRole("button", { name: "Retry" }).click();
      await page.getByRole("heading", { level: 1, name: "Pipeline" }).waitFor();
    },
  },
  {
    // M4: after one Enter-open, a later pointer-open must not steal focus to the inspector.
    name: "results-inspector-focus",
    state: "seeded",
    async run(page, vp) {
      const w = `${vp.label} inspector focus`;
      await page.getByRole("navigation", { name: "Main" }).getByRole("button", { name: /^Subdomains/ }).click();
      await page.getByRole("heading", { level: 1, name: "Subdomains" }).waitFor();
      const row = (n) => page.locator(`tr[aria-rowindex="${n}"]`);
      const sheet = page.getByRole("complementary", { name: "Inspector" });
      await row(2).locator("td.host").waitFor();
      await row(2).focus();
      await page.keyboard.press("Enter");
      await sheet.waitFor();
      await expect(w, focusMoves(page, () => document.activeElement?.classList.contains("insp-title") === true), "Enter did not move focus to the inspector heading");
      await page.keyboard.press("Escape");
      await sheet.waitFor({ state: "detached" });
      await expect(w, focusMoves(page, () => document.activeElement?.tagName === "TR"), "Esc did not return focus to the row");
      if (vp.width < 760) return; // in a narrow window a click opens the inspector over the table, and focus moves in on purpose
      await row(4).locator("td.host").click();
      await sheet.waitFor();
      await page.waitForTimeout(400);
      await expect(w, activeIs(page, () => document.activeElement?.tagName === "TR" && document.activeElement.getAttribute("aria-rowindex") === "4"), "a click on a row moved focus away from the row");
    },
  },
  {
    // M5 and L10: the focused row stays in the DOM when scrolled away; Home, End and the page keys; Ctrl+A.
    name: "results-keys",
    state: "seeded",
    async run(page, vp) {
      const w = `${vp.label} results keys`;
      await page.getByRole("navigation", { name: "Main" }).getByRole("button", { name: /^Subdomains/ }).click();
      await page.getByRole("heading", { level: 1, name: "Subdomains" }).waitFor();
      const row = (n) => page.locator(`tr[aria-rowindex="${n}"]`);
      await row(2).locator("td.host").waitFor();
      const total = Number((await page.locator("header.bar .count").textContent()).replace(/\D/g, ""));
      const at = () => activeIs(page, () => (document.activeElement?.tagName === "TR" ? Number(document.activeElement.getAttribute("aria-rowindex")) : -1));
      await row(2).focus();
      // Scrolling far away must not drop focus to the body: the focused row stays rendered.
      await page.locator(".table-view").evaluate((el) => { el.scrollTop = 30000; });
      await page.waitForTimeout(400);
      await expect(w, at().then((n) => n === 2), "the focused row was removed from the DOM and focus fell off when the table scrolled");
      await page.keyboard.press("End");
      await expect(w, focusMoves(page, `document.activeElement?.tagName === "TR" && document.activeElement.getAttribute("aria-rowindex") === "${total + 1}"`), "End did not focus the last row");
      await page.keyboard.press("Home");
      await expect(w, focusMoves(page, `document.activeElement?.tagName === "TR" && document.activeElement.getAttribute("aria-rowindex") === "2"`), "Home did not focus the first row");
      await page.keyboard.press("PageDown");
      await expect(w, focusMoves(page, `Number(document.activeElement?.getAttribute?.("aria-rowindex")) > 3`), "PageDown did not move down a page");
      const afterDown = await at();
      await page.keyboard.press("PageUp");
      await expect(w, focusMoves(page, `Number(document.activeElement?.getAttribute?.("aria-rowindex")) < ${afterDown}`), "PageUp did not move up a page");
      await scan(page, vp, "results-keys");
      // Ctrl+A on the header or the scroll area checks every row and selects no page text.
      await page.getByRole("button", { name: "Host", exact: true }).focus();
      await page.keyboard.press("Control+A");
      await expect(w, announced(page, new RegExp(`${total.toLocaleString("en-US")} selected`)), "Ctrl+A on the header did not check every row");
      await expect(w, activeIs(page, () => window.getSelection()?.toString() === ""), "Ctrl+A selected the page text");
      await page.keyboard.press("Escape");
      await page.locator(".table-view").focus();
      await page.keyboard.press("Control+A");
      await expect(w, announced(page, new RegExp(`${total.toLocaleString("en-US")} selected`)), "Ctrl+A on the table region did not check every row");
    },
  },
  {
    // L1: focus after Clear filter and after Retry.
    name: "results-empty-focus",
    state: "seeded",
    query: "&fail=results",
    async run(page, vp) {
      const w = `${vp.label} empty focus`;
      await page.getByRole("navigation", { name: "Main" }).getByRole("button", { name: /^Live hosts/ }).click();
      await page.getByRole("heading", { level: 1, name: "Live hosts" }).waitFor();
      await page.getByText("Results could not be loaded").waitFor();
      await scan(page, vp, "results-load-error");
      await page.evaluate(() => window.__mock.heal());
      await keyOn(page, w, /^Retry$/, "Enter");
      await expect(w, focusMoves(page, () => !!document.activeElement && document.activeElement !== document.body), "focus fell to the page body after Retry");
      await page.locator('tr[aria-rowindex="2"] td.host').waitFor();
      const q = page.getByRole("textbox", { name: "Filter query" });
      await q.fill("host:nothing-like-this.example");
      await q.press("Enter");
      await page.getByText("No rows match this filter").waitFor();
      await keyOn(page, w, /^Clear filter$/, "Enter");
      await expect(w, focusMoves(page, () => document.activeElement?.id === "results-filter"), "focus did not move to the filter field after Clear filter");
    },
  },
  {
    // L2: a filter error that appears after a pause in typing is read out once.
    name: "results-filter-announce",
    state: "seeded",
    async run(page, vp) {
      const w = `${vp.label} filter announce`;
      await page.getByRole("navigation", { name: "Main" }).getByRole("button", { name: /^Live hosts/ }).click();
      await page.getByRole("heading", { level: 1, name: "Live hosts" }).waitFor();
      await page.locator('tr[aria-rowindex="2"] td.host').waitFor();
      const q = page.getByRole("textbox", { name: "Filter query" });
      await q.click();
      await page.keyboard.type("nosuchfield:1");
      await page.locator(".filter-error").waitFor();
      await expect(w, announced(page, /Filter error at character 1: There is no field called/), "the typed filter error was not announced");
      await page.evaluate(() => { document.querySelector("#announcer").textContent = ""; });
      await page.keyboard.type("2");
      await page.locator(".filter-error").waitFor();
      await page.waitForTimeout(900);
      await expect(w, activeIs(page, () => (document.querySelector("#announcer")?.textContent ?? "") === ""), "the same filter error was announced again on the next keystroke");
    },
  },
  {
    // L5: Table density changes the rows.
    name: "results-density",
    state: "seeded",
    async run(page, vp) {
      const w = `${vp.label} density`;
      const height = () => page.locator('tr[aria-rowindex="2"]').evaluate((el) => Math.round(el.getBoundingClientRect().height));
      const live = () => page.getByRole("navigation", { name: "Main" }).getByRole("button", { name: /^Live hosts/ }).click();
      await live();
      await page.getByRole("heading", { level: 1, name: "Live hosts" }).waitFor();
      await page.locator('tr[aria-rowindex="2"] td.host').waitFor();
      await expect(w, height().then((h) => h === 36), "comfortable rows are not 36 px");
      await page.getByRole("button", { name: "Settings", exact: true }).click();
      await page.getByRole("heading", { level: 1, name: "Settings" }).waitFor();
      await page.locator(".subnav").getByRole("button", { name: "Performance" }).click();
      await page.getByRole("group", { name: "Table density" }).getByRole("button", { name: "Compact" }).click();
      await live();
      await page.locator('tr[aria-rowindex="2"] td.host').waitFor();
      await expect(w, height().then((h) => h === 28), "compact rows are not 28 px");
      await expect(w, page.locator("table.dt.compact").count().then((n) => n === 1), "the table does not carry the compact class");
      await scan(page, vp, "results-compact");
      await page.locator(".table-view").evaluate((el) => { el.scrollTop = 4000; });
      await page.waitForTimeout(300);
      await expect(w, page.locator("tbody tr[data-key]").count().then((n) => n > 10), "compact rows did not fill the screen after scrolling");
    },
  },
  {
    // M6: a start refused for scope, for the tool check or by the core takes the user to the Pipeline screen.
    name: "run-refused-scope",
    state: "seeded",
    query: "&scopeblock=1",
    async run(page, vp) {
      const w = `${vp.label} refused, scope`;
      const h1 = (name) => page.getByRole("heading", { level: 1, name });
      await h1("Pipeline").waitFor();
      await page.getByRole("button", { name: /^Scope/ }).click();
      await h1("Scope").waitFor();
      await page.waitForTimeout(300);
      await openPalette(page);
      const labels = await optionLabels(page);
      await expect(w, Promise.resolve(labels.some((l) => l.includes("Run full pipeline") && l.includes("out-of-scope rule"))), "the palette does not give the scope reason next to Run full pipeline");
      await page.keyboard.press("Escape");
      await page.locator("h1").focus();
      await page.keyboard.press("Control+Enter");
      await h1("Pipeline").waitFor();
      await expect(w, focusMoves(page, () => document.activeElement?.hasAttribute("data-run-alert") === true), "the reason did not take focus on the Pipeline screen");
      await expect(w, announced(page, /The run cannot start/), "the refusal was not announced");
      await scan(page, vp, "run-refused-scope");
    },
  },
  {
    name: "run-refused-tools",
    state: "seeded",
    query: "&toolbad=1",
    async run(page, vp) {
      const w = `${vp.label} refused, tools`;
      const h1 = (name) => page.getByRole("heading", { level: 1, name });
      await h1("Pipeline").waitFor();
      await page.getByRole("button", { name: /^Scope/ }).click();
      await h1("Scope").waitFor();
      await page.waitForTimeout(300);
      await page.locator("h1").focus();
      await page.keyboard.press("Control+Enter");
      await h1("Pipeline").waitFor();
      await expect(w, focusMoves(page, () => document.activeElement?.hasAttribute("data-run-alert") === true && /httpx is missing/.test(document.activeElement.textContent ?? "")), "the tool reason did not take focus on the Pipeline screen");
    },
  },
  {
    name: "run-refused-core",
    state: "seeded",
    query: "&startfail=1",
    async run(page, vp) {
      const w = `${vp.label} refused, core`;
      const h1 = (name) => page.getByRole("heading", { level: 1, name });
      await h1("Pipeline").waitFor();
      await page.getByRole("button", { name: /^Scope/ }).click();
      await h1("Scope").waitFor();
      await page.locator("h1").focus();
      await page.keyboard.press("Control+Enter");
      await h1("Pipeline").waitFor();
      await expect(w, focusMoves(page, () => document.activeElement?.hasAttribute("data-run-alert") === true && /core refused/.test(document.activeElement.textContent ?? "")), "the core's refusal did not take focus on the Pipeline screen");
    },
  },
  {
    // L3: a button that works keeps focus (aria-disabled); a failure moves focus to the field or the error.
    name: "busy-buttons-terms",
    state: "seeded",
    query: "&terms=new&slow=1",
    async run(page, vp) {
      const w = `${vp.label} busy, terms`;
      await page.getByRole("heading", { level: 1, name: /Terms of Service/ }).waitFor();
      await page.getByRole("checkbox").check();
      const accept = page.getByRole("button", { name: /^Accept and continue/ });
      await accept.focus();
      await page.keyboard.press("Enter");
      await page.waitForTimeout(200);
      await expect(w, activeIs(page, () => document.activeElement?.textContent?.startsWith("Accept and continue") === true), "focus left the Accept button while it worked");
      await expect(w, accept.getAttribute("aria-disabled").then((v) => v === "true"), "Accept is not aria-disabled while it works");
      await page.getByRole("heading", { level: 1, name: "Pipeline" }).waitFor();
    },
  },
  {
    name: "busy-buttons-forms",
    state: "seeded",
    query: "&slow=1",
    async run(page, vp) {
      const w = `${vp.label} busy, forms`;
      const nav = (name) => page.getByRole("navigation", { name: "Main" }).getByRole("button", { name });
      // Save filter: busy keeps focus; a refused name puts focus on the field.
      await nav(/^Live hosts/).click();
      await page.getByRole("heading", { level: 1, name: "Live hosts" }).waitFor();
      await page.locator('tr[aria-rowindex="2"] td.host').waitFor();
      const q = page.getByRole("textbox", { name: "Filter query" });
      await q.fill("status:2xx");
      await q.press("Enter");
      await page.locator("header.bar .count").getByText(/ of /).waitFor();
      const dialog = page.getByRole("dialog", { name: "Save filter" });
      const save = dialog.getByRole("button", { name: /^Sav/ });
      for (const [name, wantError] of [["Twos", false], ["twos", true]]) {
        await page.getByRole("button", { name: "Saved filters" }).click();
        await page.getByRole("button", { name: "Save current filter" }).click();
        await dialog.getByLabel("Name").fill(name);
        await save.focus();
        await page.keyboard.press("Enter");
        await page.waitForTimeout(200);
        await expect(w, activeIs(page, () => document.activeElement?.textContent?.startsWith("Saving") === true), "focus left Save filter while it worked");
        await expect(w, save.getAttribute("aria-disabled").then((v) => v === "true"), "Save filter is not aria-disabled while it works");
        if (wantError) {
          await dialog.getByRole("alert").getByText(/already exists/).waitFor();
          await expect(w, activeIs(page, () => document.activeElement?.id === "sf-name"), "after a refused name focus is not on the name field");
          await dialog.getByRole("button", { name: "Cancel" }).click();
        } else {
          await dialog.waitFor({ state: "detached" });
        }
      }
      // Create engagement: a name that is taken puts focus on the name field.
      await page.keyboard.press("Control+K");
      await paletteField(page).fill("New engagement");
      await page.keyboard.press("Enter");
      await page.getByRole("heading", { level: 2, name: "New engagement" }).waitFor();
      await page.getByLabel("Name", { exact: true }).fill("globex.example");
      await page.getByRole("checkbox", { name: /I am authorized/ }).check();
      const create = page.getByRole("button", { name: /^Creat/ });
      await create.focus();
      await page.keyboard.press("Enter");
      await page.waitForTimeout(200);
      await expect(w, activeIs(page, () => document.activeElement?.textContent === "Creating"), "focus left Create engagement while it worked");
      await expect(w, create.getAttribute("aria-disabled").then((v) => v === "true"), "Create engagement is not aria-disabled while it works");
      await expect(w, focusMoves(page, () => document.activeElement?.id === "e-name"), "after a refused name focus is not on the name field");
      await scan(page, vp, "engagement-new-name-taken");
    },
  },
  {
    // L4: no per-message role=status nodes; messages go through the announcer.
    name: "status-nodes",
    state: "seeded",
    query: "&resolvers=partial&program=stale",
    async run(page, vp) {
      const w = `${vp.label} status nodes`;
      const stray = () => page.evaluate(() => [...document.querySelectorAll('[role="status"]')].filter((e) => e.id !== "announcer").length);
      await page.getByRole("button", { name: /^Scope/ }).click();
      await page.getByRole("heading", { level: 1, name: "Scope" }).waitFor();
      await page.getByText(/Program scope copied 92 days ago/).waitFor();
      await expect(w, stray().then((n) => n === 0), "the program card inserts a role=status node");
      await page.getByRole("button", { name: "Settings", exact: true }).click();
      await page.getByRole("heading", { level: 1, name: "Settings" }).waitFor();
      await page.locator(".subnav").getByRole("button", { name: "Resolvers" }).click();
      await page.getByRole("button", { name: "Test resolvers" }).click();
      await page.getByText("3 of 4 resolvers answered").first().waitFor();
      await expect(w, announced(page, /3 of 4 resolvers answered/), "the resolver result was not announced");
      await expect(w, stray().then((n) => n === 0), "Resolvers inserts a role=status node");
      await page.locator(".subnav").getByRole("button", { name: "About" }).click();
      await page.getByText("Updates are not set up in this build").first().waitFor();
      await expect(w, stray().then((n) => n === 0), "Updates inserts a role=status node");
    },
  },
  {
    // Mock fidelity: the filter language (port, scheme, error, ip as CIDR) and the errors the UI shows.
    name: "results-filter-language",
    state: "seeded",
    async run(page, vp) {
      const w = `${vp.label} filter language`;
      await page.getByRole("navigation", { name: "Main" }).getByRole("button", { name: /^Live hosts/ }).click();
      await page.getByRole("heading", { level: 1, name: "Live hosts" }).waitFor();
      await page.locator('tr[aria-rowindex="2"] td.host').waitFor();
      const q = page.getByRole("textbox", { name: "Filter query" });
      const count = page.locator("header.bar .count");
      /** How many rows a filter keeps: the number in the bar, or 0 for the no-match state. */
      const rows = async (filter) => {
        await q.fill(filter);
        await q.press("Enter");
        await page.waitForTimeout(500);
        if (await page.getByText("No rows match this filter").count()) return 0;
        return Number(((await count.textContent()) ?? "").split(" of ")[0].replace(/\D/g, ""));
      };
      await expect(w, rows("port:8443").then((n) => n > 0 && n < 200), "port:8443 does not match the second-port responses");
      await expect(w, rows("scheme:https").then((n) => n > 500), "scheme:https matches too few rows");
      await expect(w, rows("scheme:http").then((n) => n === 0), "scheme:http matches https rows");
      await expect(w, rows("error:timeout").then((n) => n > 0), "error:timeout matches nothing");
      await expect(w, page.locator("td .status").first().textContent().then((t) => /Timeout/.test(t ?? "")), "an error:timeout row does not say Timeout");
      await expect(w, rows("ip:203.0.113.0/24").then((n) => n > 500), "ip:203.0.113.0/24 does not match the hosts in that range");
      await expect(w, rows("ip:10.0.0.0/8").then((n) => n === 0), "ip:10.0.0.0/8 matches hosts outside the range");
      for (const [bad, text] of [["port:99999", "port number from 1 to 65535"], ["scheme:ftp", "Use http or https"], ["ip:999.1.1.1", "CIDR range"]]) {
        await q.fill(bad);
        await q.press("Enter");
        await page.locator(".filter-error").getByText(new RegExp(text)).waitFor({ timeout: 3000 }).catch(() => fail(w, `${bad} shows no error naming "${text}"`));
      }
      await scan(page, vp, "results-filter-language-error");
    },
  },
  {
    // Mock fidelity: saved filter limits, and Open in browser for a URL that is gone.
    name: "results-saved-limits",
    state: "seeded",
    async run(page, vp) {
      const w = `${vp.label} saved limits`;
      await page.getByRole("navigation", { name: "Main" }).getByRole("button", { name: /^Live hosts/ }).click();
      await page.getByRole("heading", { level: 1, name: "Live hosts" }).waitFor();
      await page.locator('tr[aria-rowindex="2"] td.host').waitFor();
      const q = page.getByRole("textbox", { name: "Filter query" });
      await q.fill("status:2xx");
      await q.press("Enter");
      await page.locator("header.bar .count").getByText(/ of /).waitFor();
      const dialog = page.getByRole("dialog", { name: "Save filter" });
      const openDialog = async () => {
        await page.getByRole("button", { name: "Saved filters" }).click();
        await page.getByRole("button", { name: "Save current filter" }).click();
        await dialog.waitFor();
      };
      await openDialog();
      await dialog.getByLabel("Name").fill("two\u0007x");
      await dialog.getByRole("button", { name: "Save filter" }).click();
      await dialog.getByRole("alert").getByText(/control characters/).waitFor({ timeout: 3000 }).catch(() => fail(w, "a name with a control character was accepted"));
      await dialog.getByRole("button", { name: "Cancel" }).click();
      await page.evaluate(async () => {
        for (let i = 0; i < 200; i++) await window.__TAURI_INTERNALS__.invoke("saved_filter_save", { view: "live", name: `filter ${i}`, query: "status:2xx" });
      });
      await openDialog();
      await dialog.getByLabel("Name").fill("one too many");
      await dialog.getByRole("button", { name: "Save filter" }).click();
      await dialog.getByRole("alert").getByText(/200 saved filters/).waitFor({ timeout: 3000 }).catch(() => fail(w, "the 201st saved filter was accepted"));
      await scan(page, vp, "dialog-save-filter-cap");
      await dialog.getByRole("button", { name: "Cancel" }).click();
      // Open in browser for a URL that has gone: the core's not_found message is announced.
      await q.fill("");
      await q.press("Enter");
      await page.locator('tr[aria-rowindex="2"]').focus();
      await page.keyboard.press("Enter");
      const sheet = page.getByRole("complementary", { name: "Inspector" });
      await sheet.getByRole("button", { name: /^Open in browser/ }).first().waitFor();
      await page.evaluate(() => window.__mock.dropAllLive());
      await sheet.getByRole("button", { name: /^Open in browser/ }).first().click();
      await expect(w, announced(page, /no longer in the engagement/), "a URL that is gone gave no message");
    },
  },
];

// ---------- run ----------

rmSync(out, { recursive: true, force: true });
const server = await createServer({ root, logLevel: "error", server: { port: 1431, strictPort: false } });
await server.listen();
const base = server.resolvedUrls.local[0];

let browser;
for (const channel of ["msedge", "chrome"]) {
  try {
    browser = await chromium.launch({ channel });
    break;
  } catch {
    /* try the next installed browser */
  }
}
if (!browser) {
  console.error("Microsoft Edge or Google Chrome is needed to run the accessibility check.");
  process.exit(2);
}

for (const vp of VIEWPORTS) {
  for (const s of scenarios) {
    if (only && !s.name.includes(only)) continue;
    // axe needs a page that belongs to an explicit browser context.
    // The clipboard is read back to check what the copy commands wrote.
    const context = await browser.newContext({ viewport: { width: vp.width, height: vp.height }, permissions: ["clipboard-read", "clipboard-write"] });
    const page = await context.newPage();
    page.on("pageerror", (e) => fail(`${vp.label} ${s.name}`, `page error: ${e.message}`));
    await page.goto(`${base}tests/a11y/harness.html?state=${s.state}${s.query ?? ""}`);
    try {
      await s.run(page, vp);
    } catch (e) {
      fail(`${vp.label} ${s.name}`, `scenario stopped: ${e.message.split("\n").map((l) => l.trim()).filter(Boolean).slice(0, 3).join(" ")}`);
      await page.screenshot({ path: join(out, `${vp.label}-${s.name}-stopped.png`) }).catch(() => {});
    }
    await context.close();
    console.log(`${failures.length ? "…" : "✓"} ${vp.label} ${s.name}`);
  }
}

await browser.close();
await server.close();

if (failures.length) {
  console.error(`\n${failures.length} accessibility problem(s):\n`);
  for (const f of failures) console.error(`  ✗ ${f}`);
  console.error(`\nScreenshots: ${out}`);
  process.exit(1);
}
console.log(`\nNo accessibility problems found. Screenshots: ${out}`);

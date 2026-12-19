# Reconio Runner — step by step

How to run Reconio on your Windows PC. Do the steps in order. Each step says what to type and what you should see.

> Applies to Module 2 (the recon pipeline). Updated at the end of every module. See also the [README](../README.md).

---

## Part A — One-time setup

Do Part A only once on a new computer. If your machine is already set up, go straight to Part B.

### Step 1. Open a terminal in the Reconio folder

1. Open **File Explorer** and go to the folder you cloned Reconio into.
2. Click the address bar, type `powershell`, and press **Enter**.

A blue or black window opens. Every command below is typed in this window.

### Step 2. Check the required programs are installed

Type each line and press **Enter**:

```
node --version
cargo --version
```

You should see version numbers, for example `v25.6.1` and `cargo 1.99.0`.

If you see "not recognized", install the missing program, close the terminal, and start again at Step 1:

- Node.js: https://nodejs.org (LTS version)
- Rust: https://rustup.rs. During setup, accept the offer to install **Visual Studio Build Tools** with **Desktop development with C++**.

### Step 3. Install the app's packages

```
npm install
```

Wait until it finishes and you get the prompt back. You should see `added ... packages` or `up to date`.

### Step 4. Download the recon tools

```
npm run fetch-tools
```

You should see:

```
↓ subfinder 2.17.0 ... verified
↓ dnsx 1.3.1 ... verified
↓ httpx 1.12.0 ... verified
```

"verified" means the file's checksum matches the one pinned in `tools.lock.json`. If you see `CHECKSUM MISMATCH`, stop and see Problems at the end of this page.

Setup is done.

---

## Part B — Run Reconio

Do this every time you want to open the app while developing.

### Step 5. Start the app

In the terminal from Step 1, type:

```
npm run tauri dev
```

- **The first start after an update takes 3 to 5 minutes**, because Rust compiles everything. You will see many `Compiling ...` lines. That is normal.
- Later starts take a few seconds.

The Reconio window opens by itself when it is ready.

### Step 6. Go through the setup screens

The very first time, Reconio first shows the **Terms of Service and Acceptable Use Policy**. Read them (the text box scrolls with the arrow keys), tick **I have read and accept**, and click **Accept and continue**. Reconio keeps the version you accepted and the time. If the terms change in a later version, it asks again before anything else. The text in this build is a **placeholder**, and the screen says so: the final legal text still has to be supplied (see "Setting up updates and tool packs" below).

Then Reconio opens a 4-step setup (the step names are along the top):

1. **Welcome:** the Reconio icon and **Get started**. Click it.
2. **Tool check:** subfinder, dnsx and httpx each show **Passed** with their version and "SHA-256 matches". The bottom says "3 of 3 tools ready". Click **Continue**. (If a tool fails, Continue stays disabled and the row says how to fix it.)
3. **API keys (optional):** paste a key for any passive source you have and click **Save**. It shows masked, like `ghp_••••3f2a`, and goes into Windows Credential Manager. Or click **Skip for now**.
4. **First engagement:** fill it in as in Step 7.

If you already created engagements before this update, step 4 also has **Use my existing engagements**, which finishes setup without creating a new one.

The setup never shows again once it is finished.

### Step 7. Create your first engagement

On the **First engagement** step:

1. **Name:** type `acme.example`.
2. **Client:** type `Acme Corp` (optional).
3. Click in the **In scope** box and paste these lines:

   ```
   acme.example
   *.acme.example
   203.0.113.0/24
   https://portal.acme.example/login
   ```

4. Click in the **Out of scope** box and paste:

   ```
   - *.legacy.acme.example
   - status.acme.example
   ```

   A preview appears under the boxes. Check that it shows:
   - every rule with its kind (**Domain**, **Wildcard**, **CIDR**) and **In scope** or **Out of scope**;
   - a yellow note on `portal.acme.example`: "Path /login ignored...";
   - a yellow note on `*.legacy.acme.example`: "legacy.acme.example itself is still in scope..." with an **Exclude it too** button.
5. Notice that **Create engagement** is greyed out.
6. Tick **I am authorized to test this scope.** The button turns orange.
7. Click **Create engagement**.

You land on the **Scope** screen, and the window title changes to `acme.example — Reconio`.

### Step 8. Check the Scope screen

You should see:

- **In scope** list with 4 rules. **Out of scope** list with 2 rules, on a yellow background with an **Out of scope** tag.
- **Root domains** on the right: `acme.example`. These are the only names that will be sent to subfinder's passive sources.
- **Authorization**: your Windows user name and the time.

### Step 9. Test some hosts

Type each value into **Test a host** (top right). The answer appears under the box:

| Type this | You should see |
|---|---|
| `www.acme.example` | **In scope**, decided by `*.acme.example` |
| `x.legacy.acme.example` | **Out of scope**, decided by `*.legacy.acme.example` |
| `203.0.113.5` | **In scope**, decided by `203.0.113.0/24` |
| `other.example` | **Pending**: no name rule matches, but an IP range is in scope, so a scan would resolve it first |

### Step 10. Add a rule

1. Click **Add rule** (top right, orange).
2. **Pattern:** type `*.shop.acme.example`. Under the box it says "Detected kind: wildcard...".
3. Keep **Effect** on **In scope**, tick the authorization box and click **Add rule**.

A green message says "1 rule added." and the rule appears in the In scope list.

Also try **Bulk paste** (next to Add rule): paste several lines, choose **In scope** or **Out of scope** under **Add to**, and check the preview before adding.

### Step 11. Make a second engagement and switch

1. Click the engagement name at the top of the sidebar (`acme.example`). A menu opens.
2. Click **New engagement**. Name it `globex.example`, put `*.globex.example` in In scope, tick the box and create it.
3. Open the menu again and click `acme.example`. Its rules come back, and the globex rule is not among them. Each engagement keeps its own data.

### Step 12. Engagement settings and delete

1. Switch to `globex.example`, then click **Engagement settings** in the sidebar.
2. You see the details, the authorization record, and the storage folder with its size. **Open folder** shows it in File Explorer.
3. Click **Delete engagement**. The red button stays disabled until you type `globex.example` exactly. Type it and confirm.

Reconio switches back to `acme.example`.

### Step 13. Settings

Click **Settings** at the bottom of the sidebar. The sections on the left match the mockup:

- **API keys**: the same list as in setup. Saved keys show masked, with **Replace** and a delete button. On Linux with no keyring running, Reconio says so, never saves a key in plain text, and offers **Keep keys for this session only** (kept in memory, gone when you close Reconio).
- **Tools**: each tool with its version, its **Origin** (**Bundled**, **Tool pack** or **Custom, not verified**), a green shape and **Verified**, plus threads, rate limit and timeout. Change a number and click elsewhere to save it ("Saved" appears in the top bar). A value outside the limits shows a red message and is not saved.
- **Resolvers**: one IP per line, then **Save**. **Test resolvers** sends each one a single DNS question for example.com and lists the ones that did not answer within 3 seconds, with **Remove it** to drop them and save the list. If none answer, nothing is removed.
- **Performance**, **Data** (your data folder and the size of each engagement), **Privacy** (the switches, and a table of every network destination other than recon traffic) and **About** (app and tool versions, **Open source licenses** with the MIT text of each tool, the terms you accepted, and **Updates**).
- **Updates** (in About) says **Updates are not set up in this build**. That is expected until the founder sets up an update service and signing key.

### Step 14. Run the pipeline

> Only run Reconio against targets you are authorized to test. For a quick check, Reconio's own smoke test uses `example.com`, the domain reserved for examples.

1. Make a new engagement called `example.com` with only `example.com` in **In scope** (no wildcard), tick the authorization box and create it.
2. Click **Pipeline** in the sidebar. Keep the profile on **Default**. Under **Root domains** you see `example.com` with a green tick: **In scope**.
3. Click **Run full pipeline** (or press **Ctrl Enter**).

You should see:

- The **Enumerate**, **Resolve** and **Probe** cards fill in, one after another. Each shows In, Out, Dropped and Errors. **Bruteforce** stays **Off**; it isn't built yet.
- **Found**, **Resolved** and **Live** counts grow, with Live split by status (2xx, 3xx, 4xx, 5xx, errors).
- The **log** at the bottom shows each step. Try the **Info**, **Warnings** and **Errors** filters and the search box.
- A **pipeline bar** floats at the bottom of every screen while the run is going.
- Any other `*.example.com` names that subfinder finds are out of your scope (only `example.com` is in), so they're dropped at **scope check 2**. The number shows next to **Dropped by scope** in the sidebar.

### Step 15. See what was dropped and why

Click **Dropped by scope**. Each row shows the value, the stage, the check (2, 3 or 4), the reason in words and the rule that decided it. Use the buttons along the top to show one check at a time.

### Step 16. Pause, resume and stop

Start another run (Step 14), then:

1. Click the **pause** button on the pipeline bar. A yellow **Run N is paused** banner appears. Everything found so far is kept.
2. Click **Resume run**. Only the unfinished chunks run again; it doesn't start over.
3. Click the **stop** button on the pipeline bar and confirm. The run ends, and its results are kept.

Closing Reconio during a run pauses it. If Reconio is killed instead (for example from Task Manager), the next launch says the run was **interrupted** and offers **Resume run** or **Discard the rest**.

If a chunk keeps failing, a red banner names it after two automatic retries, with **Retry chunk** and **Skip**. The rest of the run carries on meanwhile.

### Step 17. Run details

On the Pipeline screen, click **Run details**. You see the tool versions, the **exact arguments** of each stage (with **Copy all**), the chunks of each stage with their tries and output counts, and the profile saved with the run. API keys never appear here: they reach subfinder in a temporary file.

### Step 18. Third-party hosts

When an in-scope host's CNAME points to a service like Shopify or Zendesk, or somewhere Reconio doesn't recognise, the host is **held** before the probe stage. The pipeline bar shows **N held, review**.

1. Click it. The **Third-party hosts** screen groups the held hosts by provider, with each host's CNAME chain and IP.
2. Choose **Probe** or **Skip** per host, or **Probe all** / **Skip all** per provider. Tick **Remember for this engagement** to reuse your choice in later runs.
3. Click **Apply decisions**. Hosts you chose to probe are probed as part of the same run.

In **Engagement settings → Third-party hosts** you can set what happens without asking (**Ask**, **Probe** or **Skip**) and whether CDN hosts count as third parties.

With `example.com` you may not see any held hosts. That's expected.

### Step 19. Close the app

Close the Reconio window. Next time, it reopens on the last engagement you used.

---

## Part C — Run the tests (optional)

### Step 20. Run the tests

In the terminal, in the Reconio folder:

```
npm run test:rust
```

Wait for it to finish (the pipeline tests take about 15 seconds). Look for these lines:

```
test result: ok. 137 passed; 0 failed
test result: ok. 2 passed; 0 failed
test result: ok. 12 passed; 0 failed; 1 ignored
test result: ok. 6 passed; 0 failed
```

In order, these are: the unit tests, the **orphan test** (Reconio is killed the hard way and no tool may outlive it), the **pipeline runs** against a fake tool, and the **scope regression suite** (35 real-world scope decisions, 7 paste-parsing cases and 4 randomised checks). If the scope suite ever fails, the release is blocked.

The `1 ignored` is a smoke test with the real tools against `example.com`. It needs the network, so it only runs when you ask:

```
cd src-tauri
cargo test --test pipeline real_tools -- --ignored
cd ..
```

If any test says `FAILED`, copy the output into a bug report.

Then run the accessibility check (Microsoft Edge must be installed; it is on every Windows 11 PC):

```
npm run test:a11y
```

It opens every screen and dialog in a hidden Edge window, at full size and at 200% zoom, and checks them for accessibility problems. The last line should be:

```
No accessibility problems found. Screenshots: ...\Reconio\test-results\a11y
```

The screenshots folder shows every screen it checked. If it lists problems, copy the output into a bug report.

### Try zoom in the app

In the running app, press **Ctrl +** a few times. Everything gets bigger and nothing is cut off; at 200% the sidebar moves above the content. **Ctrl 0** goes back to normal size.

---

## Part D — Make an installer (optional)

### Step 21. Build the installer

```
npm run tauri build
```

This takes 5 to 10 minutes the first time. When it finishes, the last lines show where the installers are:

```
Finished 2 bundles at:
  ...\src-tauri\target\release\bundle\msi\Reconio_0.1.0_x64_en-US.msi
  ...\src-tauri\target\release\bundle\nsis\Reconio_0.1.0_x64-setup.exe
```

### Step 22. Install and open Reconio

1. In File Explorer, open `src-tauri\target\release\bundle\nsis\` inside the Reconio folder.
2. Double-click `Reconio_0.1.0_x64-setup.exe` and follow the installer.
3. If Windows shows **"Windows protected your PC"**, click **More info**, then **Run anyway**. This appears because the app is not code-signed yet.
4. Open **Reconio** from the Start menu. It uses the same engagements as the dev app.

---

## Where your data is

All engagements are stored in `%APPDATA%\Reconio`. Paste that into the File Explorer address bar to open it.

- `app.db` is the list of engagements.
- `engagements\<id>\engagement.db` holds one engagement's scope, runs, results and drops.
- `engagements\<id>\logs\` holds each run's log as NDJSON, one JSON object per line.

**To start again from an empty app**, close Reconio and delete the `%APPDATA%\Reconio` folder. This deletes every engagement.

---

## Problems

| What you see | What to do |
|---|---|
| `'node' is not recognized` or `'cargo' is not recognized` | Install the program (Step 2), close the terminal, and open a new one |
| `Port 1420 is already in use` | Reconio is already running in another terminal. Close that one, then run Step 5 again |
| `manifest.json` or `binaries\subfinder... doesn't exist` | The tools were not downloaded. Run Step 4 |
| `CHECKSUM MISMATCH` in Step 4 | The download is broken or not the pinned version. Run Step 4 again. If it keeps happening, open an issue. Never edit the checksum |
| A tool shows **Does not match the build** or **Missing** | Run `npm run fetch-tools -- --force`, then Step 5 again |
| `link.exe not found` | Install Visual Studio Build Tools with **Desktop development with C++** (Step 2) |
| **Create engagement** stays grey | Fill in the name and tick **I am authorized to test this scope** |
| "An engagement called ... already exists" | Names must be unique, and capital letters don't make a name different. Pick another name |
| **Run full pipeline** stays grey | A root domain is missing or fails scope check 1. The message under **Root domains** says why; fix it in **Scope** |
| A red banner says a chunk **failed** | The tool kept exiting with an error, usually a network problem. Click **Retry chunk**, or **Skip** to leave it out |
| A red box says **This screen stopped working** | Click **Reload**. If it comes back, open an issue with a screenshot of the box |

---

## Setting up updates and tool packs (founder only)

Reconio has the machinery for app updates, tool packs, crash reports and licensing, **switched off**. Nothing below is set up in the build you are running, and Reconio says so on screen instead of pretending. No endpoint, key or domain is invented anywhere in the code: each one is an empty constant that you fill in.

| Feature | State in this build | What you must supply |
|---|---|---|
| App updates (UPD-01) | Off. **Settings → About → Updates** says "Updates are not set up in this build". | An update endpoint (the URL of `latest.json`) and an updater signing key |
| Tool packs (UPD-06) | Off. The manifest format, signature check and `tools/` lookup exist; there is no download code. | A tool-pack service URL and an Ed25519 signing key |
| Crash reports | Off. Crashes are written to a local file (`crash.log`, scrubbed) and nothing is sent. | A crash-report service, and the upload code |
| Usage statistics | Off. Nothing is collected. | A statistics service, and the collection code |
| Licensing (UPD-05) | Not built. A pricing decision is open (PRD Q1). | The decision |
| Code signing | Not set up (the installer shows "Windows protected your PC"). | A signing certificate or Azure Trusted Signing |
| Terms of Service and Acceptable Use Policy | Placeholder text, marked as such on screen. | The final legal text |

Every network call Reconio makes, other than recon traffic, goes through one table in `src-tauri/src/privacy.rs`. Settings → Privacy shows that table, and the code that connects checks the matching switch first. When the switch is off, nothing connects.

### Create the updater key

The updater verifies every update against a public key before installing it. Make the key pair once, on a machine you trust:

```
npx tauri signer generate -w "$HOME/.tauri/reconio-updater.key"
```

It asks for a password, writes the **private key** to that file and prints the **public key**.

- **The private key and its password never go in the repository.** Not in a file, not in `tauri.conf.json`, not in a commit message. Keep the file in a password manager. In CI, store them as secrets named `TAURI_SIGNING_PRIVATE_KEY` and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`; the build uses them to sign each release.
- **The public key** goes in `src-tauri/src/privacy.rs`, in `UPDATE_PUBKEY` (paste the printed text between the quotes). The update URL goes in `UPDATE_ENDPOINT`, as `Some("https://.../latest.json")`.
- If you lose the private key, no installed copy of Reconio can accept an update signed with a new one. Back it up.

Reconio treats updates as set up only when both constants are filled in. Until then **Check now** stays disabled and `update_check` refuses.

When you do release updates, also set `"createUpdaterArtifacts": true` under `bundle` in `src-tauri/tauri.conf.json` so each build produces the signed update files.

An update is never applied while a run is active (UPD-03): the install is refused until the run ends or you stop it.

### Create the tool-pack key

A tool pack is a newer build of subfinder, dnsx or httpx that you have tested and signed. Reconio checks a pack's **manifest** with an Ed25519 key, separate from the updater key. Node can make one, with no extra tools:

```
node -e "const c=require('node:crypto');const k=c.generateKeyPairSync('ed25519');require('node:fs').writeFileSync('toolpack-private.pem',k.privateKey.export({type:'pkcs8',format:'pem'}));console.log(k.publicKey.export({type:'spki',format:'der'}).subarray(-32).toString('hex'))"
```

It prints the **public key** as 64 hex characters and writes the private key to `toolpack-private.pem`. Keep that file out of the repository, exactly like the updater key.

- Put the 64 hex characters in `TOOLPACK_PUBKEY` in `src-tauri/src/privacy.rs`, and the manifest URL in `TOOLPACK_ENDPOINT`. While `TOOLPACK_PUBKEY` is empty, every pack is refused and the bundled tools are always used.
- The manifest is a JSON file with two fields: `payload` (the manifest as JSON text, exactly as signed) and `signature` (the Ed25519 signature of those bytes, in base64). The payload lists `schema` (1), `issued_at` and `tools`, and each tool has `tool`, `version`, `platform` (a Rust target such as `x86_64-pc-windows-msvc`), `url`, `sha256` and `min_app`.
- Reconio reads installed packs from `%APPDATA%\Reconio\tools\` (`manifest.json` and `<tool>\<version>\<tool>.exe`). It uses a pack only if the manifest signature verifies, the entry matches the tool and the platform, the app is at least `min_app`, and the file's SHA-256 equals the entry's. Otherwise it uses the bundled tool.
- Downloading packs is **not written yet**: it is added together with the service and its endpoint.

# Codex HUD

[中文说明](README.zh.md) · [MIT license](LICENSE)

A five-row status line for Codex CLI. It shows the active model, Git state, context use, rate limits and session details below the prompt. It runs locally as a stdio MCP server, using the status snapshot supplied by Codex.

```text
◈ Model   [GPT-Demo ◑ high] │ Standard │ Daybreak off │ ● working
⑂ Project /workspace/demo │ git:(main*) │ openai │ v0.179.0
◌ Context ████████░░░░░░░░░░░░ 40% (40k/100k) used │ ↓ 79k in  ↑ 371 out
◷ Usage   5h ░░░░░░░░░░ 0% left │ Weekly ████████░░ 81% left
ⓘ Session Refine the footer │ Custom permissions │ on-request
```

Illustrative values. Codex chooses the icons and wraps fields to fit the terminal. Context measures **tokens used**. Both quota bars show **capacity remaining** by default. An exhausted five-hour limit leaves the weekly bar visible. A ↻ marks the next reset.

## Quick start

Use Node.js 22.18+ and a Codex CLI with custom status line providers. Tested with Codex CLI 0.179.0 and Node.js 26. Git is optional at runtime. No build step, extra API key or Claude Code installation is needed.

```sh
git clone https://github.com/aidenpan0x/codex-hud.git
cd codex-hud
npm run preview
```

The preview uses [sample data](codex/sample.json). To register the provider, run this from the same directory in a POSIX shell on the host running Codex.

```sh
codex mcp add codex-hud -- "$(command -v node)" "$PWD/codex/server.mjs"
```

Start a new Codex conversation. Open `/statusline`, select **Choose a status line provider**, then **Codex HUD**. Keep the checkout in place because the registration uses its absolute path.

To switch back, select **Default status line** in the same menu. To remove the registration, run `codex mcp remove codex-hud`.

## Native macOS window

To keep launching with `codex`, run `npm run build:window` from the checkout with Xcode command line tools installed. Append `"--window"` after the script path in the existing `[mcp_servers.codex-hud]` args array. Enable `display.fullPanel` and the desired metrics in `codex/local.json` as described below.

A newly started provider opens the companion on the first snapshot and keeps the first three rows in the terminal. Click the terminal icon in the menu bar to hide or reopen the window. The window shows Paused after 15 seconds without updates and exits with the provider. Only rendered fields pass through its local pipe. Remove `"--window"` to disable it. This mode does not require tmux.

## Compact terminal footer

Codex CLI 0.179.0 limits its fullscreen footer to four rows including hints. With tmux installed and at least 16 terminal rows, run either command below to show the HUD directly below the input area. The launcher selects the provider and suppresses duplicate native rows when the panel receives the HUD. This mode needs neither `--window` nor manual selection via `/statusline`.

```sh
./codex/codex-hud.mjs
./codex/codex-hud.mjs resume --last
```

The launcher starts a private tmux server and runs `codex --no-daemon`. Rendered content travels over a per-launch Unix socket. Exiting closes the panel. The regular `codex` command and existing tmux sessions are unchanged. Missing context and quota data appear as `—`. Long fields wrap. Press F8 to cycle through pages when space is limited. Use `npm run preview -- --panel` to preview sample data.

### Full panel

Model, project and usage stay at the top. The two quotas share a row when space permits. Related details sit side by side below them, with no empty rows. F8 keeps the summary visible when there is room. Preview this layout with `npm run preview -- --inline`.

Set `display.fullPanel` to `true` in `codex/local.json` and relaunch. See the [full example](README.zh.md#全信息模式) for individual display switches. Set it to `false` to restore six rows. The panel grows to fit the content. Cache hit rate divides cache reads by total input. Quota pace measures percentage points consumed per hour in each window. Average output speed includes tool time. Codex supplies session costs and credits when available. The panel does not estimate daily or weekly costs. Enabling `showAuth` shows the workspace headline if provided.

Full mode queries local Codex SQLite metadata in read-only mode for the current thread's timing, event counts, subagent count and goal status. Counts cover recorded events only. No message text, tool arguments or outputs are selected. Unavailable metrics appear as `—`.

## Configuration

Override [the defaults](codex/config.json) in `codex/local.json`, then restart the provider. This example hides the session title, shows the last two path components and switches both quota bars to consumed percentages.

```json
{
  "pathLevels": 2,
  "display": { "showSessionName": false, "usageValue": "percent" },
  "colors": { "context": "#68D4EB" }
}
```

The provider reads per-thread state from `com.openai/codex-statusline-state` in the MCP resource request. Missing fields are omitted. Quotas use 300-minute and 10,080-minute windows. Git status is sampled locally in the thread's working directory and cached for three seconds. Set `gitStatus.enabled` to `false` to disable it. The provider does not read chat transcripts or save account data.

## Development

```sh
npm ci
npm test
npm run typecheck
npm run test:codex
```

The last command requires the Codex CLI on PATH. It launches an isolated app server with a temporary home, checks provider discovery and reads two synthetic thread snapshots. It leaves the user's Codex settings unchanged.

## Credits

Adapted from [Claude HUD v0.23.0](https://github.com/jarrodwatts/claude-hud/tree/34bd955b6d42937ab6f34e3bee7c6b3deeade1a7) by Jarrod Watts and contributors. This project reuses its formatting, configuration, Git probes and tests. The [Codex adapter](codex/render.mjs) maps thread snapshots into those components and converts the result into Codex UI elements. The upstream MIT notice is retained in [LICENSE](LICENSE).

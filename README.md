# Codex HUD

[中文说明](README.zh.md) · [Install](#install-the-compact-footer) · [Configure](#configuration) · [Troubleshoot](#troubleshooting) · [Update or uninstall](#update-or-uninstall) · [MIT license](LICENSE)

See your model, project, quotas and session statistics below the Codex CLI prompt. The compact footer keeps the summary and details in one terminal. It pairs fields on wide screens and wraps them on narrow ones. Press **F8** to cycle through pages when space is limited.

```text
◈ Model   [GPT-Demo ◑ high] │ Standard │ Daybreak off │ ● working
⑂ Project /workspace/demo │ openai │ v0.179.0
◷ Usage   5h ░░░░░░░░░░ 0% left │ Weekly ████████░░ 81% left
⑂ Git     git:(main*)                             ◌ Context █░░░░░░░░░░░░░░░░░░░ 3% (9k/258k) used
ⓘ Tokens  ↓ 79,400 in │ ↑ 371 out │ 79,771 total  ⓘ Cache   read 70,000 │ write 0 │ other 9,400 │ hit 88.2%
ⓘ Session Refine the footer                       ⓘ Thread  fixture-a │ standard │ UI v1
ⓘ Access  Workspace │ FS restricted               ⓘ Review  on-request │ reviewer user
ⓘ Time    — │ age — │ last turn —                 ⓘ Turns   — turns │ active — │ avg — out/s
ⓘ Tools   shell — │ edits — │ search —            ⓘ Agents  spawned —   ⓘ MCP  calls —   ⓘ Skills  invocations —
ⓘ Tasks   plans —                                 ⓘ Cost    USD — │ credits —
```

Sample values. **Context shows tokens used. Usage shows quota remaining.** The weekly quota stays visible when the five-hour quota runs out. A `↻` marks the next reset. A dash (`—`) means the data is unavailable.

## Install the compact footer

Use Git, Node.js 22.18+, tmux, a Codex CLI with custom status line providers and a terminal at least 16 rows tall. Tested with Codex CLI 0.179.0 and Node.js 26. You can skip the build, `npm install`, manual MCP registration and `/statusline`.

For a fresh installation, run these commands in zsh. If you already have a checkout, see [Update or uninstall](#update-or-uninstall).

```sh
git clone https://github.com/aidenpan0x/codex-hud.git "$HOME/.local/share/codex-hud"
cd "$HOME/.local/share/codex-hud"
./install.sh --zsh
```

**Open a new terminal tab**, enter your project and run `codex`. Look for Model, Project and Usage followed by the details. Restarting Codex in an existing tab leaves the old zsh configuration in memory.

| Task | Run from your project |
| --- | --- |
| Start immediately in an existing tab or another shell | `~/.local/bin/codex-hud` |
| Enable automatic startup in the current zsh tab | `source "$HOME/.local/share/codex-hud/codex/hud.zsh"`, then `codex` |
| Continue the last session | `~/.local/bin/codex-hud resume --last` |
| Pass options such as a model selection | `~/.local/bin/codex-hud -m MODEL_ID`, replacing `MODEL_ID` with an available model |
| Bypass the zsh function once | `command codex` |

### What the installer changes

- The [installer](install.sh) copies the [full configuration example](codex/local.example.json) to `codex/local.json` in the checkout. It preserves an existing file.
- It links `~/.local/bin/codex-hud` to `codex/codex-hud.mjs` in the checkout. Keep that directory in place. Use `codex-hud` directly if `~/.local/bin` is on your `PATH`.
- With `--zsh`, it backs up an existing `~/.zshrc` and appends the [zsh function](codex/hud.zsh) once. It uses `.zshrc` under `ZDOTDIR` if you exported that variable. Existing aliases and functions named `codex` take precedence. Only interactive launches with bare `codex`, `codex resume` or `codex fork` automatically use the footer. Calls such as `codex exec` go to the original CLI.
- For other shells or to leave shell configuration untouched, run `./install.sh` instead. Both options leave `~/.codex/config.toml` untouched.

The launcher starts a private tmux server and runs `codex --no-daemon`. A per-launch Unix socket carries the rendered content. When the panel receives it, Codex suppresses duplicate HUD rows in the native footer. Exiting Codex closes the panel. Existing tmux sessions are unchanged.

## Configuration

With the installation path above, edit `~/.local/share/codex-hud/codex/local.json` and restart the HUD. Add only the [defaults](codex/config.json) you want to override. Merge this example into the existing file to keep the other display settings.

```json
{
  "pathLevels": 2,
  "display": {
    "fullPanel": true,
    "showSessionName": false,
    "usageValue": "remaining",
    "timeFormat": "both"
  },
  "colors": { "context": "#68D4EB" }
}
```

| Setting | Effect |
| --- | --- |
| `display.fullPanel` | The installation template enables full details. Set this to `false` to restore six rows |
| `display.usageValue` | `remaining` shows the percentage left. `percent` shows the percentage used |
| `display.timeFormat` | `both` shows the countdown and reset time. `relative` shows only the countdown |
| `display.showPromptCache`, `display.showCacheHitRate` | Toggle cache usage and hit rate separately |
| `display.showTools`, `display.showMcp`, `display.showSkills` | Toggle tool, MCP and skill counts separately |
| `display.showAuth` | Show the workspace headline when available. Set to `false` to hide both the headline and account label |
| `display.showAuthUser` | With `showAuth` enabled, add the signed-in user to Project. Off by default |
| `display.authUserFullEmail` | Include the email domain. The default shows only the part before `@` |
| `display.authUserLength` | Limit the label to 8 characters by default. Set to `0` to show it in full |
| `gitStatus.enabled` | Set to `false` to disable Git queries |

To display the full email, set `showAuth`, `showAuthUser` and `authUserFullEmail` to `true` and `authUserLength` to `0` under `display`. The address will be visible in the terminal and screenshots. When enabled, the HUD reads the email claim from the local ChatGPT ID token in `$CODEX_HOME/auth.json` (default `~/.codex/auth.json`). It checks for account changes on each refresh. API key logins and sessions without a readable email have no label. The HUD never renders tokens.

From the checkout, run `npm run preview -- --panel` to preview your settings with [sample data](codex/sample.json). Use `npm run preview -- --inline` to force the full layout for that preview without editing the file.

## Troubleshooting

If you only see shortcut hints, exit Codex and run `~/.local/bin/codex-hud` in your project. If the footer appears, the launcher works. Check whether zsh loaded the function.

```sh
whence -w codex
ls -l "$HOME/.local/bin/codex-hud"
node --version
tmux -V
tput lines
```

| Symptom | What to check |
| --- | --- |
| `whence -w codex` prints `codex: command` | Run `./install.sh --zsh` from the checkout and open a new tab. Expect `codex: function` |
| It prints `function` but the footer is missing | Check for at least 16 terminal rows and a working tmux. Run `type codex` to identify other functions. Use the launcher directly for CLI flags |
| Only six rows appear or some metrics are missing | The installer preserves old settings. Compare `display.fullPanel` and the other switches with the [template](codex/local.example.json), then relaunch |
| The installer prints `Refusing to replace` | Inspect the existing file or symlink with the `ls -l` command above. Prefer updating the original checkout. Check what owns the path before changing it |
| The macOS window still appears | Remove `"--window"` from the old `[mcp_servers.codex-hud]` arguments, exit the old session and use the compact launcher |
| Some fields show `—` | A new session may have no completed turns. Values Codex does not supply stay unavailable |

## Update or uninstall

Update in the original checkout. The last command also enables automatic startup for users upgrading from an earlier release. Omit `--zsh` for other shells.

```sh
cd "$HOME/.local/share/codex-hud"
git pull --ff-only
./install.sh --zsh
```

If Git reports conflicting edits, inspect `git status --short` and save your local changes first. The installer keeps `codex/local.json` and skips an existing marked zsh block. To update the function itself, back up `.zshrc` and compare its block with [hud.zsh](codex/hud.zsh).

To uninstall, remove the block from `# Codex HUD:` through `# End Codex HUD` in `.zshrc`. Confirm that `~/.local/bin/codex-hud` points to this checkout before removing just that symlink. Open a new tab. You can keep the checkout and your settings.

## Other display modes

### Native Codex status line

This mode works without tmux. Codex CLI 0.179.0 limits the native footer to four rows including hints. Run these commands from the checkout.

```sh
codex mcp add codex-hud -- "$(command -v node)" "$PWD/codex/server.mjs"
command codex
```

Open `/statusline` and select **Choose a status line provider → Codex HUD**. Keep the checkout in place because the registration uses its absolute path. Choose **Default status line** to switch back. Only manual registrations need `codex mcp remove codex-hud`.

### Native macOS window

Set up the native status line first. Run `npm run build:window` from the checkout with Xcode command line tools installed. Append `"--window"` after the script path in the existing `[mcp_servers.codex-hud]` args array. Enable `display.fullPanel` for full details. Use `command codex` to bypass the zsh function.

The provider opens the companion on the first snapshot and keeps the first three rows in the terminal. Click the terminal icon in the menu bar to hide or reopen the window. It shows Paused after 15 seconds without updates and exits with the provider. Only rendered fields pass through the local pipe. Remove `"--window"` to disable it.

## Metrics and privacy

The HUD reads the current thread's status from the Codex MCP snapshot. Git queries run in the project directory and are cached for three seconds. Full mode also reads local Codex SQLite metadata for the current thread's timing, event counts, subagent count and goal status. These read-only queries exclude message bodies, tool arguments and outputs.

Cache hit rate divides cache reads by total input. Quota pace measures percentage points consumed per hour. Output speed includes time spent waiting for tools. Costs and credits come from the session data supplied by Codex. Counts cover only the events your version records.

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

# Codex HUD

[中文说明](README.zh.md) · [Install](#install) · [Sessions](#sessions) · [Configure](#configuration) · [Troubleshoot](#troubleshooting) · [Update or uninstall](#update-or-uninstall) · [MIT license](LICENSE)

Codex HUD is a Rust launcher for the Codex CLI. It starts a private tmux session with Codex in the upper pane and your model, quotas, Git status and session statistics below. Focus stays in Codex. Press **F8** to cycle through pages.

Scroll over the upper pane to browse the transcript. In fullscreen mode Codex handles the wheel. When the CLI does not request mouse events, scrolling up opens tmux scrollback. Press **q** to leave copy mode. Scrolling over the HUD keeps focus in Codex.

Here are a few sample rows from a wide terminal.

```text
[GPT-Demo ◔ medium] /workspace/demo git:(main* ↑1 [+33 -43]) │ "Refine the footer" │ Codex v0.179.0 │ ⏱ 6m 14s │ out: 47.8 tok/s
~metrics.rs(+31 -40) ~panel.rs(+2 -3)
Context ██░░░░░░░░ 15% (45k/300k) │ Usage 5h ░░░░░░░░░░ 0% left │ Weekly ████████░░ 81% left
Cache hit 96.7% │ Approx RAM ████░░░░░░ 9.1 GB / 24 GB (38%) │ Cost ~$0.86 │ Tokens 1.3M (in: 43k, cache: 1.3M, out: 10k)
4 MCP calls │ ○ idle │ perm: on-request │ sandbox: workspace-write │ 2 turns
Started: 2026-12-21 21:27 │ Last 09s ago
──────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────
✓ run_command ×7 │ ✗ run_command ×2 │ ✓ edit_file ×4 │ Skills (2): review, verify │ MCPs (1): codegraph
```

By default, **Usage shows quota remaining and Context shows tokens used**. The five-hour and weekly quotas appear separately. A `↻` marks the next reset. A dash (`—`) means the value is unavailable.

During normal updates, the HUD writes only changed characters and styles on the visible page. An unchanged page produces no terminal output. While Git refreshes in the background, the previous result stays visible for the same thread and working directory.

## Install

These instructions cover macOS. The tested setup uses Apple Silicon, Rust 1.100.1, tmux 3.8a and Codex CLI 0.179.0. You need Git, Xcode Command Line Tools, a recent stable Rust toolchain with Cargo and Rust 2024 support, and a Codex CLI that supports custom status line providers.

**Install tmux separately.** If you use Homebrew and need tmux, run `brew install tmux`. Open a terminal outside tmux with at least 16 rows and check your environment.

```sh
command codex --version
tmux -V
cargo --version
tput lines
```

For a fresh installation, run the following commands. If you already have a checkout, run just the last line from its root and adjust the checkout paths below.

```sh
git clone https://github.com/aidenpan0x/codex-hud.git "$HOME/src/codex-hud" &&
cd "$HOME/src/codex-hud" &&
./install.sh
```

Enable the launcher in the current shell. The session list can be empty on first use.

```sh
export PATH="$HOME/.codex/codex-hud:$PATH"
codex-hud sessions
```

Enter your project directory and run **`codex-hud`**. Look for the Codex prompt above the HUD. The script installs `codex-hud` and `hud.zsh` in `~/.codex/codex-hud/` and leaves your shell configuration unchanged.

The launcher passes `--no-daemon` and MCP status line settings to that Codex process. Codex 0.179.0 uses embedded mode for per-session configuration overrides. For faster returns to the same project, enable automatic reattachment below. You can skip manual MCP registration, `/statusline` selection and edits to `~/.codex/config.toml`.

### Optional automatic startup in zsh

To start the HUD when you type `codex`, add these lines to `${ZDOTDIR:-$HOME}/.zshrc` and open a new tab. For manual startup only, add just the first line to your shell's startup file.

```zsh
export PATH="$HOME/.codex/codex-hud:$PATH"
source "$HOME/.codex/codex-hud/hud.zsh"
```

The [zsh integration](integration/hud.zsh) preserves existing `codex` aliases and functions. Automatic startup supports interactive `codex`, `codex resume` and `codex fork`. To select a model, run `codex-hud -m MODEL_ID` with an available model ID. Use `command codex` to bypass the function once.

If you're migrating from the old launcher, replace any block in `.zshrc` that still loads `codex/hud.zsh` to avoid a function name conflict. If you manually registered the old MCP server, verify its path before removing settings that point to a deleted script.

## Sessions

By default the HUD starts and exits with Codex. **Closing the window or tab also ends Codex and the HUD, interrupting any work in progress.** Ctrl+B followed by d is disabled in this mode. Run `codex resume --last` to continue a saved conversation later.

To keep Codex running after closing the terminal, add `"sessions": { "keepAlive": true }` to your top-level settings. This enables detaching and reattaching. Existing sessions retain their original settings.

| Goal | Action |
| --- | --- |
| Detach and leave Codex running | With `keepAlive` enabled, press **Ctrl+B**, release, then press lowercase **d** |
| List HUD sessions | Run `codex-hud sessions` outside tmux |
| Reattach to the same process | Run `codex-hud attach ID` with the HUD session ID from the list |
| Start a new CLI for the last conversation | Run `codex-hud resume --last` in your project |
| End the session | Exit Codex in the upper pane |

The launcher prints session states in Chinese. Choose **可接回** (available) to reattach. **使用中** (busy) means a client is connected or attaching. Detach the original client first. For **需恢复管理** (unmanaged), try `attach` to recover supervision. **已失效** (expired) means the process ended or the session could not be verified.

The runtime directory defaults to `/private/tmp/codex-hud-<UID>`, where UID is your numeric user ID. To override it, set `CODEX_HUD_RUNTIME_DIR` to a short absolute path with directory permissions `0700`. Use the same directory when starting, listing and reattaching to sessions.

### First frame and project sessions

The panel stays blank until Codex sends its first status update. If the provider fails to register within 15 seconds, the panel closes and Codex keeps running. Once registered, the provider has no deadline for its first update. Git and history data arrive in the background.

Run **`codex-hud here`** outside tmux. A single confirmed, detached session with a working panel reconnects directly. Choose a number for multiple candidates or press Enter to cancel. No match returns 1 and never launches Codex. Run **`codex-hud`** to start a separate session.

Matching uses the same `CODEX_HOME` and nearest Git worktree root. Linked worktrees, submodules and nested repositories stay separate. Outside Git, the physical directory must match. The active reader must confirm that the thread directory matches the launch directory. If account file metadata changes (including token refresh), the panel is unavailable, or the workspace is unconfirmed, verify the target before using `codex-hud attach ID`. Older sessions remain accessible by ID. Reattaching retains the original settings.

To opt into automatic reattachment for bare `codex` in the zsh integration, merge `"sessions": { "keepAlive": true, "autoAttach": true }` into the top level of your settings. Both settings default to off. `autoAttach` alone has no effect. With no project match it starts a session. For multiple or busy candidates, choose an available number, type `n` for a new session, or press Enter to cancel. It never takes over a busy terminal. Retry if another launch for this project is in progress. Commands with arguments, including `resume` and `fork`, keep their original behavior.

The private runtime directory holds directory identifiers, account file metadata, scope revisions and the local launch path. The project record excludes credentials and conversation content. Automatic mode retains empty project lock files. Process exit releases the lock.

## Configuration

The HUD runs with built-in defaults. It looks for `codex/local.json` relative to the directory containing the real executable, following symlinks. To keep settings elsewhere, set an absolute path before starting the HUD.

```sh
export CODEX_HUD_CONFIG="$HOME/.config/codex-hud/local.json"
mkdir -p "$HOME/.config/codex-hud"
```

Save this example to `$CODEX_HUD_CONFIG` or merge the fields you want into your existing file. Use UTF-8 JSON up to 64 KiB. Add the `export` line to your shell's startup file to keep the setting across terminals. New sessions load changes. Reattaching keeps the original settings.

```json
{
  "pathLevels": 2,
  "panel": { "height": 5 },
  "display": {
    "usageValue": "remaining",
    "timeFormat": "both",
    "showSessionName": false
  },
  "gitStatus": { "showFileStats": true }
}
```

| Option | Effect |
| --- | --- |
| `panel.height` | Request a height in rows, capped at terminal rows minus 13. Omit for automatic sizing. Terminals with 16–29, 30–44, 45–59 and 60+ rows default to 3, 5, 9 and 15 HUD rows respectively. When optional rows are missing, the rows below move up to fill the gap |
| `display.nativeStatusline` | Set to `off` to hide the one-line HUD under the prompt from startup, even if the tmux panel disconnects. The panel and Codex shortcut hints stay enabled. The default `auto` shows the line until the panel confirms delivery |
| `display.fullPanel` | On by default. Turning it off hides time, turn, tool and task details, skips history database queries and caps automatic height at 6 rows |
| `pathLevels` | Set to 1, 2 or 3 to keep that many trailing path components |
| `display.showMemoryUsage` | Show estimated system RAM use on macOS in the full panel. Defaults to on |
| `display.usageValue` | `remaining` shows quota left, `percent` shows quota used |
| `display.usageCautionThreshold` | Optional percentage used (0–100) for the caution color. Warning at 75% and critical at 90% take precedence |
| `display.showAgents`, `display.showAgentCount` | Both default to on. Turn either off to hide the subagent count |
| `display.showCost` | Show the current session cost reported by Codex. Daily and weekly totals are unavailable |
| `display.contextValue` | Choose `both` (default), `percent`, `tokens` or `remaining` |
| `display.timeFormat` | `relative` (default) shows a countdown, `absolute` shows the reset time and `both` shows both |
| `gitStatus.enabled`, `gitStatus.showFileStats` | Control Git queries and the line counts and filenames respectively. Both default to on |

With `display.nativeStatusline` set to `off`, a helper process relays Codex stdout through a private pseudo-terminal for the session. For the first 15 seconds it hides the `Initializing status line…` footer drawn by Codex CLI 0.179.0. Keyboard input still goes directly to Codex. If the extra terminal cannot be allocated or Codex changes its drawing format, the startup message may appear.

The [extended example](local.example.json) enables options such as workspace headlines and worktree names that are off by default.

The default palette targets dark terminals. Bars shrink from 10 cells to 6 when that keeps context and both quotas on one line. Add `"colors": {"track": "#566980"}` at the top level of your configuration to adjust empty bars and dividers.

## Metrics and privacy

- **Git** refreshes at most once every three seconds. `*` marks local changes, including untracked files. ↑ and ↓ count commits ahead of and behind the upstream branch. `[+33 -43]` means 33 lines added and 43 deleted in tracked files across the repository compared with `HEAD`, combining staged and unstaged changes. Before the first commit, only staged changes count. Untracked files, binary files and renames with unchanged content contribute no lines. The file row shows up to six basenames with their line counts.
- **Usage** shows `pace` as the percentage of quota used minus the percentage of the quota window elapsed. A positive value means you're using quota faster than an even pace.
- **Tokens** totals include input and output. With cache details enabled, `in` excludes the cached reads shown under `cache`. Counts are rounded independently.
- **Cache** hit rate divides cache reads by total input. Output speed includes time waiting for tools. Cost and credits come from the session data supplied by Codex.
- **History** uses read-only queries against local Codex SQLite databases for the current thread's timing, CLI version, permissions, event counts, tool status, skill and MCP names, subagent count and goal status. The panel never displays message bodies, tool arguments or outputs. When names are available, the activity rows list up to eight per category.
- **Account labels** are off by default. Enable both `showAuth` and `showAuthUser` under `display` to read the email claim from the ChatGPT ID token in `$CODEX_HOME/auth.json` (default `~/.codex/auth.json`). The label defaults to the username, limited to eight characters. With `authUserFullEmail: true` and `authUserLength: 0`, the full address will be visible in your terminal and screenshots. Enable `showAuthPlan` to append the subscription type when available.

## Troubleshooting

| Symptom | What to check |
| --- | --- |
| Launcher missing | Run `command -v codex-hud` and check that your shell loaded the `PATH` setting above |
| The launcher works but `codex` skips the HUD | In zsh, expect `whence -w codex` to print `codex: function`. Use `type codex` to identify the function. Automatic startup respects a different selected status line provider |
| Only the original Codex UI appears | Try bare `codex-hud` outside tmux in an interactive terminal with at least 16 rows. Pipes, redirection, `exec`, `-c` and unrecognized arguments pass through to the original CLI |
| The environment looks right but the HUD still doesn't appear | Check for `.codex/config.toml` in the project or its ancestors, a top-level `profile` in user settings or conflicting MCP settings. The launcher defers to Codex if it cannot determine the provider |
| Only some metrics appear | Enlarge the terminal or press **F8**. The panel collapses below 16 rows. New sessions or missing history can leave values at `—` |
| Launch fails with exit code 125 | Check `codex-hud sessions` first. If the error includes a session ID, try reattaching before starting another process |

## Update or uninstall

These steps apply to the script installation above. Run `codex-hud sessions` to check for active or detached sessions. Wait for them to finish before replacing or removing the executable.

```sh
cd "$HOME/src/codex-hud" &&
git pull --ff-only &&
./install.sh
```

To uninstall, remove the path, configuration variable and zsh integration lines you added to your shell's startup file. Run the following command and open a new terminal. You can keep the checkout and personal settings.

```sh
rm "$HOME/.codex/codex-hud/codex-hud" "$HOME/.codex/codex-hud/hud.zsh"
```

## Development

Run these checks from the repository root.

```sh
cargo fmt --check
cargo test --locked
cargo build --release --locked
```

On macOS with zsh, tmux and the Codex CLI installed, you can also run the isolated terminal integration tests.

```sh
cargo test --locked --test terminal -- --ignored --test-threads=1
```

## Credits

Adapted from [Claude HUD](https://github.com/jarrodwatts/claude-hud/tree/34bd955b6d42937ab6f34e3bee7c6b3deeade1a7) by Jarrod Watts and contributors. The original [MIT notice](LICENSE) is retained.

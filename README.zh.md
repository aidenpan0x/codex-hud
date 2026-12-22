# Codex HUD

[English](README.md) · [安装](#安装) · [会话管理](#会话管理) · [配置](#配置) · [排查问题](#排查问题) · [升级与卸载](#升级与卸载) · [MIT 许可证](LICENSE)

Codex HUD 是用 Rust 编写的 Codex CLI 启动器。它创建独立的 tmux 会话，上窗格运行 Codex，下窗格显示模型、额度、Git 状态和会话统计。输入焦点留在 Codex，按 **F8** 可循环翻页。

在上窗格滚动鼠标可浏览对话。全屏模式下由 Codex 处理滚轮。CLI 未请求鼠标事件时，向上滚动会进入 tmux 历史浏览模式，按 **q** 退出。在底栏滚动不会改变输入焦点。

以下是宽屏下的部分示例数据。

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

默认情况下，**Usage 显示剩余额度，Context 显示已用上下文**。5 小时额度与周额度分别显示。重置时间前会出现 `↻`，缺失的数据用 `—` 表示。

日常更新只写入当前页上有变化的字符和样式。画面不变时，HUD 不向终端写入内容。同一线程、同一目录下，后台查询 Git 时会保留上一次的结果，直到查询结束。

## 安装

以下步骤适用于 macOS。已在 Apple Silicon 上用 Rust 1.100.1、tmux 3.8a 和 Codex CLI 0.179.0 验证。请准备 Git、Xcode 命令行工具、支持 Rust 2024 的近期稳定版 Rust 和 Cargo，以及支持自定义状态栏提供程序的 Codex CLI。

**tmux 需单独安装。** 如果尚未安装，使用 Homebrew 运行 `brew install tmux`。在 tmux 之外打开至少 16 行高的终端，检查环境。

```sh
command codex --version
tmux -V
cargo --version
tput lines
```

首次安装时运行以下命令。已有源码仓库时，在仓库根目录只运行最后一行，后文的源码路径也请相应调整。

```sh
git clone https://github.com/aidenpan0x/codex-hud.git "$HOME/src/codex-hud" &&
cd "$HOME/src/codex-hud" &&
cargo install --locked --path . --root "$HOME/.local/opt/codex-hud"
```

在当前终端启用启动器。首次运行 `sessions` 时列表可能为空。

```sh
export PATH="$HOME/.local/opt/codex-hud/bin:$PATH"
codex-hud-rs sessions
```

进入你的项目目录，运行 **`codex-hud-rs`**。上方应出现 Codex 输入区，下方显示 HUD。Cargo 只安装 `codex-hud-rs`，不会创建 `codex-hud` 别名或修改 shell 配置。

Codex 0.179.0 使用会话级配置时会进入独立模式。需要快速返回同一项目时，可开启下文的自动接回。启动器只为本次 Codex 进程传入 `--no-daemon` 和 MCP 状态栏配置，无需手动注册 MCP、选择 `/statusline` 或修改 `~/.codex/config.toml`。

### 可选的 zsh 自动启动

如需直接输入 `codex` 启动底栏，将以下两行加入 `${ZDOTDIR:-$HOME}/.zshrc`，保留源码目录，再打开新标签页。只想手动启动时，在 shell 配置中只加第一行即可。

```zsh
export PATH="$HOME/.local/opt/codex-hud/bin:$PATH"
source "$HOME/src/codex-hud/integration/hud.zsh"
```

[zsh 集成](integration/hud.zsh)会保留已有的 `codex` 别名和函数。自动模式支持交互式 `codex`、`codex resume` 和 `codex fork`。指定模型时请显式运行 `codex-hud-rs -m MODEL_ID`，将 `MODEL_ID` 换成可用模型。用 `command codex` 可临时跳过启动函数。

从旧版迁移时，先检查 `.zshrc` 中是否仍加载旧的 `codex/hud.zsh`。替换旧加载段，避免同名函数冲突。若曾手动注册旧版 MCP 服务，请先核实其路径，再清理指向已删除脚本的配置。

## 会话管理

默认情况下，HUD 随 Codex 启动和退出。**关闭终端窗口或标签页也会结束其中的 Codex 和 HUD，正在执行的任务会中断。** 此时 Ctrl+B、d 不会分离会话。下次可用 `codex resume --last` 继续已保存的对话。

如果希望关窗后继续运行，在配置顶层加入 `"sessions": { "keepAlive": true }`。分离、接回和自动接回适用于开启此项的会话。已经启动的会话沿用原设置。

| 目的 | 操作 |
| --- | --- |
| 暂时离开，保留运行中的 Codex | 启用 `keepAlive` 后按 **Ctrl+B**，松开后按小写 **d** |
| 查看 HUD 会话 | 在普通终端运行 `codex-hud-rs sessions` |
| 接回原进程 | 运行 `codex-hud-rs attach ID`，将 `ID` 换成列表中的 HUD 会话 ID |
| 启动新的 CLI 继续最近的历史对话 | 在项目目录运行 `codex-hud-rs resume --last` |
| 结束会话 | 在上窗格退出 Codex |

优先接回标为“可接回”的会话。“使用中”表示已有客户端或正在接入，需先从原终端分离。“需恢复管理”时可用 `attach` 尝试恢复。“已失效”表示进程已结束或无法验证该会话。

运行目录默认为 `/private/tmp/codex-hud-<UID>`，其中 UID 是当前用户的数字 ID。可用 `CODEX_HUD_RUNTIME_DIR` 指定较短的绝对路径，目录权限须为 `0700`。启动、列出和接回会话时请使用同一目录。

### 首屏与按项目接回

启动时底栏先显示启动目录名，并在 macOS 上按配置显示内存用量。收到 Codex 第一份状态数据后，底栏切换到实际会话信息。放行 Codex 后 15 秒内未注册状态服务时，底栏会关闭，Codex 继续运行。服务已注册时，等待第一份状态不受 15 秒限制。Git 和历史统计在后台补齐。

在 tmux 外运行 **`codex-hud-rs here`**。当前项目只有一个已确认、未占用且带底栏的会话时，直接接回。存在多个候选时输入编号，回车取消。没有可接回的会话时返回 1，绝不新建。要单独新建，直接运行 **`codex-hud-rs`**。

匹配依据是同一个 `CODEX_HOME` 和最近的 Git 工作树根目录。关联工作树、子模块和嵌套仓库分别匹配。非 Git 项目按物理目录匹配。只有当前读者确认线程目录与启动目录一致后才允许按项目接回。账号文件元数据变化（包括凭证刷新）、底栏不可用或工作区未确认时，请核对会话并使用 `codex-hud-rs attach ID`。旧版会话没有项目记录，仍可按 ID 接回。接回会保留原进程的配置。

如需让 zsh 集成的无参数 `codex` 自动接回，将 `"sessions": { "keepAlive": true, "autoAttach": true }` 合并到配置顶层。两项默认关闭。单独设置 `autoAttach` 不生效。开启后，未匹配到项目会话时新建，有多个候选或目标被占用时可按编号选择、输入 `n` 新建或直接回车取消。已有会话不会被抢占。并发启动遇到同一项目正在创建时，请稍后重试。`resume`、`fork` 和其他带参数命令沿用原有行为。

私有运行目录中会保存目录标识、账号文件元数据、状态版本以及仅供本机使用的启动目录。项目记录不含账号密钥或会话正文。自动模式保留空的项目锁文件，进程退出即释放锁。

## 配置

不创建配置文件也能运行。默认读取真实可执行文件所在目录下的 `codex/local.json`。若通过软链接启动，以链接目标为准。也可以在启动前用绝对路径指定独立的配置文件。

```sh
export CODEX_HUD_CONFIG="$HOME/.config/codex-hud/local.json"
mkdir -p "$HOME/.config/codex-hud"
```

将以下示例保存到 `$CODEX_HUD_CONFIG`，或将所需字段合并到已有文件。配置使用 UTF-8 JSON，最大 64 KiB。若要跨终端生效，请把上面的 `export` 行加入 shell 启动文件。新会话会读取配置，接回已有会话会沿用启动时的设置。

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

| 选项 | 效果 |
| --- | --- |
| `panel.height` | 指定底栏行数，最多为终端行数减 13。省略时自动调整。终端为 16–29、30–44、45–59、60 行及以上时，默认分别显示 3、5、9、15 行。缺少可选信息时，下方内容自动上移补位 |
| `display.nativeStatusline` | 设为 `off` 时，从启动起始终隐藏输入框下方的单行摘要，面板断开时也不会恢复。底部多行 HUD 和 Codex 快捷键提示不受影响。默认值 `auto` 在面板确认显示前保留单行摘要 |
| `display.fullPanel` | 默认开启。关闭后省略时间、轮次、工具和任务详情，跳过历史数据库查询，自动高度最多 6 行 |
| `pathLevels` | 设为 1 到 3 时只显示路径末尾相应层数 |
| `display.showMemoryUsage` | 在 macOS 完整面板显示系统内存估算值，默认开启 |
| `display.usageValue` | `remaining` 显示剩余比例，`percent` 显示已用比例 |
| `display.usageCautionThreshold` | 可选的已用额度提醒阈值（0–100）。75% 警告色和 90% 严重警告色优先 |
| `display.showAgents`、`display.showAgentCount` | 默认均开启。关闭任一项可隐藏子代理数量 |
| `display.showCost` | 显示 Codex 提供的当前会话费用，暂不提供日、周合计 |
| `display.contextValue` | 支持 `both`（默认）、`percent`、`tokens`、`remaining` |
| `display.timeFormat` | `relative`（默认）显示重置倒计时，`absolute` 显示重置时间，`both` 同时显示两者 |
| `gitStatus.enabled`、`gitStatus.showFileStats` | 分别控制 Git 查询和增删行数及文件名，默认均开启 |

`display.nativeStatusline` 设为 `off` 时，辅助进程通过独立的伪终端转发本次会话的 Codex 标准输出，前 15 秒会隐藏 Codex CLI 0.179.0 在快捷键上方绘制的 `Initializing status line…`。键盘输入仍直接交给 Codex。如果无法分配伪终端，或新版 Codex 改变绘制格式，启动提示可能再次出现。

[扩展示例](local.example.json)开启了工作区标题和工作树名称，这两项默认关闭。

## 指标与隐私

- **Git** 每 3 秒最多刷新一次。`*` 表示有本地变化，包括未跟踪文件。↑ 和 ↓ 分别表示相对上游领先和落后的提交数。`[+33 -43]` 表示整个仓库的已跟踪文件相对 `HEAD` 新增 33 行、删除 43 行，包含暂存和未暂存的变化。首次提交前只统计暂存内容。未跟踪文件、二进制文件和内容不变的重命名不计入行数。文件明细最多列出 6 个文件的名称和增删行数。
- **Usage** 中的 `pace` 是已用额度百分比减去当前额度周期已过的时间百分比。正值表示消耗快于均匀使用的进度。
- **Tokens** 总量为输入与输出之和。开启缓存明细时，`in` 扣除已在 `cache` 中列出的缓存读取量。各项分别取整。
- **Cache** 命中率为缓存读取量除以总输入量。输出速度包含等待工具的时间。费用和积分来自 Codex 提供的会话数据。
- **历史统计** 来自本机 Codex SQLite 数据库。HUD 按当前线程只读查询时间、CLI 版本、权限、事件计数、工具状态、技能和 MCP 名称、子代理数量及目标状态。面板不显示消息正文、工具参数或输出。技能和 MCP 各列出最多 8 个名称。
- **账号标签** 默认关闭。在 `display` 中同时开启 `showAuth` 和 `showAuthUser` 后，HUD 会尝试从 `$CODEX_HOME/auth.json`（默认 `~/.codex/auth.json`）中的 ChatGPT 身份令牌读取邮箱。默认只显示用户名，最多 8 个字符。`authUserFullEmail: true` 与 `authUserLength: 0` 会显示完整邮箱，分享终端或截图时请留意。

## 排查问题

| 现象 | 检查方法 |
| --- | --- |
| 找不到启动器 | 用 `command -v codex-hud-rs` 检查路径，确认已加载上面的 `PATH` 设置 |
| 直接运行启动器有效，输入 `codex` 却没有底栏 | 在 zsh 中用 `whence -w codex` 检查是否显示 `codex: function`，再用 `type codex` 确认函数来源。自动模式会保留其他已选的状态栏提供程序 |
| 只看到原生 Codex | 在 tmux 之外用至少 16 行的交互终端运行不带参数的 `codex-hud-rs`。管道、重定向、`exec`、`-c` 和未识别的参数会直通原 CLI |
| 环境正常仍没有底栏 | 检查项目或上级目录的 `.codex/config.toml`、用户配置中的 `profile` 和冲突的 MCP 配置。无法确定实际提供程序时，启动器会直通原 CLI |
| 只看到部分指标 | 放大终端或按 **F8** 翻页。运行中缩到 16 行以下时底栏会收起。新会话或缺少本地历史数据时，部分值可能显示为 `—` |
| 启动失败并返回 125 | 先运行 `codex-hud-rs sessions`，如有提示的会话 ID，尝试接回，避免重复启动 |

## 升级与卸载

以下命令适用于上面的 Cargo 安装方式。先用 `sessions` 检查是否还有需要保留的会话，等相关会话结束后再替换或移除程序。

```sh
cd "$HOME/src/codex-hud" &&
git pull --ff-only &&
cargo install --locked --path . --root "$HOME/.local/opt/codex-hud"
```

卸载时，从 shell 启动文件中移除本次添加的路径、配置变量和 zsh 加载行，再运行以下命令并新开终端。源码和个人配置可以保留。

```sh
cargo uninstall --root "$HOME/.local/opt/codex-hud" codex-hud-rs
```

## 开发与测试

在仓库根目录运行以下命令。

```sh
cargo fmt --check
cargo test --locked
cargo build --release --locked
```

在装有 zsh、tmux 和 Codex CLI 的 macOS 上，可另行运行隔离的终端集成测试。

```sh
cargo test --locked --test terminal -- --ignored --test-threads=1
```

## 来源

本项目改编自 Jarrod Watts 和贡献者的 [Claude HUD](https://github.com/jarrodwatts/claude-hud/tree/34bd955b6d42937ab6f34e3bee7c6b3deeade1a7)，保留了原项目的 [MIT 版权声明](LICENSE)。

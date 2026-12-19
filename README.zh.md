# Codex HUD

[English](README.md) · [安装](#安装紧凑底栏) · [配置](#配置) · [排查问题](#排查问题) · [升级与卸载](#升级与卸载) · [MIT 许可证](LICENSE)

在 Codex CLI 输入区下方查看模型、项目、额度和会话统计。紧凑底栏把摘要和详情放在同一个终端里，宽屏并排显示，窄屏自动换行。空间不足时按 **F8** 翻页。

```text
◈ Model   [GPT-Demo ◑ high] │ Standard │ Daybreak off │ ● working
⑂ Project /workspace/demo │ openai │ v0.179.0
◷ Usage   5h ░░░░░░░░░░ 0% left │ Weekly ████████░░ 81% left
⑂ Git     git:(main* ↑1 [+33 -43]) │              ◌ Context █░░░░░░░░░░░░░░░░░░░ 3% (9k/258k) used
ⓘ Tokens  ↓ 79,400 in │ ↑ 371 out │ 79,771 total  ⓘ Cache   read 70,000 │ write 0 │ other 9,400 │ hit 88.2%
ⓘ Session Refine the footer                       ⓘ Thread  fixture-a │ standard │ UI v1
ⓘ Access  Workspace │ FS restricted               ⓘ Review  on-request │ reviewer user
ⓘ Time    — │ age — │ last turn —                 ⓘ Turns   — turns │ active — │ avg — out/s
ⓘ Tools   shell — │ edits — │ search —            ⓘ Agents  spawned —   ⓘ MCP  calls —   ⓘ Skills  invocations —
ⓘ Tasks   plans —                                 ⓘ Cost    USD — │ credits —
```

示例数据。**Context 显示已用量，Usage 显示剩余额度**。5 小时额度耗尽时，仍能看到周额度。`↻` 表示下次重置时间，`—` 表示暂时没有数据。

## 安装紧凑底栏

需要 Git、Node.js 22.18+、tmux 和支持自定义状态栏的 Codex CLI。终端至少需要 16 行。已用 Codex CLI 0.179.0 和 Node.js 26 验证。无需编译、运行 `npm install`、注册 MCP 或选择 `/statusline`。

首次安装请在 zsh 中运行以下命令。已有仓库请看[升级与卸载](#升级与卸载)。

```sh
git clone https://github.com/aidenpan0x/codex-hud.git "$HOME/.local/share/codex-hud"
cd "$HOME/.local/share/codex-hud"
./install.sh --zsh
```

**新开一个终端标签页**，进入你的项目，运行 `codex`。看到 Model、Project、Usage 和下方的详情就表示启动成功。仅在旧标签页中重启 Codex 不会重新加载 zsh 配置。

| 使用场景 | 在项目目录运行 |
| --- | --- |
| 旧标签页立即启动，或使用其他 shell | `~/.local/bin/codex-hud` |
| 让当前 zsh 标签页也支持直接输入 `codex` | `source "$HOME/.local/share/codex-hud/codex/hud.zsh"`，然后运行 `codex` |
| 继续最近的会话 | `~/.local/bin/codex-hud resume --last` |
| 启动时指定模型等参数 | `~/.local/bin/codex-hud -m MODEL_ID`，将 `MODEL_ID` 换成可用模型 |
| 临时跳过 zsh 启动函数 | `command codex` |

### 安装脚本改动了什么

- [安装脚本](install.sh)将[完整配置模板](codex/local.example.json)复制到仓库内的 `codex/local.json`。已有文件会保留。
- 脚本创建软链接 `~/.local/bin/codex-hud`，指向仓库内的 `codex/codex-hud.mjs`。请保留仓库目录。如果 `~/.local/bin` 已在 `PATH` 中，可直接输入 `codex-hud`。
- `--zsh` 会先备份已有的 `~/.zshrc`，再追加一次 [zsh 启动函数](codex/hud.zsh)。若设置并导出了 `ZDOTDIR`，脚本会使用该目录下的 `.zshrc`。已有的 `codex` 别名或函数优先。只有交互式的裸命令 `codex`、`codex resume` 和 `codex fork` 自动使用底栏。`codex exec` 等调用仍走原 CLI。
- 使用其他 shell 或希望保持 shell 配置不变时，安装命令改用 `./install.sh`。两种安装方式都不会改写 `~/.codex/config.toml`。

启动器为本次运行创建独立的 tmux 服务，以 `codex --no-daemon` 启动 CLI。底栏通过本地 Unix 套接字接收排版后的内容。传输成功后，原生区域不会重复显示 HUD。退出 Codex 时底栏一起关闭，已有 tmux 会话不受影响。

## 配置

按上面的路径安装后，编辑 `~/.local/share/codex-hud/codex/local.json`，保存后重新启动 HUD。只需填写想覆盖的[默认选项](codex/config.json)。请将下面的示例合并进已有配置，保留其他显示开关。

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

| 设置 | 作用 |
| --- | --- |
| `display.fullPanel` | 安装模板设为 `true`，显示完整详情。设为 `false` 可恢复六行布局 |
| `display.usageValue` | `remaining` 显示剩余比例，`percent` 显示已消耗比例 |
| `display.timeFormat` | `both` 同时显示重置倒计时和具体时间，`relative` 只显示倒计时 |
| `display.showPromptCache`、`display.showCacheHitRate` | 分别控制缓存用量和命中率 |
| `display.showTools`、`display.showMcp`、`display.showSkills` | 分别控制工具、MCP 和技能统计 |
| `display.showAuth` | 显示可用的工作区标题。设为 `false` 可同时隐藏标题和登录账号 |
| `display.showAuthUser` | 开启 `showAuth` 后，在 Project 行显示登录账号。默认关闭 |
| `display.authUserFullEmail` | 显示邮箱域名。默认只显示 `@` 前的用户名 |
| `display.authUserLength` | 账号标签默认最多显示 8 个字符，`0` 表示不截断 |
| `gitStatus.enabled` | 设为 `false` 可关闭 Git 查询 |

如需显示完整邮箱，请在 `display` 下将 `showAuth`、`showAuthUser`、`authUserFullEmail` 设为 `true`，将 `authUserLength` 设为 `0`。邮箱会出现在终端和截图里。启用后，HUD 从本机 `$CODEX_HOME/auth.json`（默认 `~/.codex/auth.json`）中的 ChatGPT 身份令牌读取邮箱，每次刷新时检查账号变化。使用 API 密钥登录或无法读取邮箱时，账号标签会隐藏。HUD 不显示令牌。

在仓库根目录运行 `npm run preview -- --panel`，用[模拟数据](codex/sample.json)预览当前配置。`npm run preview -- --inline` 会临时启用完整布局，不会写入配置文件。

## 排查问题

如果启动后只看到快捷键提示，先退出 Codex，在项目目录运行 `~/.local/bin/codex-hud`。若底栏出现，说明启动器正常，接下来检查 zsh 是否加载了启动函数。

```sh
whence -w codex
ls -l "$HOME/.local/bin/codex-hud"
node --version
tmux -V
tput lines
```

| 现象 | 处理方法 |
| --- | --- |
| `whence -w codex` 返回 `codex: command` | 在仓库根目录运行 `./install.sh --zsh`，再新开标签页。加载成功时应显示 `codex: function` |
| 已显示 `function`，却没有底栏 | 检查终端是否至少 16 行、tmux 是否可用。用 `type codex` 检查是否有其他同名函数。带参数启动时可直接使用启动器 |
| 只显示六行或缺少部分指标 | 安装脚本会保留旧配置。核对 `display.fullPanel` 和[模板中的各项开关](codex/local.example.json)，重启启动器 |
| 安装提示 `Refusing to replace` | 用上面的 `ls -l` 查看已有文件或链接。优先更新原仓库，确认用途后再处理冲突 |
| 仍弹出 macOS 独立窗口 | 从原有 `[mcp_servers.codex-hud]` 的 `args` 中移除 `"--window"`，退出旧会话后使用紧凑底栏启动器 |
| 部分指标为 `—` | 新会话可能还没有已完成的轮次。Codex 未提供的数据会保留为 `—` |

## 升级与卸载

在原仓库更新。旧版用户首次启用 zsh 自动启动时也运行最后一行。其他 shell 省略 `--zsh`。

```sh
cd "$HOME/.local/share/codex-hud"
git pull --ff-only
./install.sh --zsh
```

如果 `git pull` 提示本地改动冲突，先用 `git status --short` 查看并保存改动。安装脚本不会覆盖已有的 `codex/local.json`，也不会重复追加带标记的 zsh 函数。若要更新已安装的函数，先备份 `.zshrc`，再对照 [hud.zsh](codex/hud.zsh) 更新对应代码块。

卸载时，删除 `.zshrc` 中从 `# Codex HUD:` 到 `# End Codex HUD` 的代码块。确认 `~/.local/bin/codex-hud` 指向本仓库后，只移除该软链接，再新开标签页。仓库和个人配置可以保留。

## 其他显示方式

### Codex 原生状态栏

无需 tmux。Codex CLI 0.179.0 的原生底栏最多四行，快捷键提示也会占用空间。在仓库根目录执行以下命令。

```sh
codex mcp add codex-hud -- "$(command -v node)" "$PWD/codex/server.mjs"
command codex
```

输入 `/statusline`，选择 **Choose a status line provider → Codex HUD**。注册使用绝对路径，请保留项目目录。恢复时选择 **Default status line**。只有手动注册过服务才需要运行 `codex mcp remove codex-hud`。

### macOS 独立窗口

先完成原生状态栏设置，再在仓库根目录运行 `npm run build:window`（需要 Xcode 命令行工具）。将 `"--window"` 追加到已有 `[mcp_servers.codex-hud]` 的 `args` 数组中，放在脚本路径之后。需要完整详情时启用 `display.fullPanel`。用 `command codex` 跳过 zsh 启动函数。

服务收到第一份快照后打开窗口，终端保留前三行。点击菜单栏终端图标可隐藏或恢复窗口。超过 15 秒未收到快照会显示 Paused。窗口通过本地管道接收排版后的字段，随服务退出。移除 `"--window"` 即可停用。

## 指标与隐私

HUD 从 Codex 的 MCP 快照读取当前会话状态。Git 查询在项目目录内执行，结果缓存 3 秒。完整模式还会按会话 ID 只读查询本机 Codex SQLite 数据库，获取时间、事件计数、子代理数量和目标状态。查询不读取消息正文、工具参数或输出。

缓存命中率为缓存读取量除以总输入量。额度速度按每小时消耗的百分点计算。输出速度包含等待工具的时间。费用只显示 Codex 提供的会话金额和积分。事件统计取决于当前版本记录的事件类型。

## 开发与测试

```sh
npm ci
npm test
npm run typecheck
npm run test:codex
```

最后一条命令要求 `PATH` 中有 Codex CLI。它会启动隔离的 app-server，验证服务发现与两组模拟会话数据。测试不会修改个人 Codex 配置。

## 来源

本项目改编自 Jarrod Watts 和贡献者的 [Claude HUD v0.23.0](https://github.com/jarrodwatts/claude-hud/tree/34bd955b6d42937ab6f34e3bee7c6b3deeade1a7)，复用配置、渲染、Git 查询和测试代码。[Codex 适配层](codex/render.mjs) 将会话快照转换为渲染参数，生成 Codex 支持的界面元素。保留原项目的 [MIT 版权声明](LICENSE)。

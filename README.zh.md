# Codex HUD

[English](README.md) · [MIT 许可证](LICENSE)

Codex CLI 的彩色状态栏，支持在输入区下方紧凑显示完整会话信息。通过本地 MCP 服务接收当前会话快照，展示模型、项目、上下文、额度和会话信息。

```text
◈ Model   [GPT-Demo ◑ high] │ Standard │ Daybreak off │ ● working
⑂ Project /workspace/demo │ openai │ v0.179.0
◷ Usage   5h ░░░░░░░░░░ 0% left │ Weekly ████████░░ 81% left
⑂ Git     git:(main*)                           ◌ Context ████████░░░░░░░░░░░░ 40% (40k/100k) used
ⓘ Tokens  ↓ 79,400 in │ ↑ 371 out               ⓘ Cache   read 70,000 │ hit 88.2%
ⓘ Session Refine the footer                     ⓘ Thread  demo │ standard │ UI v1
ⓘ Access  Custom permissions                    ⓘ Review  on-request │ reviewer user
```

以上为部分示例行。上下文条默认显示**已用比例**，两条额度显示**剩余比例**。5 小时额度耗尽后，仍然能看到周额度。↻ 表示距离重置的时间。底栏根据终端宽度自动换行。

## 一键安装紧凑底栏

需要 Node.js 22.18+、tmux、支持自定义状态栏的 Codex CLI 和至少 16 行高的终端。以下命令适用于 zsh。已在 Codex CLI 0.179.0 和 Node.js 26 上验证。无需编译、额外的 API 密钥或手动注册 MCP。

```sh
git clone https://github.com/aidenpan0x/codex-hud.git "$HOME/.local/share/codex-hud"
cd "$HOME/.local/share/codex-hud"
./install.sh --zsh
```

**新开一个终端标签页**，进入你的项目运行 `codex`。只重启 Codex 不会重新加载旧标签页的 zsh 配置。在当前标签页中可直接运行 `~/.local/bin/codex-hud`，或在仓库根目录执行 `source ./codex/hud.zsh` 后再运行 `codex`。

[安装脚本](install.sh)会完成以下操作。

- 将[完整配置模板](codex/local.example.json)复制为 `codex/local.json`，默认启用 `display.fullPanel`。已有配置会保留，如只看到六行，请检查这一项。
- 创建 `~/.local/bin/codex-hud` 软链接，指向仓库的 `codex/codex-hud.mjs`。请保留仓库目录。已有同名文件或指向别处的链接会让安装停止。
- 加上 `--zsh` 时，先备份已有的 `~/.zshrc`（支持 `ZDOTDIR`），再追加一次 [zsh 启动函数](codex/hud.zsh)。交互式 `codex`、`codex resume` 和 `codex fork` 会启用底栏。`codex exec` 等其他调用沿用原命令。已有的同名函数或别名优先。

其他 shell 或不希望改动 zsh 配置时，运行 `./install.sh`，之后用 `~/.local/bin/codex-hud` 启动。若 `~/.local/bin` 已在 `PATH` 中，也可以直接运行 `codex-hud`。两种方式都不会改写 `~/.codex/config.toml`。从独立窗口切换过来时，可从原 MCP 参数中移除 `--window`。

更新时在仓库根目录运行 `git pull --ff-only`。卸载时删除 zsh 配置中从 `# Codex HUD:` 到 `# End Codex HUD` 的代码块和安装脚本创建的软链接，然后新开标签页。可保留个人配置。

## 可选的原生状态栏

只使用 Codex 内置区域时，在仓库根目录执行以下命令。此模式无需 tmux。若已启用 zsh 启动函数，用 `command codex` 跳过它。

```sh
npm run preview
codex mcp add codex-hud -- "$(command -v node)" "$PWD/codex/server.mjs"
```

新建 Codex 会话，输入 `/statusline`，选择 **Choose a status line provider → Codex HUD**。注册使用绝对路径，请保留项目目录。

恢复原状态栏时选择 **Default status line**。如需移除服务，执行 `codex mcp remove codex-hud`。

## macOS 独立窗口

希望直接运行 `codex` 并自动打开完整信息窗口时，在仓库根目录运行 `npm run build:window`（需要 Xcode 命令行工具）。在现有的 `[mcp_servers.codex-hud]` 配置中，将 `"--window"` 追加到 `args` 数组的脚本路径之后。在 `codex/local.json` 中启用下方的 `display.fullPanel` 及需要的指标。

一个新启动的状态栏服务收到第一份会话快照后，自动打开 Codex HUD。终端保留前三行。点击菜单栏终端图标可隐藏或重新显示窗口。超过 15 秒没有收到快照会标记为 Paused。服务退出后窗口随之关闭。窗口只通过本地管道接收已排版的显示字段，无需 tmux。移除 `"--window"` 即可停用。

## 终端内的紧凑底栏

Codex CLI 0.179.0 的内置底栏最多容纳四行，快捷键提示也会占用空间。在安装了 tmux 的终端中使用下方启动器，所有 HUD 信息都会显示在输入区下方。启动器会自动指定状态栏服务，面板接收成功后，Codex 原生状态栏不再重复显示 HUD。无需启用 `--window` 或手动选择 `/statusline`。终端至少需要 16 行。

```sh
./codex/codex-hud.mjs
./codex/codex-hud.mjs resume --last
```

启动器使用独立的 tmux 服务和 `codex --no-daemon`，通过本次运行专用的 Unix 套接字传递显示内容。退出时会关闭面板。现有 tmux 会话保持原样。缺少上下文或额度数据时显示 `—`。长行会自动换行。屏幕放不下时，按 F8 翻页。运行 `npm run preview -- --panel` 可预览模拟数据。

### 全信息模式

模型、项目和额度依次显示在顶部。5 小时和周额度共用一行，宽度不足时分行。下方的 Git 与上下文、Token 与缓存、权限与审批等详情按宽度并排，行间不留空行。按 F8 翻页时，空间足够就保留顶部摘要。运行 `npm run preview -- --inline` 可预览紧凑布局。

手动配置时，请将[完整配置模板](codex/local.example.json)中的选项合并到 `codex/local.json`，重新运行启动器。设 `display.fullPanel` 为 `false` 可恢复六行布局。

面板根据实际行数调整高度。缓存命中率为缓存读取量除以总输入量。额度速度为当前窗口每小时平均消耗的百分点。输出速度按各轮耗时之和计算，含工具等待时间。费用只显示 Codex 提供的本次会话金额和积分。没有可靠的日、周费用或技能调用数据时，不做推算。开启 `showAuth` 会显示快照提供的工作区标题。

全信息模式还会以只读方式查询本机 Codex SQLite 数据库，按当前会话 ID 获取时间、事件类型计数、子代理数量和目标状态。事件统计取决于本机版本记录的事件类型。无需读取消息正文、工具参数或输出。缺少数据时显示 `—`。

## 自定义

在 `codex/local.json` 中覆盖[默认配置](codex/config.json)，重启服务后生效。例如只显示两级路径、隐藏会话名、用已消耗百分比显示额度。

```json
{
  "pathLevels": 2,
  "display": { "showSessionName": false, "usageValue": "percent" },
  "colors": { "context": "#68D4EB" }
}
```

默认模式展示当前快照可用的字段，按 300 分钟和 10080 分钟识别额度窗口。Git 状态在会话目录内查询，缓存 3 秒，可设置 `gitStatus.enabled` 为 `false` 关闭。服务不读取聊天正文，也不保存账号信息。

## 测试与来源

运行 `npm ci`、`npm test` 和 `npm run typecheck`。本机已安装 Codex CLI 时，可用 `npm run test:codex` 启动隔离的 app-server，验证服务发现与两组模拟会话数据。测试不会修改个人 Codex 配置。

本项目改编自 Jarrod Watts 和贡献者的 [Claude HUD v0.23.0](https://github.com/jarrodwatts/claude-hud/tree/34bd955b6d42937ab6f34e3bee7c6b3deeade1a7)，复用配置、渲染、Git 查询和测试代码。[Codex 适配层](codex/render.mjs) 将会话快照转换为渲染参数，生成 Codex 支持的界面元素。保留原项目的 [MIT 版权声明](LICENSE)。

# Codex HUD

[English](README.md) · [MIT 许可证](LICENSE)

Codex CLI 的五行彩色状态栏。通过本地 MCP 服务接收当前会话快照，展示模型、项目、上下文、额度和会话信息。

```text
◈ Model   [GPT-Demo ◑ high] │ Standard │ Daybreak off │ ● working
⑂ Project /workspace/demo │ git:(main*) │ openai │ v0.179.0
◌ Context ████████░░░░░░░░░░░░ 40% (40k/100k) used │ ↓ 79k in  ↑ 371 out
◷ Usage   5h ░░░░░░░░░░ 0% left │ Weekly ████████░░ 81% left
ⓘ Session Refine the footer │ Custom permissions │ on-request
```

以上为示例。上下文条默认显示**已用比例**，两条额度显示**剩余比例**。5 小时额度耗尽后，仍然能看到周额度。↻ 表示距离重置的时间。实际图标和换行由 Codex 决定。

## 安装

需要 Node.js 22.18 或更高版本，以及支持自定义状态栏的 Codex CLI。已在 Codex CLI 0.179.0 和 Node.js 26 上验证接口。无需编译、安装 Claude Code 或额外提供 API 密钥。

```sh
git clone https://github.com/aidenpan0x/codex-hud.git
cd codex-hud
npm run preview
```

预览使用[模拟数据](codex/sample.json)。要启用状态栏，在运行 Codex 的主机上进入仓库根目录，使用 POSIX shell 执行以下命令。

```sh
codex mcp add codex-hud -- "$(command -v node)" "$PWD/codex/server.mjs"
```

新建 Codex 会话，输入 `/statusline`，选择 **Choose a status line provider → Codex HUD**。注册使用绝对路径，请保留项目目录。

恢复原状态栏时选择 **Default status line**。如需移除服务，执行 `codex mcp remove codex-hud`。

## 六行独立面板

Codex CLI 0.179.0 的内置底栏最多容纳四行，快捷键提示也会占用空间。要让模型、项目、上下文、5 小时额度、周额度和会话各占一行，在安装了 tmux 的终端中运行以下命令。终端至少需要 16 行。

```sh
./codex/codex-hud.mjs
./codex/codex-hud.mjs resume --last
```

启动器使用独立的 tmux 服务和 `codex --no-daemon`，通过本次运行专用的 Unix 套接字传递显示内容。退出时会关闭面板。普通 `codex` 命令和现有 tmux 会话保持原样。缺少上下文或额度数据时显示 `—`。每项只占一行，过长的内容会在右边界裁掉。运行 `npm run preview -- --panel` 可预览模拟数据。

## 自定义

在 `codex/local.json` 中覆盖[默认配置](codex/config.json)，重启服务后生效。例如只显示两级路径、隐藏会话名、用已消耗百分比显示额度。

```json
{
  "pathLevels": 2,
  "display": { "showSessionName": false, "usageValue": "percent" },
  "colors": { "context": "#68D4EB" }
}
```

服务只展示当前快照可用的字段，按 300 分钟和 10080 分钟识别额度窗口。Git 状态在会话目录内查询，缓存 3 秒，可设置 `gitStatus.enabled` 为 `false` 关闭。服务不读取聊天记录，也不保存账号信息。

## 测试与来源

运行 `npm ci`、`npm test` 和 `npm run typecheck`。本机已安装 Codex CLI 时，可用 `npm run test:codex` 启动隔离的 app-server，验证服务发现与两组模拟会话数据。测试不会修改个人 Codex 配置。

本项目改编自 Jarrod Watts 和贡献者的 [Claude HUD v0.23.0](https://github.com/jarrodwatts/claude-hud/tree/34bd955b6d42937ab6f34e3bee7c6b3deeade1a7)，复用配置、渲染、Git 查询和测试代码。[Codex 适配层](codex/render.mjs) 将会话快照转换为渲染参数，生成 Codex 支持的界面元素。保留原项目的 [MIT 版权声明](LICENSE)。

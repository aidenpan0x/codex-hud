# macOS 试用与回滚 · codex-hud-rs 0.1.0

**当前只用独立入口试用，保留 Node 默认入口。** 这里提供源码构建和本机演练步骤。尚未发布二进制包，也没有自动安装、更新或切换程序。

## 验证记录 · 2026-12-19

| 原生环境 | 构建 | 交互与回滚 | 性能 |
| --- | --- | --- | --- |
| Apple Silicon · `aarch64-apple-darwin` | release 已构建 | debug、release 终端与回滚均通过 | 30 组完整对照，四项达标 |
| Intel · `x86_64-apple-darwin` | 待验证 | 未在 Intel 实机验证 | 未验证 |

Apple Silicon 环境为 macOS 27.2.1、Rust 1.100.1、tmux 3.8a、zsh 5.9、Node 26.15.0。终端测试用 Codex CLI 0.179.0 验证状态栏和降级。回滚测试使用真实的两版启动器、zsh 和 tmux，用可计数的本地程序替代上窗格 CLI，不调用模型。交叉编译或 Rosetta 运行均不能代替另一架构的实机验收。

### Apple Silicon 实测

对照 Node `235830b` 与 Rust `7916d67`。同一台机器上交替启动，每版 30 次，均使用全新的私有 tmux 会话与 204 × 62 的 PTY。每版包含 1,800 个空闲观测点和 3,000 次按键回显。上窗格使用相同的本地回放程序，耗时不包含真实模型响应。采样统计 HUD 进程合计，Rust 包含 supervisor，两版均包括两个 MCP 进程。回放程序排除在外，tmux 单独统计。

| 指标 | Node | Rust | 结果 |
|---|---:|---:|---|
| 冷启动至首个有效内容 P95 | 294.43 ms | 193.57 ms | 通过 |
| 空闲 RSS 中位数 | 188.30 MiB | 12.89 MiB | 通过 |
| 空闲 CPU（单核） | 0.1178% | 0.0083% | 通过 |
| 长输出中按键回显 P95 | 3.388 ms | 3.252 ms | 通过 |

tmux 进程的空闲 RSS 中位数分别为 6.16 和 6.96 MiB，单核 CPU 分别为 1.2599% 和 0.2491%。每秒一次的采样可能漏掉短命令。此结果适用于本机回放，不能推断其他机器或真实模型请求的表现。

本地原始记录为 `target/performance-7916d67-arm64.ndjson`，不随源码分发。其 SHA-256 为 `ad42da88dfba9d1212187be353a30e51d53c78c8a3fc0c543c3ed295af169ac3`。复算验证了每轮采样数、P95、RSS 中位数和累计 CPU 占比。未完成的旧版本样本和短测均未计入。

本机复验通过 123 项常规 Rust 测试、9 项独立集成测试、2 项基准程序测试和 59 项 Node 测试。release 模式另跑 5 项终端测试与 1 项回滚测试。Supervisor 崩溃后，接管者会重新保留退出结果 4 秒，无人接回时清理可能延后。

## 从源码独立试用

使用原生 macOS 终端，先退出已有 tmux，确保终端至少有 16 行。准备官方 Codex CLI、支持 Rust 2024 的工具链和 Xcode 命令行工具。若缺少 tmux，手动运行 `brew install tmux`。仅运行 Rust HUD 无需 Node。保留旧版或跑对照测试需要 Node 22.18+。

从仓库根目录进入 `rust-hud`。后文所有构建和测试命令都在这里执行。`uname -m` 在原生 Apple Silicon 终端输出 `arm64`，在 Intel 上输出 `x86_64`。每次试用使用新的版本目录。以下示例采用 Cargo 默认的 `target` 目录。Intel 实机请将下面的赋值行改为 `TARGET=x86_64-apple-darwin`。

```sh
cd rust-hud
command codex --version
tmux -V
uname -m
TARGET=aarch64-apple-darwin
cargo build --release --locked --target "$TARGET"
```

构建成功后再执行下面的可选复制步骤。`mktemp` 创建唯一目录，避免覆盖运行中会话所需的版本。请记下输出路径。

```sh
base="$HOME/.local/share/codex-hud-rs"
mkdir -p "$base" &&
trial=$(mktemp -d "$base/0.1.0-$TARGET.XXXXXX") &&
install -m 755 "target/$TARGET/release/codex-hud-rs" "$trial/codex-hud-rs" &&
install -m 644 integration/hud.zsh "$trial/hud.zsh" &&
printf '%s\n' "$trial"
```

在当前终端把该目录放到 PATH 首位。换终端时，先将 `trial` 设回上一步记下的绝对路径。试用期间无需加载 `hud.zsh`，也无需修改 `.zshrc`、`~/.codex/config.toml`、旧链接或全局 MCP 设置。

```sh
export PATH="$trial:$PATH"
codex-hud-rs
```

在项目目录也可运行 `codex-hud-rs resume --last` 继续历史对话，或用 `codex-hud-rs fork` 新开分支。焦点保留在上窗格，F8 翻页。`exec`、管道、重定向、已在 tmux 中或启动时不足 16 行等情形会直通官方 CLI，没有可接回的 HUD 会话。

### 配置和运行目录

- 默认读取真实二进制所在目录下的 `codex/local.json`。文件缺失时使用内置默认值。可在试用目录新建 `local.json`，并在启动前设置 `export CODEX_HUD_CONFIG="$trial/local.json"`。文件使用 UTF-8 JSON，最多 64 KiB。配置随新会话生效。
- 运行目录默认为 `/private/tmp/codex-hud-<用户数字 ID>`。如需隔离，可设置 `export CODEX_HUD_RUNTIME_DIR="/private/tmp/hud-trial-$(id -u)"`。保持路径简短，使用本用户私有的 0700 目录。启动、列出和接回时使用同一目录。两个环境变量都要求绝对路径。
- 示例将面板限制为一行，显示剩余额度并隐藏账号。删除 `panel` 项可恢复自动高度。

```json
{
  "panel": { "height": 1 },
  "display": { "usageValue": "remaining", "showAuth": false }
}
```

## 分离、接回与恢复

按 **Ctrl+B**，松开后按小写 **d**，或关闭终端。主动分离成功返回 0，原进程继续运行。在另一个终端设回相同的版本路径和运行目录，执行 `codex-hud-rs sessions`，再用 `codex-hud-rs attach <id>` 接回。将 `<id>` 连同尖括号替换为列表里的 ID。

| 状态 | 处理 |
| --- | --- |
| 可接回 | 用 `attach` 继续原进程，保留工作目录和待审批操作 |
| 使用中 | 先从原终端分离。第二个客户端不能抢占 |
| 需恢复管理 | 用同一版本执行 `attach`，让启动器核实私有服务并尝试恢复管理 |
| 已失效 | 目标无法验证。不要手动改记录或删除套接字 |

面板失效后继续使用上窗格。若启动或恢复返回 125，先查 `sessions` 和提示中的 ID，避免重复启动。`resume` 会启动新 CLI。要正常结束，请在上窗格退出 Codex。系统重启或 tmux 服务崩溃后不保证能找回进程。

## 可逆切换与回滚

**当前不满足切换条件。** 只有两个架构的验收场景和性能门槛全部通过，并由用户明确决定后，才按以下顺序手动切换。仅使用过独立入口时，直接新开终端沿用旧入口即可。

1. 记录 `trial`、运行目录和当前 `command -v codex-hud-rs`。确认 `~/.local/bin/codex-hud` 是指向旧版的符号链接。如果它是普通文件、目标未知或存在冲突的自定义别名或函数，停止切换。备份链接本身和旧的 zsh 加载段。下面保存启动文件副本供对照，只恢复本次改动的段落。若加载段放在单独文件，另行备份那个文件。

```sh
link="$HOME/.local/bin/codex-hud"
rc="${ZDOTDIR:-$HOME}/.zshrc"
test -L "$link" && test -f "$rc" &&
backup=$(mktemp -d "$base/rollback.XXXXXX") &&
ln -s "$(readlink "$link")" "$backup/link" &&
cp -p "$rc" "$backup/zshrc" &&
printf '%s\n' "$backup" &&
readlink "$backup/link"
```

2. 备份成功后记录备份路径。确认 `$link.new` 不存在。用 `ln -s "$trial/codex-hud-rs" "$link.new" && mv -f "$link.new" "$link"` 替换链接。只把原 zsh 加载段换成将该版本目录放到 PATH 首位并加载该版本 `hud.zsh` 的两行，写入实际绝对路径，避免依赖临时变量。保留其余配置。新开交互 zsh，分别检查 `codex-hud`、`codex` 和 `codex-hud-rs sessions`。自动包装只处理交互式裸命令、`resume` 和 `fork`。
3. 遇到重复启动、持续重复显示、输入阻塞、跨会话污染、误杀、脚本输出变化或敏感信息泄漏，立即停止切换。保留运行中的服务和版本目录。核实当前链接仍指向这次的试用版本，恢复原链接。若链接或包装段被其他操作改过，先逐项对照，保留后续修改。

```sh
test "$(readlink "$link")" = "$trial/codex-hud-rs" &&
test -L "$backup/link" &&
test ! -e "$link.new" && test ! -L "$link.new" &&
ln -s "$(readlink "$backup/link")" "$link.new" &&
mv -f "$link.new" "$link"
```

4. 从备份中取回原 zsh 加载段，只撤销第 2 步对该段和 PATH 的修改。新开终端确认 `readlink "$HOME/.local/bin/codex-hud"` 与备份一致，`codex` 使用旧版。保留 Rust 会话所需的版本目录和运行目录。用 `"$trial/codex-hud-rs" sessions` 和 `"$trial/codex-hud-rs" attach <id>` 接回。全部相关会话正常退出后再考虑移除闲置版本。

## 在两种原生架构分别复验

使用各自的 `TARGET` 构建并在对应机器上复跑。回滚测试在临时 HOME 中检查旧链接和配置逐字节恢复、旧 Node 会话存活、新终端走旧入口，以及从保留的版本接回同一个 Rust 上窗格 PID。

```sh
cargo test --locked --test terminal -- --ignored --nocapture
cargo test --locked --test rollback -- --ignored --nocapture
cargo test --locked --test performance
```

单独准备干净的 `235830b` Node 基线，将 `HUD_NODE_BIN` 设为其 `codex/codex-hud.mjs` 绝对路径。同目录需保留 `config.json` 且没有 `local.json`。不要删除个人配置来准备基线。每次运行都会在 `target` 下创建唯一目录，先打印脱敏记录的路径，再开始采样。

```sh
record_dir=$(mktemp -d "target/performance-$(uname -m).XXXXXX") &&
printf '%s\n' "$record_dir/samples.ndjson" &&
cargo run --release --locked --target "$TARGET" --example compare -- \
  "$HUD_NODE_BIN" "$PWD/target/$TARGET/release/codex-hud-rs" \
  > "$record_dir/samples.ndjson"
```

按[规格第 9 节](../docs/superpowers/specs/2026-12-19-rust-tmux-hud-design.md)在 204 × 62 终端回放，每版交替冷启动 30 次，每次空闲 60 秒、按键 100 次。冷启动 P95 不升，空闲 RSS 中位数不超过基线的 80%，单核 CPU 最多增加 0.5 个百分点，按键延迟 P95 最多增加 5 ms。按架构保存版本、60 条采样与最后的判定。只有完整记录的 `accepted` 为 `true` 才算性能通过。缺项、中断或 `--smoke` 均保留试用状态。

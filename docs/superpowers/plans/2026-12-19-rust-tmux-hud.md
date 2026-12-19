# Rust + tmux Codex HUD Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [x]`) syntax for tracking.

**Goal:** 提供可与 Node 版并行试用的 macOS Rust HUD，保证一次调用至多启动一个 Codex，关闭终端后可接回原进程，面板故障时对话继续。

**Architecture:** 一个 Rust 二进制提供 launcher、每会话独立的 supervisor、stdio MCP provider 和 Ratatui panel。supervisor 独占私有 tmux 服务的管理权，控制通道与快照通道分开。先证明 CLI 和 tmux 的必要行为，再接入真实会话，最后在隔离环境验证双架构交付和回滚。

**Tech Stack:** Rust、Cargo、Serde、Ratatui、系统 tmux、官方 Codex CLI、zsh。计划选用 Tokio、rusqlite、unicode-segmentation、unicode-width，测试使用 tempfile 和 PTY。Node 仅用于迁移对照。

**Spec:** [Rust + tmux 底栏设计规格](../specs/2026-12-19-rust-tmux-hud-design.md)（`45c8354`，执行时同时阅读）。产品对照基线为 `235830b`。

## 执行记录 · 2026-12-19

已在 `codex/rust-tmux-hud` 实施 T1–T16，代码版本 `7916d67`。逐项复审及整分支复审完成，Apple Silicon 实测见[试用与回滚指南](../../../rust-hud/RELEASE.zh.md)。复审采用 CodeGraph MCP 核对源码及 Git 变更统计。Intel 目标构建和实机验收仍未完成。未发布，未切换默认入口。下方保留原始执行约束。

## Global Constraints

- 本计划只依据规格和使用说明。写计划时 CodeGraph MCP 报告无索引，未检查任何源码。下文路径、Rust 类型和测试均为拟新增设计。
- 实施前在实际工作目录用 CodeGraph MCP 核实索引健康、同步完成且可查询。所有受支持源码只通过 MCP 查阅。无索引、过期、查询失败或新增文件未同步时停止源码工作并报告，不自动建索引。先核实新增路径无冲突，禁止覆盖已有工作。
- 仅新增独立 Cargo 包，首版试用命令 `codex-hud-rs`。不改现有 Node 入口、个人配置、系统 tmux 或默认服务，不自动安装依赖、发布或切换入口。分别验收 macOS Apple Silicon 和 Intel。
- 不接管官方 CLI 的输入、复制或滚动。控制、数据和 tmux 各用独立 Unix 套接字。日志只允许角色、错误类别、耗时和匿名关联 ID，禁止记录真实会话内容或凭据。
- 启动前可取消并直通，**第一次尝试发送放行请求起不得重试启动**。分离不等于退出。故障测试均记录上窗格 PID、启动次数和清理范围。
- 所有超时用单调时钟。准备 3 秒、READY 1 秒、provider 注册 5 秒、恢复 3 秒、退出交付 1 秒、未确认结果自写入保留至 4 秒。仅在对应事件发生时开始计时。
- 两个真实兼容性测试未通过时只保留失败证据与旧入口，不以模拟测试替代。以下均为待执行步骤，测试结果均为预期。依赖或环境缺失不能作为失败测试的证据。

- 按规格 §3.2.1，T1 建立按控制连接授权的状态机，T5 定义注册、申请和裁决，T8 无权时禁采集与发送，T11 持锁串行授权，T14 复测实际唯一发送者。

## Review Focus

1. 参数含空格、引号、换行或非 UTF-8 字节时，直通与放行均保留参数边界（T3、T11）。
2. 运行根目录过长或会话 ID 被替换为符号链接时，拒绝错误目标，不能触及默认服务（T4）。
3. 消息被任意分片或两帧合并到一次读取时，按换行还原，超限不继续分配（T5）。
4. 列宽小于一个双宽字素时，单行分页不越界、不死循环（T9）。
5. 已落盘的放行恰逢管理者退出时，接管者绝不再次执行原命令（T11、T13）。

---

## 文件与依赖

所有工程路径相对仓库根目录下拟新建的 `rust-hud/`。T1 从仓库根建立该目录并用 `.gitignore` 排除构建产物，之后在其中执行命令。单一生命周期贯穿所有任务，分四段验收，先做 T1–T2，再做 T3–T9 的独立模块，T10–T14 组装进程，T15–T16 验证交付。每段均可停在可测试状态。

| 文件 | 职责 |
|---|---|
| `Cargo.toml`、`Cargo.lock`、`src/lib.rs`、`src/main.rs` | 包、锁定依赖、模块导出和二进制分派 |
| `src/codex.rs`、`src/tmux.rs` | 已验证的 CLI 配置与报文适配、私有 tmux 命令及事件 |
| `src/entry.rs`、`src/store.rs` | 启动决策、会话身份与锁 |
| `src/wire.rs`、`src/delivery.rs` | 角色与流式分帧、确认和超时 |
| `src/metrics.rs`、`src/provider.rs` | 配置、采集、脱敏与 MCP 响应 |
| `src/panel.rs`、`src/layout.rs` | 绘制与分页、窗格可见性及实例管理 |
| `src/launch.rs`、`src/supervisor.rs`、`src/session.rs`、`src/recovery.rs` | 一次放行、事件串行处理、接入与退出交付、接管 |
| `tests/*.rs`、`tests/support/mod.rs`、`examples/fake_codex.rs` | 各任务列出的测试、隔离 PTY 与计数替身。替身不进入发布包 |
| `src/performance.rs`、`examples/compare.rs`、`integration/hud.zsh`、`RELEASE.zh.md` | 性能对照、独立包装段、交付与回滚手册 |

**执行约定。** T1 建立包名 `codex-hud-rs`，库名 `codex_hud_rs`，公共错误类型 `HudError`，`Result<T>` 表示 `std::result::Result<T, HudError>`。命令从包目录运行。每个测试代码块给出核心断言，在所列测试文件中补全导入、临时夹具与测试函数。T1、T2、T14 和 T16 的外部集成测试标记 `#[ignore]`，其余测试默认运行。每次新增模块在 `src/lib.rs` 导出，所需依赖随所属任务加入清单并更新锁文件。每次提交只暂存该任务列出的文件及实际变化的导出、清单与锁文件。提交前用 `git diff --cached --stat` 核对范围，`git diff --cached --check` 预期无输出。发现不相关暂存内容时仅提交本次路径，保留原暂存状态。

## 第一阶段 · 真实兼容性

### Task 1: 真实 Codex 接入探针

按已确认的规格 §3.2.1，在 src/ownership.rs 中先测试再实现按会话隔离的授权状态机。真实 PTY 探针的测试管理者和 T11 的正式 supervisor 复用该状态机。保留原始进程统计，逐会话断言实际发送者唯一。另测两个候选竞争及持有者失联。

**Files:** 新增 `src/ownership.rs`、`Cargo.toml`、`Cargo.lock`、`.gitignore`、`src/lib.rs`、`src/codex.rs`、`tests/support/mod.rs`、`tests/codex.rs`。

**Interfaces:**
- Consumes: 规格 §3.1、§6、§9，隔离的 CLI 配置。
- Produces: `probe_codex(home: &Path) -> Result<Capabilities>`、`hud_args(socket: &Path) -> Vec<OsString>`、`decode_status(line: &[u8]) -> Result<Status>`。`Capabilities` 记录下列实测值，`Status` 保存获准读取的状态字段。

- [x] **前置核验**　通过 CodeGraph MCP 核对现有 provider、启动器、配置优先级、数据库字段及测试发现机制，记录真实接口与规格差异。确认无路径冲突后在仓库根执行 `cargo new --lib --vcs none rust-hud --name codex-hud-rs`，进入 `rust-hud/`，确认新文件已同步后再读写。
- [x] **1 · 写失败测试**　`unique_provider_roundtrip`。测试在两个临时 HOME、CODEX_HOME 和 PTY 中并发调用真实 CLI，使用模拟指标及默认、旧 HUD、其他 provider 配置。禁止沿用个人登录信息。

```rust
let c = probe_codex(temp.path()).unwrap();
assert!(c.hud_instances_per_session >= 1);
assert_eq!(c.active_senders_per_session, 1);
assert!(c.register_ms <= 5000 && c.summary_cycle == [true, false, true]);
assert!(c.hints_visible && c.config_unchanged && c.sockets_isolated);
```

- [x] **2 · 验红**　`cargo test --test codex -- --ignored --nocapture`，预期缺少本任务接口或核心断言失败。
- [x] **3 · 最小实现**　在 `src/codex.rs` 实现 hud_args 与 decode_status，`tests/support/mod.rs` 提供 probe_codex 和隔离 PTY，`.gitignore` 仅忽略 `/target/`。依据核实的机制仅为本次传入设置，测试探针按原生摘要、空响应、恢复摘要顺序应答，核对屏幕、地址、注册耗时及配置前后摘要。保留脱敏的协议字段与版本说明，不能把内部 JSON 当 MCP。
- [x] **4 · 验绿**　`cargo test --test codex -- --ignored --nocapture`，预期 `unique_provider_roundtrip ... ok` 且 0 failed。

- [x] **兼容证据**　保留三种配置的脱敏差异和版本。无法证明唯一活跃发送者、地址隔离或原生恢复时停止后续开发，报告具体失败场景。
- [x] **5 · 提交**　`git add -- Cargo.toml Cargo.lock .gitignore src/lib.rs src/codex.rs src/ownership.rs tests/support/mod.rs tests/codex.rs`，按执行约定检查后运行 `git commit -m "test: verify scoped Codex HUD integration"`。

### Task 2: 私有 tmux 与退出证据

**Files:** 新增 `src/tmux.rs`、`tests/tmux.rs`。

**Interfaces:**
- Consumes: T1 的隔离 PTY。
- Produces: `Tmux::create(socket: &Path, size: (u16,u16)) -> Result<Tmux>`、`Tmux::inspect(&self) -> Result<Targets>`、`Tmux::next_event(&mut self) -> Result<Event>`。`Targets` 含服务标记、会话/窗口/窗格 ID、额外目标、客户端数、尺寸和退出状态。

- [x] **1 · 写失败测试**　`private_server_preserves_exit`。在临时用户配置中开启冲突 F8、自动退出、鼠标。两台私有测试服务分别运行快速退出和被信号终止的替身，插入外部窗格后执行受限清理，收集 `observed`。

```rust
assert_eq!(observed.exit_codes, [0, 42, 143]);
assert!(observed.upper_retained && observed.detached_alive);
assert!(observed.default_unchanged && observed.extra_pane_alive);
```

- [x] **2 · 验红**　`cargo test --test tmux -- --ignored --nocapture`，预期缺少本任务接口或核心断言失败。
- [x] **3 · 最小实现**　在 `src/tmux.rs` 实现上述接口及 `Tmux::cleanup(&self) -> Result<()>`。首次 `-f /dev/null -S`，后续 `-N -S` 加目标 ID。关闭规格 §3.3 四项，只保留上窗格退出状态。按 §3.4 限制绑定。为后续任务提供 `Tmux::apply(&self, args: &[OsString]) -> Result<()>`，只接受适配层构造的已校验目标和参数。钩子通知后回读 ID、死亡码和信号。出现额外目标只收已核实的 HUD 面板。
- [x] **4 · 验绿**　`cargo test --test tmux -- --ignored --nocapture`，预期 `private_server_preserves_exit ... ok` 且 0 failed。

- [x] **阶段检查**　真实 tmux 必须交付实际目标 ID、分离存活、快速退出码和信号测试结果。任一不满足则停止依赖这些能力的任务。
- [x] **5 · 提交**　`git add -- src/tmux.rs tests/tmux.rs`，按执行约定检查后运行 `git commit -m "feat: isolate tmux and preserve pane outcomes"`。

## 第二阶段 · 独立模块

### Task 3: 命令分流与参数保真

**Files:** 新增 `src/entry.rs`、`tests/entry.rs`。

**Interfaces:**
- Consumes: T1 `Capabilities`、T2 能力检查、`Invocation`（入口、OsString 参数、cwd、标准流、终端、配置）。
- Produces: `route(i: &Invocation) -> Route`，分支 `Direct`、`Hud`、`Sessions`、`Attach`、`Reject`。`direct(i: &Invocation) -> Result<i32>`。

- [x] **1 · 写失败测试**　`route_matrix_and_opaque_args`。表驱动覆盖 §3.1 每一行、15/16 行、递归、无 tmux、`exec`、重定向和 `resume --last`。在 `tests/entry.rs` 中用测试进程作为回显替身，验证 stdout 与 cwd 不变。`original` 含空格、单双引号、换行与 Unix 非 UTF-8 字节。

```rust
assert_eq!(route(&piped), Route::Direct);
assert_eq!(route(&other_auto), Route::Direct);
assert_eq!(route(&other_explicit), Route::Hud);
assert_eq!(captured.argv, original);
assert_eq!((captured.code, captured.stderr), (42, Vec::<u8>::new()));
```

- [x] **2 · 验红**　`cargo test --test entry`，预期缺少本任务接口或核心断言失败。
- [x] **3 · 最小实现**　在 `src/entry.rs` 按规格顺序匹配。显式管理命令先独立解析。未知覆盖走直通，原样继承标准流和 cwd。仅交互缺 tmux 提示一次 `brew install tmux`。
- [x] **4 · 验绿**　`cargo test --test entry`，预期 `route_matrix_and_opaque_args ... ok` 且 0 failed。

- [x] **5 · 提交**　`git add -- src/entry.rs tests/entry.rs`，按执行约定检查后运行 `git commit -m "feat: preserve CLI arguments and route interactive calls"`。

### Task 4: 会话文件与独占身份

**Files:** 新增 `src/store.rs`、`tests/store.rs`。

**Interfaces:**
- Consumes: T2 `Targets`、用户 UID、临时根目录。
- Produces: `Store::create(root: &Path) -> Result<Store>`、`Store::open(root: &Path, id: &str) -> Result<Store>`、`Store::claim(&self) -> Result<Owner>`、`Store::verify(&self, actual: &Targets) -> Result<()>`、`Owner::save(&self, record: &Record) -> Result<()>`。

- [x] **1 · 写失败测试**　`reject_alias_and_double_owner`。增加属主、伪造标记、普通文件冒充套接字、锁描述符跨 exec 及原子替换中断用例。

```rust
let owner = store.claim().unwrap();
assert!(store.claim().is_err());
assert!(Store::open(root, "../foreign").is_err());
assert!(Store::open(root, symlink_id).is_err());
assert!(Store::create(&overlong_root).is_err());
drop(owner);
assert!(store.claim().is_ok());
```

- [x] **2 · 验红**　`cargo test --test store`，预期缺少本任务接口或核心断言失败。
- [x] **3 · 最小实现**　在 `src/store.rs` 选用 `/private/tmp/codex-hud-<uid>`，校验私有根属主和权限，再建随机短 ID 目录 0700。独立锁不传给子进程。写 0600 临时文件后原子改名。`Record` 仅含 ID、私有地址、目标 ID 和生命周期状态。校验三条套接字路径长度、类型与目标。已退出结果读取只依赖已验证的私有记录。
- [x] **4 · 验绿**　`cargo test --test store`，预期 `reject_alias_and_double_owner ... ok` 且 0 failed。

- [x] **5 · 提交**　`git add -- src/store.rs tests/store.rs`，按执行约定检查后运行 `git commit -m "feat: own session state with an exclusive lock"`。

### Task 5: 控制与数据分帧

**Files:** 新增 `src/wire.rs`、`tests/wire.rs`。

**Interfaces:**
- Consumes: T1 `Status` 和规格 §6.1 的两条 JSON 样例。
- Produces: `Decoder::push(&mut self, bytes: &[u8]) -> Result<Vec<Frame>>`、`authorize(role: Role, msg: &Control) -> Result<()>`。`Frame` 区分 `Control`、`Snapshot`、`Ack`，后两者共享 `Key { connection, generation, seq }`。

- [x] **1 · 写失败测试**　`split_coalesced_and_oversized_frames`。`both` 拼接带换行的样例。补齐恰好 65536 字节含换行、拆开多字节字符、未知版本/字段和非法 UTF-8。

```rust
assert!(decoder.push(&both[..3]).unwrap().is_empty());
assert_eq!(decoder.push(&both[3..]).unwrap().len(), 2);
assert!(Decoder::default().push(&vec![b'x'; 65536]).is_err());
assert!(authorize(Role::Panel, &Control::Release).is_err());
```

- [x] **2 · 验红**　`cargo test --test wire`，预期缺少本任务接口或核心断言失败。
- [x] **3 · 最小实现**　在 `src/wire.rs` 定义注册、READY、放行、可见性、故障、结束和回执控制消息。逐帧限长后再用 Serde 解析，限制通道与发送角色。禁止日志回显原文。
- [x] **4 · 验绿**　`cargo test --test wire`，预期 `split_coalesced_and_oversized_frames ... ok` 且 0 failed。

- [x] **5 · 提交**　`git add -- src/wire.rs tests/wire.rs`，按执行约定检查后运行 `git commit -m "feat: bound and validate HUD socket frames"`。

### Task 6: 去重资格与背压

**Files:** 新增 `src/delivery.rs`、`tests/delivery.rs`。

**Interfaces:**
- Consumes: T5 `Snapshot`、`Key`、`Ack`，可注入的单调毫秒数。
- Produces: `Delivery::offer(&mut self, frame: Snapshot, now: u64)`、`written(&mut self, now: u64)`、`ack(&mut self, key: &Key, now: u64)`、`tick(&mut self, now: u64) -> Health`、`suppress(&self, now: u64) -> bool`、`reset(&mut self)`。

- [x] **1 · 写失败测试**　`ack_lease_and_stalled_peer`。再测未写完 100 ms、确认 999/1000 ms、1000 次覆盖只留末帧、未来 ACK、隐藏及换代旧 ACK、无在途帧静置 15 秒。

```rust
d.offer(f41, 0); d.written(10); d.ack(&k41, 30);
assert!(d.suppress(2029));
assert!(!d.suppress(2030));
d.offer(f42, 2100); d.written(2110); d.ack(&k41, 2200);
assert_eq!(d.tick(3110), Health::Fault);
assert!(!d.suppress(3110));
```

- [x] **2 · 验红**　`cargo test --test delivery`，预期缺少本任务接口或核心断言失败。
- [x] **3 · 最小实现**　在 `src/delivery.rs` 用一个在途槽和一个最新待发槽。写完才启动确认计时。只认当前键的首次确认，过期、不可见或故障立即失效。暂停和换代先 reset 再断开。
- [x] **4 · 验绿**　`cargo test --test delivery`，预期 `ack_lease_and_stalled_peer ... ok` 且 0 failed。

- [x] **5 · 提交**　`git add -- src/delivery.rs tests/delivery.rs`，按执行约定检查后运行 `git commit -m "feat: expire stale acknowledgements without blocking MCP"`。

### Task 7: 指标、配置与隐私

**Files:** 新增 `src/metrics.rs`、`tests/metrics.rs`。

**Interfaces:**
- Consumes: T1 `Status`、T5 `Snapshot`、只读 `codex/local.json`。
- Produces: `Settings::load(path: &Path) -> Result<Settings>`、`Collector::update(&mut self, status: Status, now: u64) -> Snapshot`、`Collector::accept(&mut self, result: Enrichment) -> bool`。

- [x] **1 · 写失败测试**　`metrics_survive_partial_data`。用锁定的临时 SQLite、未安装 Git、禁用 Git、缓存分母为零、账号切换和 A → B → A 数据生成 `m`。在模拟身份、正文和工具输出嵌入哨兵，检查消息、记录和日志。

```rust
assert_eq!(m.usage_5h_left_pct, Some(0));
assert_eq!(m.usage_week_left_pct, Some(81));
assert_eq!(m.cache_hit_pct, None);
assert!(!collector.accept(first_a));
assert!(!serialized.contains("SECRET_CANARY"));
```

- [x] **2 · 验红**　`cargo test --test metrics`，预期缺少本任务接口或核心断言失败。
- [x] **3 · 最小实现**　在 `src/metrics.rs` 实现 §7 全部口径。对照 README 的颜色、路径、时间、显示开关和账号配置，只读一次本地设置，未知键不回写。Git 缓存 3 秒，完整模式才按线程只读统计，建议两种查询各限 500 ms 且可取消。换线程或目录递增 generation，丢弃旧结果。清理控制序列，默认隐藏账号，禁止日志记录原文。定义 `sanitize(text: &str) -> String` 并对每个显示字段应用。
- [x] **4 · 验绿**　`cargo test --test metrics`，预期 `metrics_survive_partial_data ... ok` 且 0 failed。

- [x] **5 · 提交**　`git add -- src/metrics.rs tests/metrics.rs`，按执行约定检查后运行 `git commit -m "feat: collect scoped HUD metrics and redact output"`。

### Task 8: stdio provider 与数据发送

**Files:** 新增 `src/provider.rs`、`tests/provider.rs`。

**Interfaces:**
- Consumes: T1 `decode_status(line: &[u8]) -> Result<Status>`、T5 `Decoder`、T6 `Delivery`、T7 `Collector`。
- Produces: `async fn run_provider(control: UnixStream, data: PathBuf, settings: Settings) -> Result<()>`，控制连接来自 supervisor，数据路径由 panel 监听。

- [x] **1 · 写失败测试**　`provider_keeps_answering`。使用配对 UnixStream、模拟 stdio 和暂停的时钟，回放 §6.2 的 41/42 帧。在不推进写入计时器时先断言 MCP 响应已到。遮挡后再恢复，注入旧 ACK。

```rust
assert_eq!(reply_has_summary, [true, false, true]);
assert_eq!(non_mcp_stdout_lines, 0);
assert!(registered_before_first_request && replied_while_writer_blocked);
assert!(new_connection && late_ack_ignored);
```

- [x] **2 · 验红**　`cargo test --test provider`，预期缺少本任务接口或核心断言失败。
- [x] **3 · 最小实现**　在 `src/provider.rs` 注册后独立驱动 MCP、指标更新与单写者。先检查上下文和可见性，再生成原生响应，保留官方提示。故障通知管理者，控制断开继续原生响应，重连用新连接代号。
- [x] **4 · 验绿**　`cargo test --test provider`，预期 `provider_keeps_answering ... ok` 且 0 failed。

- [x] **5 · 提交**　`git add -- src/provider.rs tests/provider.rs`，按执行约定检查后运行 `git commit -m "feat: serve native status independently of panel delivery"`。

### Task 9: Ratatui 绘制与分页

**Files:** 新增 `src/panel.rs`、`tests/panel.rs`。

**Interfaces:**
- Consumes: T5 `Snapshot`、T7 `Settings`、终端实际宽高。
- Produces: `pages(snapshot: &Snapshot, size: (u16,u16), settings: &Settings) -> Vec<Page>`、`async fn run_panel(control: UnixStream, data: PathBuf, settings: Settings) -> Result<()>`。

- [x] **1 · 写失败测试**　`graphemes_fit_and_ack_after_draw`。用 Ratatui TestBackend 测 1 列 × 1 行、中文、Emoji、组合字符、路径、页码、缩放、15 秒空闲和模拟绘制错误。

```rust
assert!(rows.iter().all(|r| UnicodeWidthStr::width(r.as_str()) <= width));
assert_eq!(page_after_generation_change, 0);
assert_eq!(acks_after_failed_draw, 0);
assert_eq!(page_after_full_cycle, 0);
```

- [x] **2 · 验红**　`cargo test --test panel`，预期缺少本任务接口或核心断言失败。
- [x] **3 · 最小实现**　在 `src/panel.rs` 绑定数据套接字并初始化后发 READY。按 §5.1 优先级拆列分页，字素过宽时消费该字素并以可放下的省略标记替代，保证推进。F8 本地重绘。只在成功绘制新帧后确认。
- [x] **4 · 验绿**　`cargo test --test panel`，预期 `graphemes_fit_and_ack_after_draw ... ok` 且 0 failed。

- [x] **5 · 提交**　`git add -- src/panel.rs tests/panel.rs`，按执行约定检查后运行 `git commit -m "feat: render and page the lower pane safely"`。

## 第三阶段 · 会话管理和组装

### Task 10: 高度与面板状态

**Files:** 新增 `src/layout.rs`、`tests/layout.rs`。

**Interfaces:**
- Consumes: T2 `Targets`、T7 `Settings`、面板实例 ID 和可见性事件。
- Produces: `height(h: u16, full: bool, manual: Option<u16>) -> u16`、`Layout::apply(&mut self, event: LayoutEvent, now: u64) -> Vec<Action>`，动作包括调整、释放、重建、绑定和可见性通知。

- [x] **1 · 写失败测试**　`resize_does_not_revive_faults`。注入连续尺寸变化、READY 迟到、旧实例退出、独占上窗格、切走窗口、分离、重建中再次缩小及陌生目标。

```rust
assert_eq!([15,16,29,30,44,45,59,60].map(|h| height(h,true,None)), [0,3,3,5,5,8,8,10]);
assert_eq!(height(62,false,None), 6);
assert_eq!(height(62,true,Some(15)), 15);
assert_eq!((rebuilds_after_shrink, rebuilds_after_fault), (1,0));
```

- [x] **2 · 验红**　`cargo test --test layout`，预期缺少本任务接口或核心断言失败。
- [x] **3 · 最小实现**　在 `src/layout.rs` 合并 100 ms 变化，按 H−13 限高。显式高度优先，非法值用自动。分离只暂停，主动收起可恢复一次，重建限 1 秒。异常后锁定故障直到会话结束，F8 仅对可见就绪实例生效。
- [x] **4 · 验绿**　`cargo test --test layout`，预期 `resize_does_not_revive_faults ... ok` 且 0 failed。

- [x] **5 · 提交**　`git add -- src/layout.rs tests/layout.rs`，按执行约定检查后运行 `git commit -m "feat: separate hidden collapsed and failed panel states"`。

### Task 11: 启动协议与一次放行

**Files:** 新增 `src/launch.rs`、`src/supervisor.rs`、`examples/fake_codex.rs`、`tests/launch.rs`。

**Interfaces:**
- Consumes: T2 `Tmux`、T3 `Invocation`、T4 `Owner`、T5 `Control`、T10 `Layout`。
- Produces: `async fn start(i: Invocation) -> Result<Launch>`、`async fn supervise(owner: Owner, control: UnixListener) -> Result<()>`、`wait_and_exec(socket: &Path) -> Result<()>`。`Launch` 为 `Direct`、`Released` 或 `Unknown`，后两者携带会话 ID。

- [x] **1 · 写失败测试**　`lost_release_never_replays`。计数替身逐次写入临时计数器，记录参数字节。覆盖 3 秒准备、1 秒 READY、放行写一半、记录落盘后崩溃、重复请求、等待通道 EOF 及 5 秒注册失败。运行测试前执行 `cargo build --example fake_codex`，预期成功。

```rust
assert_eq!(prepare_timeout.direct_count, 1);
assert_eq!(lost_reply.direct_count, 0);
assert!(lost_reply.exec_count <= 1);
assert_eq!(crash_after_save.recovery_execs, 0);
assert_eq!(started.argv, original_with_scoped_flags);
```

- [x] **2 · 验红**　`cargo test --test launch`，预期缺少本任务接口或核心断言失败。
- [x] **3 · 最小实现**　在 `src/launch.rs` 实现 start 和 wait_and_exec。launcher 发送前封锁直通，等待端只接受一次明确许可，以参数数组 exec。测试启动器直接调用库接口，独立的 `examples/fake_codex.rs` 只替代 Codex，不依赖尚未创建的 main。`src/supervisor.rs` 脱离终端，独占锁，先监视上窗格再启动 panel。原子保存放行后通知等待端。注册超时仅释放面板。
- [x] **4 · 验绿**　`cargo test --test launch`，预期 `lost_release_never_replays ... ok` 且 0 failed。

- [x] **5 · 提交**　`git add -- src/launch.rs src/supervisor.rs examples/fake_codex.rs tests/launch.rs`，按执行约定检查后运行 `git commit -m "feat: release Codex once per private session"`。

### Task 12: 独占接回与退出交付

**Files:** 新增 `src/session.rs`、`tests/session.rs`。

**Interfaces:**
- Consumes: T2 `Targets`、T4 `Owner`、T11 `Launch`。
- Produces: `Session::reserve(&mut self, actual: &Targets) -> Result<Reservation>`、`Session::finish(&mut self, outcome: Outcome, now: u64) -> Result<i32>`、`list(root: &Path) -> Result<Vec<Summary>>`、`async fn attach(id: &str) -> Result<i32>`。

- [x] **1 · 写失败测试**　`single_attach_exit_wins`。并发两个接回请求，加入预约中断、已失效 ID、快速退出、SIGTERM、分离与退出同时发生、服务崩溃、结果写完即断线。检查 1 秒和 4 秒两个期限。

```rust
assert_eq!(accepted, 1);
assert_eq!(pid_before, pid_after);
assert_eq!(outcomes, [0,42,143,125]);
assert_eq!(late_result_at_2000_ms, Some(42));
assert_eq!(cleanup_count, 1);
```

- [x] **2 · 验红**　`cargo test --test session`，预期缺少本任务接口或核心断言失败。
- [x] **3 · 最小实现**　在 `src/session.rs` 先核验真实客户端和预约（建议 3 秒到期再复核），`attach-session -E` 只接回现有目标。列表仅 ID 和状态。按 §4.3 回读死亡状态优先，原子写结果后通知。1 秒未确认可结束服务清理，结果保留到回执或写入后 4 秒，无待交付方可立即回收。信号退出按 128 + 信号编号返回。主动分离返回 0 和 ID，无结果返回 125，额外目标保留。
- [x] **4 · 验绿**　`cargo test --test session`，预期 `single_attach_exit_wins ... ok` 且 0 failed。

- [x] **5 · 提交**　`git add -- src/session.rs tests/session.rs`，按执行约定检查后运行 `git commit -m "feat: serialize reattachment and retain exit results"`。

### Task 13: 管理者异常接管

**Files:** 新增 `src/recovery.rs`、`tests/recovery.rs`。

**Interfaces:**
- Consumes: T4 `Store`、T11 `supervise`、T12 `Session::finish`。
- Produces: `async fn recover(store: &Store, client: Option<ClientId>) -> Result<Recovery>`，分支 `ResultCode(i32)`、`Managed`、`Detached`。

- [x] **1 · 写失败测试**　`only_one_replacement`。测试在线失联、离线接回、结果已落盘但服务已关、两人争锁、持锁者无响应及放行后上窗格未执行。

```rust
assert_eq!(replacement_count, 1);
assert_eq!(original_launcher_code, 42);
assert_eq!(locked_timeout_code, 125);
assert_eq!((replayed_commands, rebuilt_panels), (0,0));
```

- [x] **2 · 验红**　`cargo test --test recovery`，预期缺少本任务接口或核心断言失败。
- [x] **3 · 最小实现**　在 `src/recovery.rs` 先读取可信结果，再核对目标并尝试取锁。持锁时仅重连。接管后先注册再回读，注销 F8，保持面板故障。3 秒到期仅分离自己的客户端并告知 ID，禁止再调用启动函数。
- [x] **4 · 验绿**　`cargo test --test recovery`，预期 `only_one_replacement ... ok` 且 0 failed。

- [x] **5 · 提交**　`git add -- src/recovery.rs tests/recovery.rs`，按执行约定检查后运行 `git commit -m "feat: recover supervision without restarting Codex"`。

### Task 14: 串联四个角色与真实终端验收

**Files:** 新增 `src/main.rs`、`integration/hud.zsh`、`tests/terminal.rs`。

**Interfaces:**
- Consumes: T3 `route`、T8 `run_provider`、T9 `run_panel`、T11 `start` 和 `supervise`、T12 `attach` 和 `list`、T13 `recover`。
- Produces: `async fn run(args: Vec<OsString>) -> Result<i32>` 和独立可执行程序 `codex-hud-rs`。

- [x] **1 · 写失败测试**　`terminal_contract`。在隔离 zsh 和两个真实 PTY 中用计数替身跑 A1–A11，验证长输出、复制、关闭终端、换终端接回与故障时原 PID。另用真实 CLI 跑一次摘要恢复与官方提示测试。

```rust
assert_eq!(hud1.exec_count, 1);
assert_eq!(hud1.initial_pid, hud1.reattached_pid);
assert_ne!(hud1.socket, hud2.socket);
assert!(upper_focused && f8_consumed && paste_unchanged && ctrl_c_delivered);
assert!(original_server_untouched && owned_resources_released);
```

- [x] **2 · 验红**　`cargo test --test terminal -- --ignored --nocapture`，预期缺少本任务接口或核心断言失败。
- [x] **3 · 最小实现**　在 `src/main.rs` 分派入口和内部角色，串起控制监听、私有 tmux 事件、布局动作与退出交付。`integration/hud.zsh` 仅在无旧别名或函数时包装交互入口，其余原样调用真实 CLI。用相同的测试配置校验 `sessions` 仅列出 ID 和状态、F8 不改焦点、有效 ACK 后不重复、终端分离不导致清理。不写用户配置。
- [x] **4 · 验绿**　`cargo test --test terminal -- --ignored --nocapture`，预期 `terminal_contract ... ok` 且 0 failed。

- [x] **全量检查**　运行 `cargo fmt --check && cargo build --locked --example fake_codex && cargo test --locked && cargo test --locked -- --ignored --test-threads=1`。预期格式通过，普通与隔离测试分别零失败，核对真实测试执行数量。
- [x] **5 · 提交**　`git add -- src/main.rs integration/hud.zsh tests/terminal.rs`，按执行约定检查后运行 `git commit -m "feat: connect HUD roles and verify terminal behavior"`。

## 第四阶段 · 交付演练

### Task 15: 性能采样与对照判定

**Files:** 新增 `examples/compare.rs`、`tests/performance.rs`、`src/performance.rs`。

**Interfaces:**
- Consumes: T14 候选包、已独立准备的 `235830b` 基线、相同 PTY 事件流。
- Produces: `evaluate(node: &Samples, rust: &Samples) -> Result<bool>` 和 `compare` 开发示例。

- [x] **1 · 写失败测试**　`refuse_incomplete_or_regressed_samples`。为四个指标分别增加恰好达标、刚好超限和缺失样本。校验单核 CPU 的百分点差、RSS 采样时刻和延迟 P95。

```rust
assert!(evaluate(&node, &at_limits).unwrap());
assert!(!evaluate(&node, &slower).unwrap());
assert!(evaluate(&node, &only_29_runs).is_err());
```

- [x] **2 · 验红**　`cargo test --test performance`，预期缺少本任务接口或核心断言失败。
- [x] **3 · 最小实现**　在 `src/performance.rs` 实现判定，固定 P95 为排序后第 ceil(0.95 × n) 个值，在 `examples/compare.rs` 按 §9 用 204 × 62 PTY 交替新建服务，每版 30 次，每次空闲 60 秒每秒采样，长输出至少 100 次按键。计入全部 HUD、单列 tmux、排除 Codex。冷启动 P95 不升，RSS 中位数 ≤80%，CPU 增幅 ≤0.5 个百分点，延迟 P95 增幅 ≤5 ms。
- [x] **4 · 验绿**　`cargo test --test performance`，预期 `refuse_incomplete_or_regressed_samples ... ok` 且 0 failed。

- [x] **实测**　先执行 `cargo build --release --locked`。设置 `HUD_NODE_BIN` 为验证过的基线入口绝对路径，执行 `cargo run --release --locked --example compare -- "$HUD_NODE_BIN" "$PWD/target/release/codex-hud-rs"`。预期输出每版样本数、四项汇总和逐项判定。不能采样或不达标则保持试用状态，禁止宣称性能通过。
- [x] **5 · 提交**　`git add -- examples/compare.rs tests/performance.rs src/performance.rs`，按执行约定检查后运行 `git commit -m "test: compare HUD performance against the Node baseline"`。

### Task 16: 双架构试用与回滚演练

**Files:** 新增 `RELEASE.zh.md`、`tests/rollback.rs`。

**Interfaces:**
- Consumes: T14 独立入口、T15 `evaluate` 与脱敏测量记录。
- Produces: `codex-hud-rs sessions`、`codex-hud-rs attach <id>`、两份独立架构构建与按架构列出的通过记录。

- [x] **1 · 写失败测试**　`rollback_preserves_live_session`。将既有链接和包装段复制为临时 HOME 中的模拟安装。以缺少备份的临时切换作为红例，切换后保持一个 Rust 会话，恢复旧入口并重开交互 zsh。

```rust
assert_eq!(after.link, before.link);
assert_eq!(after.config_bytes, before.config_bytes);
assert_eq!(after.attached_pid, before.attached_pid);
assert!(after.node_is_default && after.rust_version_retained);
```

- [x] **2 · 验红**　`cargo test --test rollback -- --ignored --nocapture`，预期恢复链接或配置断言失败。
- [x] **3 · 最小实现**　在 `RELEASE.zh.md` 写清手动安装 tmux、选择架构、独立版本目录、备份、可逆切换和保留旧二进制接回。将同样的备份与恢复操作应用到 `tests/rollback.rs` 的临时夹具，验证 A12。禁止测试写真实 HOME。
- [x] **4 · 验绿**　`cargo test --test rollback -- --ignored --nocapture`，预期 `rollback_preserves_live_session ... ok` 且 0 failed。

- [ ] **分别验证**　在两台对应架构的 macOS 环境各运行 `cargo build --release --locked --target "$TARGET"`，TARGET 分别取 `aarch64-apple-darwin`、`x86_64-apple-darwin`。在对应机器重跑 T14、T15 和本任务。记录架构、版本、实测判定。缺少任一实机时仅标记已验证架构。
- [x] **5 · 提交**　`git add -- RELEASE.zh.md tests/rollback.rs`，按执行约定检查后运行 `git commit -m "docs: rehearse macOS trial and rollback"`。

## 验收追踪与停止条件

| 规格 | 负责的任务 | 交付证据 |
|---|---|---|
| §1–3、A1、A2、A3 | T1–T5、T11、T14 | CLI 响应序列、私有目标和计数替身的启动次数 |
| §5、A4、A5 | T9、T10、T14 | 宽高边界表、焦点及按键结果、旧实例事件记录 |
| §6、A6、A7 | T5–T8、T14 | 模拟时间线、队列上界、代次隔离与可见性变化 |
| §4、A8、A9、A10 | T4、T11–T14 | 原 PID、抢占拒绝、恢复次数、退出码与回收范围 |
| §7、A11 | T7–T9、T14 | 脱敏夹具、独立额度、缺失数据及数据库降级 |
| §8–10、A12 | T14–T16 | 按架构记录兼容性、性能和回滚结果 |

执行结束时逐项给出通过、失败或未验证及原因。出现重复启动、上窗格误杀、输入阻塞、跨会话污染、脚本输出变化或敏感值泄漏时停止切换。任何真实验证未完成时保留独立试用入口。发布、安装到个人目录、推送或变更默认入口均需另行决定。

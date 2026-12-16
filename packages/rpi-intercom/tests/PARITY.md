# Pi Intercom behavioral comparison / Pi Intercom 行为对照

The reference is [Pi Intercom 0.15.2](https://github.com/mbundgaard/pi-intercom/blob/d918e95053e49fefb0e928cacd7dd07849db28f5/src/index.ts). The native implementation has [16 parent tools](../src/plugin.rs). Both adapters consume [the same inputs and 14 expected observations](matrix.json). Matching the observations verifies the specified outcomes only. It does not establish wire, API or terminal compatibility.

原版固定为 `d918e95053e49fefb0e928cacd7dd07849db28f5`。两端使用同一份输入和 14 项预期观察值。下表按原版 21 个工具逐项记录。工具名均省略 `intercom_`。双端表示共享断言覆盖部分行为，单端表示只有原生回归，未覆盖表示没有共同验收。

| Reference / 原版 | Native / 原生入口 | Evidence / 验收范围 | Difference / 差异 |
| --- | --- | --- | --- |
| `activate` | Extension loading | 未覆盖 / none | 无项目激活文件和协调者选举 / No shared activation file or election |
| `configure_models` | `.rpi/intercom.json` templates | 单端 / native | 模板有项目和成员默认值，通过文件配置，无协调者模型切换 / File-based defaults for template workers |
| `create_worker` | `spawn` | 单端 / native | 原生直接启动 RPC 子进程 / No anonymous launcher registration |
| `configure_worker` | `configure_worker` | 双端 / stagedBeforeReload | 暂存版本保存在内存 / Staged profile is in memory, no port or branch edits |
| `reload_worker` | `reload_worker` | 双端 / passiveReload, busyReloadRejected | 忙时原版会清除已加载职责，原生保留旧版 / Native retains the active profile on refusal |
| `send` | `send`, `link`, `intercom_worker` | 双端 / unconfiguredPeerRejected, busyRecipientGotQuestion, answerReturned, coordinatorGotQuestion | 原版按名字投递。原生按 ID 关联回复，同伴消息等下一轮，主会话可显式插入当前轮 / Native queues peer turns and supports explicit coordinator steering |
| `worker_status` | `list`, `report` | 单端 / native | 无分页健康探测 / No paginated active probes |
| `list` | `list` | 单端 / native | 按父会话和项目隔离 / Scoped live roster and optional saved entries |
| `request_status` | `report` | 未覆盖 / none | 查询本地状态，无远端请求 / Local state only |
| `report_work` | `intercom_worker` or settled `report` / `clear` | 双端 / reportedStatuses, subjectInNotification, clearNotified | 原生可在回合内通过工具提交，清除后为 null / Original stores a clear tombstone |
| `report_status` | Lifecycle observation | 未覆盖 / none | 无独立状态上报端点 / No worker presence tool |
| `stop_worker` | `stop` | 单端 / native | 原版禁用，原生可取消 / Native cancellation is active |
| `close_worker` | `close_worker` | 双端 / prematureClose, duplicateClosedTwice | 原版重复请求复用任务，原生拒绝重复且验证 RPC 退出 / Native refuses duplicates and confirms child shutdown |
| `report_handoff` | worker tool or settled handoff | 双端 / handoffRetained | 原生核对任务 ID 和回合结束 / Native validates job ID and settlement, no pane proof |
| `resume_worker` | `resume` | 双端 / sameWorkerResumed | 原版用模拟启动器，原生校验真实记录和权限 / Native reopens the actual transcript after parent restart |
| `remove_worker` | `stop` | 未覆盖 / none | 无单独遗忘登记操作 / No registry-only removal |
| `open_monitor` | `/intercom panel on` | 单端 / native | 使用终端侧栏 / In-process sidebar only |
| `close_monitor` | `/intercom panel off` | 单端 / native | 只关闭侧栏和页脚 / No Herdr pane lifecycle |
| `configure_monitor` | — | 未覆盖 / none | 无持久布局 / No saved placement |
| `configure_workspace` | `spawn` with `writePaths` | 单端 / native | Unix 独立工作树，不允许共享目录写入 / Detached worktrees only |
| `set_multiplexer` | — | 未覆盖 / none | 无终端启动器切换 / No launcher switch |

## Reproduce / 复现

Use a separate upstream checkout, Node 22.23.5 and Python 3.11+. Run from the extension workspace root. `git checkout --detach` below affects only the new temporary clone. The example uses macOS. Use the filenames in [the installation guide](../README.md) on other platforms.

从本仓库根目录执行。原版使用独立临时副本。以下示例适用于 macOS，其他平台请参阅[中文安装说明](../README.zh-CN.md)调整文件名。

```sh
work=$(mktemp -d "${TMPDIR%/}/intercom-compare.XXXXXX")
git clone https://github.com/mbundgaard/pi-intercom.git "$work/ref"
git -C "$work/ref" checkout --detach d918e95053e49fefb0e928cacd7dd07849db28f5
(cd "$work/ref" && npm ci --ignore-scripts --no-audit --no-fund && ./node_modules/.bin/tsc)
node packages/rpi-intercom/tests/reference.mjs "$work/ref"
cargo build --locked --release -p rpi-intercom -p rpi-mess
python3 -Bu packages/rpi-intercom/tests/installed.py \
  --rpi "$(command -v rpi)" \
  --extension "${CARGO_TARGET_DIR:-target}/release/librpi_intercom.dylib" \
  --mess "${CARGO_TARGET_DIR:-target}/release/rpi-mess" --rounds 20
```

- [Reference](reference.mjs) runs the real upstream `Intercom`, configuration, reports, loopback transport and handoff workflow. The host, worktree validation, identity, launch and pane close are fixtures. No real Pi or Herdr application is exercised.
- [Native](collaboration.py) runs inside [the installed RPC suite](native.py) with the real rpi CLI and a loopback model. It additionally checks wrong reply recipients, single-use replies, queue limits, unlink/relink, permission escalation, wrong handoff IDs, interruption and timeout. This validates deterministic routing and persistence, not a particular model's probability of emitting valid JSON.
- Local verification used Node 22.23.5 and rpi 1.1.1 on macOS arm64. Both adapters met all 14 expected observations. The GitHub workflow runs the reference job on Linux and the native suite on Linux, macOS and Windows. Unix-only checks and integration are skipped on Windows.

本机在 macOS arm64、Node 22.23.5 和 rpi 1.1.1 下验证，两端均满足 14 项预期。原版实际运行上游 Runtime、配置、回环通信、报告及交接逻辑，宿主、工作树校验、启动器和 Herdr 关闭使用测试替身。原生端使用真实 CLI 和本地模拟模型。未测试真实 Herdr、跨实现互通和外部模型遵循 JSON 格式的概率。原生新增的 `changes`、`check`、`integrate` 及 Mess `post`、`inbox` 由原生套件单独覆盖。

The native-only [live tool suite](live_tools.py) checks that questions and reports are visible before settlement, a correlated coordinator answer arrives in the same Worker turn, and a tool-authored handoff closes only after settlement. The shared 14 observations still exercise the original common behaviors.

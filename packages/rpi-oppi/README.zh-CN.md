# rpi-oppi

[English](README.md)

这个原生扩展参考了 [Hugging Face 的 Oppi](https://github.com/huggingface/oppi/tree/69332e8895509ca4c76d756fbe5dcd53316d23c3)。默认只增强结果。完整模式面向本地 CLI 的无人值守任务，显式启用后接管 `bash`、`read`、`edit`、`write`。模型、推理历史、压缩和会话仍由 RPI 管理。

## 使用

在 `rpi-extension` 仓库根目录构建。以下命令适用于 macOS，Linux 将库名换成 `librpi_oppi.so`，Windows 使用 `rpi_oppi.dll`。

```sh
cargo build --locked -p rpi-oppi
plugin="$PWD/target/debug/librpi_oppi.dylib"
# 只增强结果
rpi --extension "$plugin"
# 完整模式，保留已安装的权限扩展
OPPI_MODE=full rpi --extension "$plugin" --tools read,bash,edit,write -p '修复失败的测试并验证'
```

- `OPPI_MODE=preview` 为默认值。使用宿主工具，在 `tool_result` 中增加差异、图片路径和写入统计。Unix 上只对宿主已截断的 Bash 输出尝试从本地临时日志恢复首尾，最多 4000 和 8000 字节。检查文件名、目录、权限、所有者、链接、长度和可见尾部，失败时保留原结果。Windows 保留宿主 Bash 输出。已在 RPI 1.2.0 和 1.6.1 上验证。
- `OPPI_MODE=full` 要求宿主支持 SDK 1.5.0 的 `prepare_arguments`，已在 RPI 1.6.1 上验证。宿主缺少钩子时完整模式注册失败。只有识别出原生四工具默认提示词时才替换为无人值守提示词，保留工作目录、追加规则、项目和技能上下文。自定义系统提示词或不同的工具列表沿用宿主提示词。避免同时加载其他替换同名工具的扩展。
- 完整模式使用本机文件系统和进程环境，只应在允许这四个工具直接访问本机的 CLI 中启用。共享宿主的 `agentId` 调用会被拒绝。使用远程或委托文件 I/O 时请选择预览模式。结果正文会发给模型并写入会话，差异可能包含相邻行。若有结果脱敏扩展，请将其注册在本扩展之后。

## 完整模式行为

| 工具 | 行为 |
| --- | --- |
| `read` | 单次最多 2000 行或 50 KB。图片保留附件和缩放提示，标注带引号的输入路径。 |
| `edit` | 对同一份原文做多处唯一、不重叠的替换。成功后附加最多 3000 个 Unicode 字符的差异，保留结构化详情。 |
| `write` | 创建父目录和文件或覆盖已有文件，返回路径、行数、UTF-8 字节数。 |
| `bash` | 每次调用启动新 Shell，合并标准输出和错误，折叠回车进度条，停止发送增量工具输出。保留开头约 1/3、末尾约 2/3，优先按整行截断，附省略量、行范围、完整日志路径及 `grep` / `sed` 提示。非零退出和超时保留错误标志，运行 30 秒以上时附耗时。 |

完整模式复用 `rpi-tools` 的文件操作和图片处理。SDK 仅为本扩展注册的工具规范化参数，随后由宿主校验和审批。规范字段优先，模型不得提供 `__rpi`。缺参会提示所需字段，参数值不会出现在本扩展的缺参提示中。

| 规范字段 | 兼容别名 |
| --- | --- |
| `path` | `file_path`, `filePath`, `filename`, `file`, `absolute_path` |
| `offset` / `limit` | `start_line`, `line` / `lines`, `max_lines` |
| `content` | `contents`, `text`, `data` |
| `oldText` / `newText` | `old_string`, `old_str`, `old` / `new_string`, `new_str`, `new`，支持顶层和 `edits` 数组 |
| `command` / `timeout` | `cmd`, `script` / `timeout_seconds`, `timeoutSeconds`, `timeout_sec`，支持数字字符串 |

| 环境变量 | 默认值和限制 |
| --- | --- |
| `OPPI_BASH_TIMEOUT` | 300 秒，单次 `timeout` 优先，正数，上限 86400 秒。 |
| `OPPI_MAX_OUTPUT_CHARS` | 12000 个 Unicode 字符，上限 120000。格式提示另计。 |
| `OPPI_OUTPUT_DIR` | 系统临时目录下的 `oppi-output`。自定义路径必须为绝对路径。Unix 上拒绝符号链接目录和其他用户可写的目录。 |

Bash 先读取全局 `settings.json` 的 `shellPath` 和 `shellCommandPrefix`。未指定程序时使用 `RPI_BASH_PATH` 或 `/bin/bash`，Windows 默认使用 `bash.exe`。超限输出单独保存原始快照，可能含敏感信息，用完应清理。命令结束后，扫描预览和复制快照会分块检查取消信号，共用 15 秒处理时限。扫描或快照失败时显示提示。

Unix 上后台输出写入文件，普通返回后服务可以继续运行。超时向进程组发送 SIGINT，通常能保留忽略该信号的后台作业。若 2 秒后前台仍未退出，为防止失控会强制结束整组。取消时直接终止整组。Windows 使用进程作业，不能保证后台存活。启动服务建议显式重定向日志、检查就绪状态，并在使用结束后停止服务。

## 验证与对比

从仓库根目录运行。离线测试使用本机模拟模型和临时工作区。`--compare` 对照原版和完整模式，`--gate` 检查无审批界面时拒绝别名调用。下列实机验证平台为 macOS ARM64，未验证 Linux 和 Windows。

```sh
cargo test --locked -p rpi-oppi
cargo build --locked -p rpi-oppi -p rpi-permission-gate
python3 packages/rpi-oppi/tests/native_smoke.py --rpi "$(command -v rpi)" \
  --extension target/debug/librpi_oppi.dylib --compare --gate target/debug/librpi_permission_gate.dylib
```

最初让后台作业在 100 毫秒后写入输出，恰好与宿主关闭管道的等待时间重合，原版偶尔也能完成。改为 350 毫秒后写入，两组各重复 3 次，结果一致。固定脚本中，四组别名成功数从 0 变为 4，普通返回和超时两个后台作业从 0 个完成变为 2 个。进度条只保留最终状态。系统提示词和工具定义合计从 4696 缩短到 2646 字符。长错误输出从 51436 缩短到 12239 字符，流式工具更新从 12 降到 0。

[真实模型逐次记录](tests/comparison.jsonl) 使用 RPI 1.6.1、DeepSeek-V4.1-Flash、`max`，每类任务每组 3 次，交替先后顺序。按最终 JSON 内容评分。以下总 token 包含缓存读取和生成。此轮使用开发构建，随后补充了 Shell 配置兼容和参数边界处理，并用离线对照复核。

| 任务 | 原版通过 | 完整模式通过 | 原版总 token | 完整模式总 token |
| --- | ---: | ---: | ---: | ---: |
| 修改配置 | 3/3 | 3/3 | 23931 | 27411 |
| 提取长日志错误 | 3/3 | 3/3 | 34743 | 65435 |
| 提取进度条结果 | 3/3 | 3/3 | 41533 | 16404 |
| 合计 | 9/9 | 9/9 | 100207 | 109250 |

首轮输入平均从 1371 降到 950 token。工具调用从 32 增到 36 次，总耗时从 137.81 增到 158.63 秒。样本少，任务较简单，不能据此推断通用解决率、费用或官方榜单分数。未运行 Terminal-Bench 和 DeepSWE。

以下可选命令会调用指定的真实模型并产生费用。它用 `--local-only` 隔离扩展，允许模型在临时工作区运行四个本地工具。临时目录不提供安全沙箱，请在适合运行模型生成命令的环境里执行。

```sh
python3 packages/rpi-oppi/tests/live_compare.py --rpi "$(command -v rpi)" \
  --extension target/debug/librpi_oppi.dylib --provider "$PROVIDER" --model "$MODEL" --thinking max --repeats 3
```

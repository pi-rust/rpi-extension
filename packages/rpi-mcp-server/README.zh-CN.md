# rpi-mcp-server

[English](README.md)

将原生 rpi Agent 提供给 MCP 客户端。`rpi-mcp-bridge` 支持 stdio 和 Streamable HTTP，`rpi --mcp` 是原生扩展的 stdio 入口。

## 启动桥接进程

客户端配置 stdio 时直接启动 `rpi-mcp-bridge`。通过 HTTP 连接时先启动监听器，再将客户端指向 `/mcp`。

```sh
rpi-mcp-bridge --http 127.0.0.1:8080 --cwd /path/to/workspace
```

非回环地址需要 `--token`。远程部署可由 TLS 代理保护连接，用 `--allow-origin` 配置浏览器来源。`/mcp/ws` 是私有 WebSocket 接口，标准 MCP 客户端使用 stdio 或 `/mcp`。

## MCP 2026-07-28

stdio 和 HTTP 自动识别新版请求。每次请求在 `params._meta` 中携带 `io.modelcontextprotocol/protocolVersion` 和 `io.modelcontextprotocol/clientCapabilities`，可直接调用 `server/discover`、工具和资源接口。无需 `initialize`。可缓存结果标记为私有，`ttlMs` 为 0。

HTTP 每次 POST 只发送一个请求，提供与正文一致的 `MCP-Protocol-Version`、`Mcp-Method` 及调用工具或读取资源时的 `Mcp-Name`。服务端返回 JSON。发现和列表无需启动原生进程。每次工具调用或资源读取独占一个短期原生进程，受 `--max-sessions` 限制，不分配 MCP 会话 ID。需要跨 HTTP 调用延续对话时请使用旧版模式。新版暂不支持 `subscriptions/listen` 和多轮输入，无法回答的原生对话框会被拒绝。

## 旧版会话与恢复

HTTP 客户端在 `initialize` 后保留响应的 `Mcp-Session-Id`，后续请求携带它。SSE 流可以通过 `Last-Event-ID` 恢复已有响应，过期或未知的游标会明确返回错误。`DELETE /mcp` 结束会话。

同一个调度器处理工具、资源、进度和取消。原生进程和运行结算由 `rpi-extcore` 管理。通过资源读取获取消息或会话状态。

[详细部署和客户端配置](../../docs/mcp-server.md) · [HTTP 接口表](README.md#http-and-websocket)

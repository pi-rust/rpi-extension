# rpi-mcp-adapter

[English](README.md)

在原生 rpi 使用 MCP 服务公开的工具和资源。支持子进程 stdio 和 Streamable HTTP。扩展负责工具注册、会话上下文和结果呈现，连接与资源订阅由 `rpi-mcp-core` 管理。

## 配置和调用

在授权使用项目资源的工作区内创建 `.rpi/mcp.json`。也可用 `RPI_MCP_CONFIG` 指定文件，或在请求里传更优先的 `configPath`。

```json
{"mcpServers":{"local":{"command":"node","args":["server.js"]},"remote":{"url":"http://localhost:8931/mcp"}}}
```

对支持 [MCP 2026-07-28](https://modelcontextprotocol.io/specification/2026-07-28) 的服务，按服务设置 `protocolVersion`。以下示例需要已安装兼容的桥接程序，并单独启动 HTTP 监听器。

```json
{"mcpServers":{"local":{"command":"rpi-mcp-bridge","protocolVersion":"2026-07-28"},"remote":{"url":"http://127.0.0.1:8080/mcp","protocolVersion":"2026-07-28"}}}
```

直接传 `url` 时，每次调用 `mcp_list`、`mcp_call` 或 `mcp_resource` 都要传 `"protocolVersion":"2026-07-28"`。指定服务名时以配置文件为准。新版从 `server/discover` 开始，支持工具列表、调用和资源列表、读取。需要旧版握手或资源订阅时，省略该字段。`mcp_request` 保持原有的原始诊断行为。

用 `mcp_list` 查看配置、工具名或指定工具的签名。`probe: false` 只列配置而无需启动服务。知道工具名时直接用 `mcp_call`，并检查结构化结果。

```json
{"server":"local","tool":"list_items","arguments":{}}
```

示例中的工具名需替换为服务实际公开的名称。`mcp_resource` 管理 `list`、`read`、`subscribe` 和 `unsubscribe`。受支持的宿主可用 `mcp_forget` 让先前的工具 schema 从当前模型上下文中过期。`mcp_request` 用于兼容或诊断，直接发送 HTTP JSON-RPC。

[连接库](../rpi-mcp-core/README.zh-CN.md) · [配置搜索顺序](README.md#configuration-and-discovery)

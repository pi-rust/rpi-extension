# rpi-voice-input

Web 语音输入与提示词润色插件（rpi-web 专用）。

## 功能

- **桌面端长按空格键（300ms 阈值）**：按下超过 300ms 进入录音并完全阻止空格字符输入；松开即转文字并插入输入框光标处。短按（≤300ms）保持原生空格输入。
- **移动端 / 鼠标按键**：输入框工具栏提供麦克风按键，按住录音、松开转文字。按钮已处理移动端点按残留（`:hover` / `:active` / `:focus` / tap-highlight 清理）。
- **无录音时长硬上限**：录音持续到用户主动松开为止（不设置最大录音时长截断）；后端 STT / 润色请求也不设固定超时，并放宽了路由默认请求体大小限制，适配自托管长音频识别。
- **实时阶段计时**：开启麦克风、录音、语音识别（STT）与提示词润色阶段均在悬浮提示与对应按钮标签中按 0.1s 步进刷新计时。
- **润色（Polish）**：一键整理提示词，去除语气词、理顺逻辑，不改原意。
- **自定义接口**：STT 支持 OpenAI 兼容 `multipart /audio/transcriptions` 和千问百炼 DashScope 原生多模态 ASR 协议（`qwen-audio-3.1-asr-flash` 等最新模型，自动识别百炼地址并切换原生接口）；润色走 OpenAI 兼容 Chat Completions。支持自定义 Base URL / Model / API Key / 额外 Header；内置 Qwen（默认 `qwen-audio-3.1-asr-flash`）、OpenAI、DeepSeek 预设。

## 安装

```bash
rpi install rpi-voice-input --github pi-rust/rpi-extension --version 0.1.0-voice.1
```

安装后重启 `rpi --webserver`（或 `rpi --web`）。插件会在 `~/.rpi/agent/extensions/web-assets/rpi_voice_input/` 提供静态 UI 与安装标记，rpi-web 会自动发现并加载；未安装时 rpi-web 行为完全不变。

## 配置

Web 输入框旁边的 ⚙ 按钮可配置接口；也可编辑 `~/.rpi/agent/voice-input.json`：

```json
{
  "stt": {"baseUrl": "https://dashscope.aliyuncs.com/compatible-mode/v1", "model": "qwen-audio-3.1-asr-flash", "apiKey": "sk-..."},
  "polish": {"baseUrl": "https://dashscope.aliyuncs.com/compatible-mode/v1", "model": "qwen-plus", "apiKey": "sk-..."},
  "language": "zh"
}
```

环境变量：`RPI_VOICE_INPUT_STT_BASE_URL` / `_MODEL` / `_API_KEY`、`RPI_VOICE_INPUT_POLISH_BASE_URL` / `_MODEL` / `_API_KEY`、`RPI_VOICE_INPUT_LANGUAGE`。

## 本地构建 Web UI

`web-assets/rpi_voice_input/ui/` 是提交到仓库的构建产物（用于打包 sidecar 资源）。修改 `web/src/main.ts` 后：

```bash
# 在 packages/rpi-web/frontend 下 npm ci 后：
cd packages/rpi-voice-input/web
ln -sfn ../../rpi-web/frontend/node_modules node_modules
./node_modules/.bin/prettier --write src/main.ts
./node_modules/.bin/tsc --noEmit && ./node_modules/.bin/vite build
rm -f node_modules
```

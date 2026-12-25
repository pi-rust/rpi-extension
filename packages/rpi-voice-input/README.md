# rpi-voice-input

Web 语音输入与提示词润色插件（rpi-web 专用）。

## 功能

- **桌面端长按空格键**：按住 `Space` 录音，松开即转文字并插入输入框光标处（增量输入，可先录音、改动、再在光标处继续录音）。
- **移动端按键**：输入框工具栏提供麦克风按键，按住录音、松开转文字。
- **润色（Polish）**：一键整理提示词，去除语气词、理顺逻辑，不改原意。
- **自定义接口**：STT 支持 OpenAI 兼容 `multipart /audio/transcriptions` 和千问百炼 DashScope 原生多模态 ASR 协议（`qwen-audio-3.1-asr-flash` 等最新模型，自动识别百炼地址并切换原生接口）；润色走 OpenAI 兼容 Chat Completions。支持自定义 Base URL / Model / API Key / 额外 Header；内置 Qwen（默认 `qwen-audio-3.1-asr-flash`）、OpenAI、DeepSeek 预设。

## 安装

```bash
rpi install rpi-voice-input --path .   # 或 preview 包
```

安装后重启 `rpi --webserver`。插件在 `~/.rpi/agent/extensions/web-assets/rpi_voice_input/` 提供静态 UI，rpi-web 会自动发现并加载；未安装时 rpi-web 行为完全不变。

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

# 语音工具（voice-tool）

文本转语音（TTS）插件：edge-tts 在线引擎优先（微软神经语音，中文自然），
Windows SAPI 离线兜底。供模型自主调用（"读给我听"），也供核心 `speak` 命令
（消息旁朗读按钮 / 自动朗读开关）使用。

## 安装

1. 把整个 `voice-tool` 文件夹放进 QuickAI 的 `plugins/` 目录；
2. **运行一次 `setup.bat`**（需联网）：下载内嵌 Python 并安装 edge-tts，
   完成后文件夹自包含、可整体拷贝；
3. 重启 QuickAI（或设置页「重新扫描」）。

不运行 setup.bat 也能扫描到插件，但 edge-tts 不可用（只剩 SAPI 离线引擎）。

## 音频输出

合成结果写在插件 `out/` 目录（自清理，保留最近 50 份）；核心侧在朗读时
拷贝到 `<数据目录>/voice/`（同样保留最近 50 份），设置页可一键手动清空。

## 工具

- `tts_speak(text, voice?, rate?, engine?)` — 合成音频，返回文件路径；
- `tts_voices()` — 列出可用音色（edge 在线音色 + SAPI 本机音色）。

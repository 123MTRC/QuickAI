# 视频工具（video-tool）

让 agent "看"视频：ffmpeg 抽帧 → 帧图注入上下文 → vision 模型看图分析。
供模型自主调用（用户说"看看这个视频"时）。

## 安装

1. 把整个 `video-tool` 文件夹放进 QuickAI 的 `plugins/` 目录；
2. **运行一次 `setup.bat`**（需联网，下载约 80MB）：把 ffmpeg.exe / ffprobe.exe
   放进本文件夹；
3. 重启 QuickAI（或设置页「重新扫描」）；
4. **在 设置 → 服务配置 给 vision 槽配一个能看图的模型**——帧图经它分析。

不运行 setup.bat 也可扫描到插件，但抽帧会失败（ffmpeg 缺失）。

## 工具

- `video_info(path)` — 时长 / 分辨率 / 编码 / 音轨（ffprobe）；
- `video_frames(path, count?, start_sec?, end_sec?)` — 均匀抽帧（带 960px
  宽度上限与质量压缩），返回帧图路径与时间戳；帧图自动注入模型上下文。

## 音频转写

音轨提取与语音转写依赖语音插件的 STT 能力（v2 待立项），本插件 v1 不含。

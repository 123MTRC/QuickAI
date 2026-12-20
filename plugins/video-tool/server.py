#!/usr/bin/env python
# -*- coding: utf-8 -*-
"""
视频工具插件 —— 服务端（纯标准库；抽帧走外部 ffmpeg.exe）

对外暴露（遵循 QuickAI 插件契约）：
  GET  /v1/models            OpenAI 兼容桩，供核心 ensure_plugin_ready 探测就绪
  POST /tools/video_info     视频元信息（ffprobe）
  POST /tools/video_frames   均匀抽帧（ffmpeg），返回帧图路径与时间戳
  POST /tools/{其它}         返回"未知工具"

关键约束：
  * 帧 jpg 做了 960px 宽度上限 + q:v 3 压缩 -> 单帧几十~两百 KB，
    核心侧转 base64 注入不会撑爆请求
  * out/ 自清理保留最近 200 帧（抽帧比 TTS 高频）
  * ffmpeg/ffprobe 从插件根目录找（HERE/ffmpeg.exe），找不到再退回 PATH
"""

import argparse
import json
import os
import subprocess
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "out")

DEFAULT_COUNT = 6
MAX_COUNT = 12
MAX_FRAME_WIDTH = 960
KEEP_OUT_FILES = 200
FFMPEG_TIMEOUT = 120

FFMPEG = os.path.join(HERE, "ffmpeg.exe")
FFPROBE = os.path.join(HERE, "ffprobe.exe")
if not os.path.isfile(FFMPEG):
    FFMPEG = "ffmpeg"
if not os.path.isfile(FFPROBE):
    FFPROBE = "ffprobe"


def startup_cleanup():
    try:
        os.makedirs(OUT, exist_ok=True)
        files = [os.path.join(OUT, f) for f in os.listdir(OUT) if os.path.isfile(os.path.join(OUT, f))]
        files.sort(key=lambda f: os.path.getmtime(f), reverse=True)
        for f in files[KEEP_OUT_FILES:]:
            try:
                os.remove(f)
            except OSError:
                pass
    except OSError:
        pass


def run(cmd, timeout):
    try:
        r = subprocess.run(cmd, capture_output=True, timeout=timeout)
        return r.returncode, r.stdout, r.stderr.decode("utf-8", "replace")[-400:]
    except subprocess.TimeoutExpired:
        return -1, b"", "timeout"
    except FileNotFoundError as e:
        return -1, b"", str(e)


def do_video_info(args):
    src = str(args.get("path", "")).strip()
    if not src:
        return {"content": "读取失败：缺少 path 参数"}
    code, out, err = run([FFPROBE, "-v", "quiet", "-print_format", "json",
                          "-show_format", "-show_streams", src], 30)
    if code != 0:
        return {"content": "读取失败：%s" % (err or "ffprobe 不可用（确认 setup.bat 已运行）")}
    try:
        meta = json.loads(out)
        fmt = meta.get("format", {})
        streams = meta.get("streams", [])
        v = next((s for s in streams if s.get("codec_type") == "video"), {})
        a = next((s for s in streams if s.get("codec_type") == "audio"), {})
        info = {
            "duration_sec": float(fmt.get("duration", 0) or 0),
            "size_bytes": int(fmt.get("size", 0) or 0),
            "video_codec": v.get("codec_name", "?"),
            "width": v.get("width", 0),
            "height": v.get("height", 0),
            "has_audio": bool(a),
        }
        return {"content": json.dumps(info, ensure_ascii=False)}
    except Exception as e:  # noqa: BLE001
        return {"content": "读取失败：%s" % e}


def do_video_frames(args):
    src = str(args.get("path", "")).strip()
    if not src:
        return {"content": "抽帧失败：缺少 path 参数"}
    count = int(args.get("count", DEFAULT_COUNT) or DEFAULT_COUNT)
    count = max(1, min(count, MAX_COUNT))
    start = float(args.get("start_sec", 0) or 0)
    end = args.get("end_sec")
    end = float(end) if end not in (None, "") else None

    # 先拿时长（确定抽帧时间点）
    code, out, _ = run([FFPROBE, "-v", "quiet", "-print_format", "json",
                        "-show_format", src], 30)
    if code != 0:
        return {"content": "抽帧失败：无法读取视频信息（路径是否存在？URL 可达？）"}
    try:
        duration = float(json.loads(out).get("format", {}).get("duration", 0) or 0)
    except ValueError:
        duration = 0.0
    if duration <= 0:
        return {"content": "抽帧失败：无法确定视频时长。"}

    lo = max(0.0, start)
    hi = min(end if end is not None else duration, duration)
    if hi <= lo:
        return {"content": "抽帧失败：时间区间无效（start=%s end=%s，时长 %.1fs）" % (start, end, duration)}

    os.makedirs(OUT, exist_ok=True)
    frames = []
    base_ts = int(__import__("time").time() * 1000)
    step = (hi - lo) / count
    for i in range(count):
        ts = lo + step * (i + 0.5)  # 每个区间的中点，避免抽到转场黑帧
        out_jpg = os.path.join(OUT, "frame_%d_%02d.jpg" % (base_ts, i))
        code, _, err = run([
            FFMPEG, "-y", "-ss", "%.2f" % ts, "-i", src,
            "-frames:v", "1",
            "-vf", "scale='min(%d,iw)':-2" % MAX_FRAME_WIDTH,
            "-q:v", "3",
            out_jpg,
        ], FFMPEG_TIMEOUT)
        if code == 0 and os.path.isfile(out_jpg) and os.path.getsize(out_jpg) > 500:
            frames.append({"path": out_jpg, "t": round(ts, 2)})
    if not frames:
        return {"content": "抽帧失败：所有帧均未生成（ffmpeg 错误：%s）" % err[:200] if err else "未知"}

    return {
        "content": json.dumps(
            {
                "images": [{"path": f["path"], "t": f["t"]} for f in frames],
                "meta": {
                    "duration_sec": round(duration, 2),
                    "range": [lo, hi],
                    "count": len(frames),
                },
            },
            ensure_ascii=False,
        )
    }


TOOLS = {
    "video_info": do_video_info,
    "video_frames": do_video_frames,
}


class Handler(BaseHTTPRequestHandler):
    def log_message(self, fmt, *args):  # noqa: A003
        pass

    def _send(self, code, obj):
        payload = json.dumps(obj, ensure_ascii=False).encode("utf-8")
        self.send_response(code)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        try:
            self.wfile.write(payload)
        except Exception:  # noqa: BLE001
            pass

    def do_GET(self):
        if self.path.startswith("/v1/models"):
            self._send(200, {"object": "list", "data": []})
        else:
            self._send(404, {"error": "not found: %s" % self.path})

    def do_POST(self):
        name = self.path.rsplit("/", 1)[-1]
        if name not in TOOLS:
            self._send(200, {"content": "未知工具：%s。当前可用工具只有：%s。"
                              % (name, "、".join(sorted(TOOLS)))})
            return
        try:
            length = int(self.headers.get("Content-Length", "0") or "0")
            body = json.loads(self.rfile.read(length).decode("utf-8")) if length else {}
        except Exception:  # noqa: BLE001
            self._send(200, {"content": "请求体解析失败"})
            return
        args = body.get("arguments") or {}
        if not isinstance(args, dict):
            args = {}
        try:
            self._send(200, TOOLS[name](args))
        except Exception as e:  # noqa: BLE001
            self._send(200, {"content": "工具内部错误：%s" % e})


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, required=True)
    a = ap.parse_args()
    startup_cleanup()
    srv = ThreadingHTTPServer(("127.0.0.1", a.port), Handler)
    srv.serve_forever()


if __name__ == "__main__":
    main()

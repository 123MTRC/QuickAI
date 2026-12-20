#!/usr/bin/env python
# -*- coding: utf-8 -*-
"""
语音工具插件 —— 服务端（纯标准库；语音合成走外部引擎）

对外暴露（遵循 QuickAI 插件契约）：
  GET  /v1/models            OpenAI 兼容桩，供核心 ensure_plugin_ready 探测就绪
  POST /tools/tts_speak      文本 → 音频文件（edge-tts 在线优先 / SAPI 离线兜底）
  POST /tools/tts_voices     列出可用音色（edge 在线音色 + SAPI 本机音色）
  POST /tools/{其它}         返回"未知工具"

关键约束：
  * 核心 run_tool 超时默认 30s（可在设置页按工具调大）
    ->  edge 合成单次自控预算 120s；调用方超时建议设 60s 以上
  * 音频写到插件 out/ 目录（自包含，不依赖 QuickAI 数据目录）
    ->  核心侧负责拷贝/播放/清理（保留最近 50 份在 data_dir/voice）
  * 文本经参数传递（subprocess 列表，不经 shell）-> 无注入风险；
    SAPI 走 PowerShell EncodedCommand + 环境变量传文本 -> 任意字符安全

注意：核心拉起 sidecar 时 CWD = python_embeded/，本文件在插件根目录，
     所有路径以 __file__ 推导，不依赖 CWD。
"""

import argparse
import base64
import json
import os
import subprocess
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

# HF 下载镜像默认走 hf-mirror（中国网络友好）；设 HF_ENDPOINT 可覆盖
os.environ.setdefault("HF_ENDPOINT", "https://hf-mirror.com")

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "out")

DEFAULT_EDGE_VOICE = "zh-CN-YunxiNeural"
# 启动级默认音色/语速（--voice/--rate 由 plugin.json config_ui 经占位符注入）
LAUNCH_DEFAULTS = {"voice": DEFAULT_EDGE_VOICE, "rate": "+0%", "stt_model": "base"}
EDGE_TIMEOUT = 120      # edge-tts 在线合成预算（秒）
SAPI_TIMEOUT = 60       # SAPI 离线合成预算（秒）
KEEP_OUT_FILES = 50     # out/ 目录自清理：只保留最近 N 份
MAX_TEXT_CHARS = 5000


def startup_cleanup():
    """out/ 只保留最近 KEEP_OUT_FILES 份——插件侧自清理，防止无限增长。"""
    try:
        os.makedirs(OUT, exist_ok=True)
        files = [os.path.join(OUT, f) for f in os.listdir(OUT)]
        files = [f for f in files if os.path.isfile(f)]
        files.sort(key=lambda f: os.path.getmtime(f), reverse=True)
        for f in files[KEEP_OUT_FILES:]:
            try:
                os.remove(f)
            except OSError:
                pass
    except OSError:
        pass


def norm_rate(r):
    """语速归一（§19.1）：裸数字（10 / -20）→ +10% / -20%；
    已带符号与百分号的（+10%）原样返回；空/非法 → +0%。"""
    r = str(r or "").strip()
    if not r:
        return "+0%"
    if r.startswith(("+", "-")) and r.endswith("%"):
        return r
    try:
        n = float(r)
    except ValueError:
        return "+0%"
    sign = "+" if n >= 0 else ""
    body = ("%g" % n) if not n.is_integer() else str(int(n))
    return sign + body + "%"


def edge_speak(text, voice, rate, out_mp3):
    """edge-tts 在线合成。返回错误串（成功返回 None）。"""
    cmd = [
        sys.executable, "-m", "edge_tts",
        "--voice", voice or DEFAULT_EDGE_VOICE,
        "--text", text,
        "--write-media", out_mp3,
    ]
    if rate and norm_rate(rate) != "+0%":
        cmd += ["--rate", norm_rate(rate)]
    try:
        r = subprocess.run(cmd, capture_output=True, timeout=EDGE_TIMEOUT)
    except subprocess.TimeoutExpired:
        return "edge-tts 合成超时（%ds）" % EDGE_TIMEOUT
    except FileNotFoundError:
        return "edge-tts 未安装（setup.bat 第 5 步）"
    if r.returncode != 0 or not os.path.isfile(out_mp3) or os.path.getsize(out_mp3) < 100:
        err = r.stderr.decode("utf-8", "replace")[-300:]
        return "edge-tts 合成失败：%s" % (err or "输出为空")
    return None


def sapi_speak(text, out_wav):
    """Windows SAPI 离线合成（PowerShell + System.Speech）。
    文本经环境变量传入，脚本走 EncodedCommand——任意字符安全。"""
    script = (
        "Add-Type -AssemblyName System.Speech;"
        "$s = New-Object System.Speech.Synthesis.SpeechSynthesizer;"
        "$s.SetOutputToWaveFile('" + out_wav.replace("'", "''") + "');"
        "$s.Speak($env:TTS_TEXT);"
        "$s.Dispose()"
    )
    encoded = base64.b64encode(script.encode("utf-16-le")).decode("ascii")
    env = dict(os.environ)
    env["TTS_TEXT"] = text
    try:
        r = subprocess.run(
            ["powershell", "-NoProfile", "-EncodedCommand", encoded],
            capture_output=True, timeout=SAPI_TIMEOUT, env=env,
        )
    except subprocess.TimeoutExpired:
        return "SAPI 合成超时（%ds）" % SAPI_TIMEOUT
    except FileNotFoundError:
        return "powershell 不可用"
    if r.returncode != 0 or not os.path.isfile(out_wav) or os.path.getsize(out_wav) < 100:
        err = r.stderr.decode("utf-8", "replace")[-300:]
        return "SAPI 合成失败：%s" % (err or "输出为空")
    return None


def sapi_voices():
    script = (
        "Add-Type -AssemblyName System.Speech;"
        "$s = New-Object System.Speech.Synthesis.SpeechSynthesizer;"
        "$s.GetInstalledVoices() | ForEach-Object { $_.VoiceInfo.Name }"
    )
    encoded = base64.b64encode(script.encode("utf-16-le")).decode("ascii")
    try:
        r = subprocess.run(
            ["powershell", "-NoProfile", "-EncodedCommand", encoded],
            capture_output=True, timeout=30,
        )
        if r.returncode != 0:
            return []
        return [ln.strip() for ln in r.stdout.decode("utf-8", "replace").splitlines() if ln.strip()]
    except Exception:  # noqa: BLE001
        return []


def edge_voices():
    try:
        r = subprocess.run(
            [sys.executable, "-m", "edge_tts", "--list-voices"],
            capture_output=True, timeout=60,
        )
        if r.returncode != 0:
            return []
        out = []
        for ln in r.stdout.decode("utf-8", "replace").splitlines()[1:]:
            parts = ln.split()
            if parts and parts[0].startswith("zh-CN"):
                out.append(parts[0])
        return out
    except Exception:  # noqa: BLE001
        return []


def do_tts_speak(args):
    text = str(args.get("text", "")).strip()
    if not text:
        return {"content": "合成失败：缺少 text 参数"}
    if len(text) > MAX_TEXT_CHARS:
        return {"content": "合成失败：文本超过 %d 字，请分段朗读" % MAX_TEXT_CHARS}
    engine = str(args.get("engine", "auto") or "auto").lower()
    # 音色/语速：请求参数优先，缺省用启动配置（plugin.json config_ui 经 args 占位符注入）
    voice = str(args.get("voice", "") or "").strip() or LAUNCH_DEFAULTS["voice"]
    rate = str(args.get("rate", "") or "").strip() or LAUNCH_DEFAULTS["rate"]

    startup_cleanup()
    used = None
    err_edge = None

    if engine in ("auto", "edge"):
        mp3 = os.path.join(OUT, "tts_%d.mp3" % (int(__import__("time").time() * 1000)))
        err_edge = edge_speak(text, voice or DEFAULT_EDGE_VOICE, rate, mp3)
        if err_edge is None:
            used = ("edge", mp3)
        elif engine == "edge":
            return {"content": "合成失败：%s" % err_edge}

    if used is None and engine in ("auto", "sapi"):
        wav = os.path.join(OUT, "tts_%d.wav" % (int(__import__("time").time() * 1000)))
        err_sapi = sapi_speak(text, wav)
        if err_sapi is None:
            used = ("sapi", wav)
        else:
            detail = err_edge or err_sapi
            return {"content": "合成失败：%s" % (detail or "所有引擎均不可用")}

    if used is None:
        return {"content": "合成失败：未知引擎 %s" % engine}

    eng, path = used
    return {
        "content": json.dumps(
            {"path": path, "engine": eng},
            ensure_ascii=False,
        )
    }


def do_tts_voices(_args):
    return {
        "content": json.dumps(
            {"edge": edge_voices(), "sapi": sapi_voices()},
            ensure_ascii=False,
        )
    }


# ---------------- STT（faster-whisper 本地转写，语音插件设计 §八）----------------
# 模型懒加载（进程内单例）+ 启动预热线程：sidecar 起来就开始下载/加载模型，
# 用户录音时不再等首次下载。模型规格来自 config_ui 的 stt_model（启动参数注入）。
_STT_MODEL = None
_STT_LOCK = threading.Lock()


def get_stt_model():
    with _STT_LOCK:
        global _STT_MODEL
        if _STT_MODEL is None:
            from faster_whisper import WhisperModel
            _STT_MODEL = WhisperModel(
                LAUNCH_DEFAULTS["stt_model"], device="cpu", compute_type="int8"
            )
        return _STT_MODEL


def _stt_preload():
    try:
        get_stt_model()
        print("[voice-tool] STT 模型预热完成", flush=True)
    except Exception as e:  # noqa: BLE001 - 预热失败不致命，首次转写时再报
        print(f"[voice-tool] STT 模型预热失败：{e}", flush=True)


def do_stt_transcribe(args):
    audio_path = str(args.get("audio_path", "")).strip()
    if not audio_path or not os.path.isfile(audio_path):
        return {"content": json.dumps(
            {"error": "转写失败：音频文件不存在"}, ensure_ascii=False)}
    try:
        model = get_stt_model()
        segments, info = model.transcribe(audio_path, beam_size=5, vad_filter=True)
        text = "".join(seg.text for seg in segments).strip()
        return {"content": json.dumps(
            {"text": text, "language": info.language, "duration": round(info.duration, 1)},
            ensure_ascii=False,
        )}
    except Exception as e:  # noqa: BLE001
        return {"content": json.dumps(
            {"error": f"转写失败：{e}"}, ensure_ascii=False)}


TOOLS = {
    "tts_speak": do_tts_speak,
    "tts_voices": do_tts_voices,
    "stt_transcribe": do_stt_transcribe,
}


class Handler(BaseHTTPRequestHandler):
    def log_message(self, fmt, *args):  # noqa: A003 - 静默默认访问日志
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
        # 契约路径：核心 base_url 以 /v1 结尾，实际请求为 /v1/tools/{name}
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
        except Exception as e:  # noqa: BLE001 - 工具内部错误以文本回喂，不打断对话
            self._send(200, {"content": "工具内部错误：%s" % e})


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, required=True)
    ap.add_argument("--voice", default=LAUNCH_DEFAULTS["voice"])
    ap.add_argument("--rate", default=LAUNCH_DEFAULTS["rate"])
    ap.add_argument("--stt-model", default=LAUNCH_DEFAULTS["stt_model"])
    # parse_known_args：核心会把插件配置的每个键自动补成 --key value 传递
    #（plugin.rs 启动逻辑），sidecar 只认自己声明的键、忽略其余——
    # 新增 config_ui 字段不需要改这里（§19 修正二）
    a, _unknown = ap.parse_known_args()
    LAUNCH_DEFAULTS["voice"] = a.voice
    LAUNCH_DEFAULTS["rate"] = a.rate
    LAUNCH_DEFAULTS["stt_model"] = a.stt_model
    startup_cleanup()
    threading.Thread(target=_stt_preload, daemon=True).start()
    srv = ThreadingHTTPServer(("127.0.0.1", a.port), Handler)
    srv.serve_forever()


if __name__ == "__main__":
    main()

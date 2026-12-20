#!/usr/bin/env python
# -*- coding: utf-8 -*-
"""
联网工具插件 —— 服务端（纯标准库，不依赖任何第三方包）

对外暴露（遵循 QuickAI 插件契约）：
  GET  /v1/models            OpenAI 兼容桩，供核心 ensure_plugin_ready 探测就绪
  POST /tools/web_search     聚合搜索（走 SearXNG），返回 标题/URL/摘要
  POST /tools/web_fetch      直接抓取指定链接正文（截断后返回）
  POST /tools/{其它}         返回"未知工具"

关键约束：
  * 核心 run_tool 超时写死 30s  ->  本服务自控预算（默认总 25s、单篇 8s）
  * 结果必须先截断再返回        ->  避免撑爆模型上下文
  * 启动时即预热拉起 SearXNG    ->  否则冷启动会吃掉超时预算
  * 退出时终止 SearXNG 子进程   ->  避免孤儿进程残留

注意：核心拉起 sidecar 时 CWD = exe 所在目录（python_embeded/），
     但本文件位于插件根目录，故所有路径均以 __file__ 推导，不依赖 CWD。
"""

import argparse
import atexit
import gzip
import html
import http.cookiejar
import json
import os
import re
import socket
import subprocess
import sys
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.error import HTTPError, URLError
from urllib.parse import quote, urlparse
from urllib.request import HTTPCookieProcessor, Request, build_opener, urlopen

HERE = os.path.dirname(os.path.abspath(__file__))
# SearXNG 源码目录（含 searx/ 包）；启动它时必须把 CWD 指到这里，否则 import 不到 searx
SEARX_DIR = os.path.join(HERE, "searxng")


def env(name, default=""):
    return os.environ.get(name, default)


def env_int(name, default):
    try:
        return int(env(name, str(default)))
    except ValueError:
        return default


def env_float(name, default):
    try:
        return float(env(name, str(default)))
    except ValueError:
        return default


# ---------------- 配置 ----------------
# 外部 SearXNG：填了就用它，不拉起内嵌实例（适合用户已有 SearXNG）
EXTERNAL_SEARXNG = env("SEARXNG_URL", "").rstrip("/")
EMBEDDED_PORT = env_int("SEARXNG_PORT", 18080)
SETTINGS_PATH = env("SEARXNG_SETTINGS_PATH") or os.path.join(HERE, "searxng", "settings.yml")
USE_EMBEDDED = env("USE_EMBEDDED_SEARXNG", "1") not in ("0", "", "false", "False")

TOP_N = env_int("TOP_N", 5)                      # web_search 默认返回条数
MAX_CHARS = env_int("MAX_CHARS", 4000)           # web_fetch 单篇正文字数上限
TOTAL_BUDGET = env_float("TOTAL_BUDGET", 25.0)   # 单次工具调用总预算（秒）
FETCH_TIMEOUT = env_float("FETCH_TIMEOUT", 8.0)    # 单篇抓取超时（秒）
SEARCH_TIMEOUT = env_float("SEARCH_TIMEOUT", 20.0)  # 搜索超时（秒）；SearXNG 要并发跑多个引擎，比单篇抓取慢得多
MAX_URLS = env_int("MAX_URLS", 3)                # web_fetch 单次最多几个 URL
MAX_BYTES = env_int("MAX_BYTES", 3000000)        # 单篇最多读取字节

# 正文质量门槛。原则：抓不到就明确说抓不到，绝不把导航/UI 噪音当正文塞给模型
# —— 模型拿到"首页菜单/登录条"这类文本会据此编造内容，比直接失败更糟。
MIN_TEXT = env_int("MIN_TEXT", 100)                  # 少于此字数 -> 空正文
JS_SHELL_HTML = env_int("JS_SHELL_HTML", 200000)     # HTML 大于此字节
JS_SHELL_TEXT = env_int("JS_SHELL_TEXT", 1500)       # 而正文少于此字数 -> 判定为 JS 渲染壳

# HTTP 代理。SearXNG 是独立子进程，不会继承浏览器的代理插件、也不会自动读系统代理，
# 所以"浏览器能开 Google"和"它能开 Google"是两回事（典型现象：connection reset / 引擎超时）。
# 留空 = 直连。
PROXY = env("PROXY") or env("HTTPS_PROXY") or env("HTTP_PROXY")
PROXY_EXTRA_TIMEOUT = env_int("PROXY_EXTRA_TIMEOUT", 10)  # 走代理要多给的宽限时间

UA = (
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 "
    "(KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36"
)

# 尽量贴近真实浏览器的请求头。注意：这只能提升命中率，救不了真正的反爬
# （实测百度百科补全头仍 403，靠 TLS 指纹才过、但拿到的是"安全校验中"页）。
HEADERS = {
    "User-Agent": UA,
    "Accept": "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,*/*;q=0.8",
    "Accept-Language": "zh-CN,zh;q=0.9,en;q=0.8",
    "Accept-Encoding": "gzip, deflate",
    "Connection": "keep-alive",
    "Upgrade-Insecure-Requests": "1",
    "Sec-Fetch-Dest": "document",
    "Sec-Fetch-Mode": "navigate",
    "Sec-Fetch-Site": "none",
    "Sec-Fetch-User": "?1",
    "sec-ch-ua": '"Chromium";v="126", "Not(A:Brand";v="24", "Google Chrome";v="126"',
    "sec-ch-ua-mobile": "?0",
    "sec-ch-ua-platform": '"Windows"',
}

# 失败原因 -> 给模型的明确提示（含替代动作）。模型据此决定重试还是换路子。
FAIL_HINT = {
    "forbidden": "该站点拒绝了自动化请求（403，反爬 / 需 Cookie 或登录态）。本工具不绕过反爬，建议改用 web_search 找同样的信息。",
    "timeout": "抓取超时：该站在当前网络下过慢或不可达。若你本机靠代理访问它，请给插件配置同一个代理。",
    "unreachable": "无法连接该站点（DNS 失败或被重置）。若你本机靠代理访问它，请给插件配置同一个代理。",
    "redirect": "抓取失败：重定向异常（通常是缺 Cookie 导致来回跳转）。本工具不执行 JS、不维持登录态。",
    "empty": "抓到了页面但正文为空。",
    "js": "该页正文由 JavaScript 渲染，本工具不执行 JS，抓不到正文。建议改用 web_search，或让用户自己打开该页面。",
}

_searxng_proc = None

# 让 web_fetch 也走代理：ProxyHandler 在建 opener 时就读环境变量，必须先设再建。
if PROXY:
    os.environ.setdefault("HTTP_PROXY", PROXY)
    os.environ.setdefault("HTTPS_PROXY", PROXY)

# 带 Cookie 的 opener：不少站点（如飞书文档）缺 Cookie 会 302 来回跳，urllib 直接报
# "redirect error ... infinite loop"。加上 cookiejar 后能正常拿到页面。
_COOKIE_JAR = http.cookiejar.CookieJar()


def build_fetch_opener():
    """ProxyHandler 在建 opener 的瞬间就固化环境变量，所以换代理后必须重建。"""
    return build_opener(HTTPCookieProcessor(_COOKIE_JAR))


_OPENER = build_fetch_opener()


# ---------------- 工具函数 ----------------
def wait_port(port, host="127.0.0.1", timeout=60.0):
    """轮询 TCP 端口直到可连接（SearXNG 就绪探测）。"""
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            with socket.create_connection((host, port), timeout=1.0):
                return True
        except OSError:
            time.sleep(0.4)
    return False


def free_port(port):
    """释放占用指定 LISTENING 端口的进程（启动 SearXNG 前先清场）。

    主程序被强制杀掉（如 build_run.cmd 的 taskkill /f）时不会连带杀子进程，
    SearXNG 作为 web-tool 的孙子进程会变成孤儿继续占着端口；下一轮启动时新实例
    绑定失败，搜索直接报「SearXNG 不可用」，看起来就像「联网工具没启动」。
    这里在启动前把占用者（含其子树）清掉，与核心对插件端口的做法一致。
    """
    if os.name == "nt":
        import subprocess

        try:
            out = subprocess.run(
                ["netstat", "-ano", "-p", "TCP"],
                capture_output=True, text=True, timeout=10,
            ).stdout
        except Exception:  # noqa: BLE001
            return
        pids = set()
        for line in out.splitlines():
            cols = line.split()
            # TCP    127.0.0.1:18080   0.0.0.0:0   LISTENING   32228
            if len(cols) >= 5 and cols[0] == "TCP" and cols[3] == "LISTENING":
                addr = cols[1]
                if addr == "127.0.0.1:%d" % port or addr.endswith(":%d" % port):
                    try:
                        pids.add(int(cols[4]))
                    except ValueError:
                        pass
        for pid in pids:
            if pid == os.getpid():
                continue
            try:
                subprocess.run(
                    ["taskkill", "/PID", str(pid), "/F", "/T"],
                    capture_output=True, timeout=10,
                )
                print("[web-tool] 已释放端口 %d 的占用进程（PID=%d）" % (port, pid), flush=True)
            except Exception as e:  # noqa: BLE001
                print("[web-tool] 释放端口 %d 失败（PID=%d）：%s" % (port, pid, e), flush=True)
    else:
        # 非 Windows：尽力用 fuser 释放（无则忽略）
        try:
            subprocess.run(["fuser", "-k", "%d/tcp" % port], capture_output=True, timeout=10)
        except Exception:  # noqa: BLE001
            pass


def start_searxng():
    """预热拉起内嵌 SearXNG（python -m searx.webapp），返回 base_url 或 ''。"""
    global _searxng_proc
    if EXTERNAL_SEARXNG:
        print("[web-tool] 使用外部 SearXNG: %s" % EXTERNAL_SEARXNG, flush=True)
        return EXTERNAL_SEARXNG
    if not USE_EMBEDDED:
        print("[web-tool] 已禁用内嵌 SearXNG（USE_EMBEDDED_SEARXNG=0）", flush=True)
        return ""
    settings_path = runtime_settings_path()
    if not os.path.exists(settings_path):
        print("[web-tool] 未找到 settings.yml: %s（跳过 SearXNG）" % settings_path, flush=True)
        return ""

    # 端口可能被上轮被强杀残留的 SearXNG 孤儿进程占着：启动前先释放，否则新实例绑定失败。
    free_port(EMBEDDED_PORT)

    child_env = dict(os.environ)
    # 必须显式指给子进程，否则 SearXNG 读不到我们的 settings.yml、回落到内置默认配置，
    # 然后因 secret_key 仍是 'ultrasecretkey' 直接 sys.exit(1)。
    child_env["SEARXNG_SETTINGS_PATH"] = settings_path
    # SearXNG 的 SettingsValue 是「环境变量覆盖 settings.yml」（settings_defaults.py:96），
    # 且 server.port 的 env 名就是 SEARXNG_PORT —— 所以改端口只需传环境变量，不必改 settings.yml。
    # 用直接赋值而非 setdefault：父进程若碰巧也有 SEARXNG_PORT，会与本进程的 EMBEDDED_PORT 不一致。
    child_env["SEARXNG_PORT"] = str(EMBEDDED_PORT)
    # 双保险：libcurl 也会读这两个环境变量
    if PROXY:
        child_env.setdefault("HTTP_PROXY", PROXY)
        child_env.setdefault("HTTPS_PROXY", PROXY)
    # 端口被别的进程占着时，SearXNG 会绑定失败；而 wait_port 会连上那个"别人"
    # 误判为就绪（与核心对插件端口的做法不同：核心会先杀掉占用者，这里只能报出来）。
    if wait_port(EMBEDDED_PORT, timeout=0.5):
        print(
            "[web-tool] 警告：端口 %d 已被占用，SearXNG 将启动失败。"
            "请换一个端口（设置面板「内嵌 SearXNG 端口」或 --searxng-port）" % EMBEDDED_PORT,
            flush=True,
        )

    try:
        # 输出继承父进程 -> 直接进核心写的 sidecar.log，起不来时能看到真实原因
        _searxng_proc = subprocess.Popen(
            [sys.executable, "-u", "-m", "searx.webapp"],
            cwd=SEARX_DIR,
            env=child_env,
        )
    except Exception as e:  # noqa: BLE001
        print("[web-tool] 启动 SearXNG 失败: %s" % e, flush=True)
        return ""

    # 一边等端口，一边盯着进程：SearXNG 配置有误时会 sys.exit(1) 秒退，
    # 只等端口的话会白等满 60s 且看不出原因。
    deadline = time.monotonic() + 60.0
    while time.monotonic() < deadline:
        rc = _searxng_proc.poll()
        if rc is not None:
            print("[web-tool] SearXNG 进程提前退出（code=%s），原因见上面日志" % rc, flush=True)
            return ""
        if wait_port(EMBEDDED_PORT, timeout=1.0):
            base = "http://127.0.0.1:%d" % EMBEDDED_PORT
            print("[web-tool] SearXNG 已就绪: %s" % base, flush=True)
            return base
    print("[web-tool] SearXNG 端口 %s 在 60s 内未就绪" % EMBEDDED_PORT, flush=True)
    return ""


def runtime_settings_path():
    """SearXNG 的代理只能写进 settings.yml，而它是静态文件。

    这里按「静态配置 + 代理段」生成一份运行时配置给它用；没配代理就直接返回原文件。
    """
    if not PROXY:
        return SETTINGS_PATH
    try:
        with open(SETTINGS_PATH, "r", encoding="utf-8") as f:
            base = f.read()
    except OSError as e:
        print("[web-tool] 读 settings.yml 失败：%s" % e, flush=True)
        return SETTINGS_PATH
    if re.search(r"(?m)^outgoing:", base):
        # YAML 不允许重复键：静态配置里已有 outgoing 就不追加，避免覆盖掉用户自己的配置
        print("[web-tool] settings.yml 已含 outgoing:，跳过代理注入（请直接写在那里）", flush=True)
        return SETTINGS_PATH
    extra = (
        "\n# 由 server.py 运行时追加（来源 --proxy / PROXY 环境变量），不要手改本文件\n"
        "outgoing:\n"
        "  proxies:\n"
        "    all://:\n"
        "      - %s\n"
        "  extra_proxy_timeout: %d\n" % (PROXY, PROXY_EXTRA_TIMEOUT)
    )
    p = os.path.join(SEARX_DIR, ".settings.runtime.yml")
    try:
        with open(p, "w", encoding="utf-8") as f:
            f.write(base + extra)
    except OSError as e:
        print("[web-tool] 写运行时配置失败：%s" % e, flush=True)
        return SETTINGS_PATH
    print("[web-tool] 已为 SearXNG 注入代理：%s（额外超时 +%ds）" % (PROXY, PROXY_EXTRA_TIMEOUT), flush=True)
    return p


def warmup(base_url):
    """预热：SearXNG 首次搜索要建连/解析引擎，冷启动实测能到 20s。

    趁还没监听端口（核心给 90s 就绪预算）先跑一次把结果扔掉，
    否则这笔开销会落在第一次真实工具调用上，直接吃掉 30s 超时预算的一大半。
    """
    if env("WARMUP", "1").lower() in ("0", "", "false", "no"):
        return
    url = "%s/search?q=%s&format=json" % (base_url, quote("searxng"))
    t = time.monotonic()
    try:
        http_get(url, timeout=min(SEARCH_TIMEOUT, 25.0))
    except Exception as e:  # noqa: BLE001
        print("[web-tool] SearXNG 预热失败（忽略）：%s" % e, flush=True)
        return
    print("[web-tool] SearXNG 预热完成（%.1fs）" % (time.monotonic() - t), flush=True)


def stop_searxng():
    global _searxng_proc
    if _searxng_proc and _searxng_proc.poll() is None:
        try:
            _searxng_proc.terminate()
            _searxng_proc.wait(timeout=5)
        except Exception:  # noqa: BLE001
            try:
                _searxng_proc.kill()
            except Exception:  # noqa: BLE001
                pass
    _searxng_proc = None


atexit.register(stop_searxng)


class FetchError(Exception):
    """抓取失败，带一个可分类的 kind（用于给模型产出明确、可执行的提示）。"""

    def __init__(self, kind, detail):
        super().__init__(detail)
        self.kind = kind
        self.detail = detail

    def message(self, url):
        hint = FAIL_HINT.get(self.kind, "")
        return "抓取失败（%s）：%s\n%s" % (url, self.detail, hint)


def _decode(raw, headers):
    """按 Content-Encoding 解压，再按 header 或 HTML meta 推断字符集。"""
    enc = (headers.get("Content-Encoding") or "").lower()
    if enc == "gzip":
        try:
            raw = gzip.decompress(raw)
        except Exception:  # noqa: BLE001
            pass
    elif enc == "deflate":
        try:
            import zlib

            raw = zlib.decompress(raw, -zlib.MAX_WBITS)
        except Exception:  # noqa: BLE001
            pass
    cs = headers.get_content_charset()
    if not cs:
        # 很多站点 header 不带 charset，只写在 HTML 里；不推断就会整篇乱码
        m = re.search(rb'(?is)<meta[^>]+charset=["\']?\s*([\w-]+)', raw[:4096])
        cs = m.group(1).decode("ascii", "ignore") if m else "utf-8"
    return raw.decode(cs, errors="replace")


def http_get(url, timeout, max_bytes=MAX_BYTES):
    """GET 一个 URL，返回解码后的文本。失败抛 FetchError。"""
    try:
        with _OPENER.open(Request(url, headers=HEADERS), timeout=timeout) as r:
            return _decode(r.read(max_bytes), r.headers)
    except HTTPError as e:
        # 403/429 基本都是反爬；401/402 是付费墙
        kind = "forbidden" if e.code in (401, 402, 403, 429) else "unreachable"
        raise FetchError(kind, "HTTP %s %s" % (e.code, e.reason))
    except URLError as e:
        msg = str(e.reason)
        if "timed out" in msg or isinstance(e.reason, socket.timeout):
            raise FetchError("timeout", "连接或读取超时（%s）" % msg)
        raise FetchError("unreachable", msg)
    except socket.timeout:
        raise FetchError("timeout", "连接或读取超时")
    except Exception as e:  # noqa: BLE001
        # urllib 对来回跳转的 302 报 "redirect error ... infinite loop"
        if "infinite loop" in str(e) or "redirect" in str(e).lower():
            raise FetchError("redirect", str(e))
        raise FetchError("unreachable", str(e))


def html_to_text(doc):
    """极简正文抽取：去 script/style，优先取 article/main，再剥标签。"""
    doc = re.sub(r"(?is)<(script|style|noscript|svg|header|footer|nav)[^>]*>.*?</\1>", " ", doc)
    m = re.search(r"(?is)<(article|main)[^>]*>(.*?)</\1>", doc)
    if m:
        doc = m.group(2)
    text = re.sub(r"(?is)<br\s*/?>|</p>|</div>|</li>", "\n", doc)
    text = re.sub(r"(?s)<[^>]+>", " ", text)
    text = html.unescape(text)
    text = re.sub(r"[ \t\r\f\v]+", " ", text)
    text = re.sub(r"\n\s*\n+", "\n", text)
    return text.strip()


def clip(s, n):
    s = (s or "").strip()
    return s if len(s) <= n else s[:n] + " …(已截断)"


def _left(deadline):
    """距总预算截止还剩几秒（下限 1s，避免给 urlopen 传非正超时）。"""
    return max(1.0, deadline - time.monotonic())


# ---------------- 工具实现 ----------------
def tool_web_search(args, base_url, deadline):
    query = (args.get("query") or "").strip()
    if not query:
        return "搜索失败：缺少 query 参数"
    try:
        limit = int(args.get("limit") or TOP_N)
    except (TypeError, ValueError):
        limit = TOP_N
    limit = max(1, min(limit, 20))

    if not base_url:
        return (
            "搜索失败：SearXNG 不可用（未配置外部实例且内嵌实例未启动）。"
            "检查 sidecar.log，或设置 SEARXNG_URL 指向已有实例。"
        )

    url = "%s/search?q=%s&format=json&language=zh-CN" % (base_url, quote(query))
    try:
        # 不过总预算，也不超过搜索上限（SearXNG 并发跑多个引擎，8s 远远不够）
        body = http_get(url, timeout=min(SEARCH_TIMEOUT, _left(deadline)))
        data = json.loads(body)
    except (URLError, HTTPError, ValueError) as e:
        return "搜索失败：%s" % e

    results = data.get("results") or []
    if not results:
        return "未找到与「%s」相关的结果。" % query

    lines = ["搜索「%s」得到 %d 条结果：" % (query, min(len(results), limit))]
    for i, r in enumerate(results[:limit], 1):
        lines.append("[%d] %s" % (i, clip(r.get("title") or "(无标题)", 120)))
        lines.append("    %s" % (r.get("url") or ""))
        if r.get("content"):
            lines.append("    %s" % clip(r["content"], 300))
    return "\n".join(lines)


def _fetch_one(url, deadline):
    try:
        raw = http_get(url, timeout=min(FETCH_TIMEOUT, _left(deadline)))
    except FetchError as e:
        return url, e.message(url)
    except Exception as e:  # noqa: BLE001
        return url, FetchError("unreachable", str(e)).message(url)

    m = re.search(r"(?is)<title[^>]*>(.*?)</title>", raw)
    title = html.unescape(m.group(1)).strip() if m else ""
    text = html_to_text(raw)

    # 抓到了 HTML 不等于抓到了正文。这里做两道判定，宁可明确失败也不喂噪音：
    #   - 正文过短 -> 空正文
    #   - HTML 很大但正文极少 -> 典型的 JS 渲染壳（如飞书文档：1MB HTML 只抽出 1.3k UI 文本）
    if len(text) < MIN_TEXT:
        return url, FetchError("empty", "只抽到 %d 个字符（标题：%s）" % (len(text), title or "无")).message(url)
    if len(raw) > JS_SHELL_HTML and len(text) < JS_SHELL_TEXT:
        return url, FetchError(
            "js", "HTML 有 %d 字节但只抽出 %d 字符正文（标题：%s）" % (len(raw), len(text), title or "无")
        ).message(url)

    return url, "# %s\n%s" % (title or url, clip(text, MAX_CHARS))


def tool_web_fetch(args, base_url, deadline):
    urls = args.get("urls") or []
    if isinstance(urls, str):
        urls = [urls]
    urls = [u for u in urls if isinstance(u, str) and u.strip()][:MAX_URLS]
    if not urls:
        return "抓取失败：缺少 urls 参数（最多 %d 个）" % MAX_URLS

    out = []
    with ThreadPoolExecutor(max_workers=min(len(urls), MAX_URLS)) as ex:
        futs = [ex.submit(_fetch_one, u, deadline) for u in urls]
        for f in futs:
            try:
                url, text = f.result(timeout=max(1.0, deadline - time.monotonic()))
            except Exception as e:  # noqa: BLE001
                url, text = "?", "抓取超时或被中断：%s" % e
            out.append("%s\n%s" % (url, text))
    return "\n\n----\n\n".join(out)


TOOLS = {
    "web_search": tool_web_search,
    "web_fetch": tool_web_fetch,
}


# ---------------- HTTP 服务 ----------------
class Handler(BaseHTTPRequestHandler):
    server_version = "QuickAIWebTool/0.1"

    def log_message(self, fmt, *a):  # 日志走 stdout，核心会收进 sidecar.log
        try:
            sys.stdout.write("[web-tool] %s - %s\n" % (self.path, fmt % a))
            sys.stdout.flush()
        except Exception:  # noqa: BLE001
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
        path = urlparse(self.path).path.rstrip("/") or "/"
        # 就绪探测：核心 ensure_plugin_ready 会轮询插件端口
        if path in ("/", "/v1", "/v1/models", "/health", "/healthz"):
            self._send(200, {"object": "list", "data": []})
        else:
            self._send(404, {"error": "not found: %s" % path})

    def do_POST(self):
        path = urlparse(self.path).path.rstrip("/")
        length = int(self.headers.get("Content-Length") or 0)
        raw = self.rfile.read(length) if length else b""
        try:
            body = json.loads(raw.decode("utf-8") or "{}")
        except ValueError:
            self._send(400, {"content": "请求体不是合法 JSON"})
            return

        # 核心调用的是 {base_url}/tools/{name}，而 base_url 末尾带 /v1，
        # 所以真实路径是 /v1/tools/xxx —— 这里把 /v1 前缀剥掉，同时兼容 /tools/xxx。
        if path.startswith("/v1"):
            path = path[3:] or "/"

        if not path.startswith("/tools/"):
            self._send(404, {"content": "未知路径：%s" % path})
            return

        name = path[len("/tools/"):]
        fn = TOOLS.get(name)
        if fn is None:
            self._send(200, {"content": "未知工具：%s。当前可用工具只有：%s。"
                                        % (name, ", ".join(sorted(TOOLS)))})
            return

        args = body.get("arguments") or {}
        if not isinstance(args, dict):
            args = {}
        deadline = time.monotonic() + TOTAL_BUDGET
        try:
            text = fn(args, self.server.searxng_base, deadline)  # type: ignore[attr-get]
        except Exception as e:  # noqa: BLE001
            text = "工具 %s 执行失败：%s" % (name, e)
        self._send(200, {"content": text})


def main():
    global PROXY, _OPENER, EMBEDDED_PORT
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, required=True, help="核心注入的端口（必须监听它）")
    ap.add_argument("--proxy", default="", help="HTTP 代理，如 http://127.0.0.1:7890")
    # 字符串接收而非 type=int：设置面板里该字段可能被清空（传空串），int("") 会直接崩掉
    ap.add_argument("--searxng-port", default="", help="内嵌 SearXNG 的端口（默认 18080）")
    a = ap.parse_args()
    if a.searxng_port.strip():
        try:
            EMBEDDED_PORT = int(a.searxng_port.strip())
        except ValueError:
            print("[web-tool] --searxng-port 不是合法端口，沿用 %d" % EMBEDDED_PORT, flush=True)
    if a.proxy:
        PROXY = a.proxy
        os.environ["HTTP_PROXY"] = PROXY
        os.environ["HTTPS_PROXY"] = PROXY
        _OPENER = build_fetch_opener()  # 重建，否则 ProxyHandler 还是建 opener 时的旧值

    base = ""
    try:
        base = start_searxng()
        if base:
            warmup(base)
    except Exception as e:  # noqa: BLE001
        print("[web-tool] SearXNG 预热异常: %s" % e, flush=True)

    srv = ThreadingHTTPServer(("127.0.0.1", a.port), Handler)
    srv.searxng_base = base  # type: ignore[attr-defined]
    print("[web-tool] 服务已启动 127.0.0.1:%d（SearXNG=%s）" % (a.port, base or "不可用"), flush=True)
    try:
        srv.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        stop_searxng()


if __name__ == "__main__":
    main()

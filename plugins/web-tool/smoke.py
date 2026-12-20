#!/usr/bin/env python
# -*- coding: utf-8 -*-
"""
联网工具插件 - 冒烟测试（纯标准库）

用法（端口随便给，别跟核心用的 17834 冲突）：
    python_embeded\\python.exe server.py --port 17835
    python_embeded\\python.exe smoke.py --port 17835

依次验证：
  1. 就绪桩    GET  /v1/models
  2. 聚合搜索  POST /v1/tools/web_search
  3. 正文抓取  POST /v1/tools/web_fetch
  4. 未知工具  POST /v1/tools/not_exist  （应返回提示，而不是 500）
"""

import argparse
import json
import sys
from urllib.error import HTTPError, URLError
from urllib.request import Request, urlopen

TIMEOUT = 40.0


def post(base, name, arguments):
    url = "%s/v1/tools/%s" % (base, name)
    body = json.dumps({"arguments": arguments}, ensure_ascii=False).encode("utf-8")
    req = Request(url, data=body, headers={"Content-Type": "application/json"}, method="POST")
    with urlopen(req, timeout=TIMEOUT) as r:
        return json.loads(r.read().decode("utf-8")).get("content", "")


def get(base, path):
    with urlopen(base + path, timeout=TIMEOUT) as r:
        return r.read().decode("utf-8")


def show(title, text):
    print("=" * 60)
    print("## " + title)
    print(text if isinstance(text, str) else json.dumps(text, ensure_ascii=False))
    print()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, default=17835)
    ap.add_argument("--query", default="Python http.server")
    ap.add_argument("--url", default="https://example.com")
    a = ap.parse_args()
    base = "http://127.0.0.1:%d" % a.port

    try:
        show("1. 就绪桩 GET /v1/models", get(base, "/v1/models"))
    except (URLError, HTTPError) as e:
        print("就绪探测失败（服务没起来？）：%s" % e)
        return 1

    for title, name, args in (
        ("2. web_search", "web_search", {"query": a.query, "limit": 3}),
        ("3. web_fetch", "web_fetch", {"urls": [a.url]}),
        ("4. 未知工具", "not_exist", {}),
    ):
        try:
            show(title, post(base, name, args))
        except (URLError, HTTPError) as e:
            show(title, "请求失败：%s" % e)
    return 0


if __name__ == "__main__":
    sys.exit(main())

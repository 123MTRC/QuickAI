# 联网工具插件（web-tool）

给 QuickAI 的 Agent 增加**联网能力**：既能聚合搜索，也能直接访问指定链接。
核心（QuickAI）只提供接口，不含任何插件实现——本文件夹即为独立交付物，
**自包含、可整体复制到任意 Windows 电脑的 `plugins/` 目录，即开即用。**

> 能力边界：本插件**不做生成**（不含 LLM）。它只负责「搜 + 抓 + 返回材料」，
> 由对话槽的主模型组织答案。这样既不需要配置模型端点，也不会出现"工具里套模型"的配置冲突。

---

## 1. 两个工具

| 工具 | 作用 | 说明 |
|---|---|---|
| `web_search` | 聚合搜索（SearXNG） | 返回标题 / URL / 摘要。**只返回摘要，不含正文** |
| `web_fetch` | 直接抓取指定链接正文 | 用户给了网址时用；单次最多 3 个，正文会截断 |

为什么不叫"联网搜索"：它能直接访问链接，搜索只是其中一种入口。

---

## 2. 目录结构

```
web-tool/
  plugin.json            # 插件清单（工具契约 + sidecar 启动方式）
  server.py              # 服务端：纯标准库，提供 /v1（就绪）与 /tools/*
  smoke.py               # 冒烟测试：不需要核心，单独起服务就能验证三个端点
  setup.bat              # 一次性环境引导脚本（需联网，跑完即可整体搬迁）
  python_embeded/        # Windows embeddable Python（自带 python.exe + 依赖）
  searxng.settings.yml   # ★ 内嵌 SearXNG 配置的**唯一事实来源**（入库）
  searxng/settings.yml   # 运行期实际读取的配置，由 searxng.settings.yml 复制而来（不入库存）
  .env.example           # 可选配置说明
  README.md
```

---

## 3. 首次使用（只需一次，需联网）

双击运行 **`setup.bat`**，它会依次：

1. 下载 Windows embeddable Python（3.11.9）并解压到 `python_embeded/`
2. 写入 `python311._pth`（**相对路径**条目）——这是"可整体搬迁"的关键
3. 引导 pip
4. `pip install searxng`

> 为什么用 embeddable Python 而不是 venv：venv 会烘死绝对路径、换目录/换电脑即失效；
> embeddable Python 走相对路径，复制文件夹即可（ComfyUI 便携版同款做法）。

**之后整个文件夹即可随意搬迁**，新机器上无需再跑 setup、无需安装 Python。

---

## 4. 安装到 QuickAI

把整个 `web-tool` 文件夹复制到 **QuickAI 可执行文件同级的 `plugins/` 目录**：

```
quickai.exe
plugins/
  local-llm/
  web-tool/     <-- 放这里
```

然后到 QuickAI「设置 → 工具」点**重新扫描**即可看到两个新工具（也可单独开关）。

---

## 5. 关键实现约定（改动前必读）

- **端口必须真正传入**：`plugin.json` 里 `args` 用 `{port}` 占位符，核心会替换后传给进程。
  传不进去会导致 `ensure_plugin_ready` 轮询到 90s 超时。
- **工具路径带 `/v1` 前缀**：核心调用的是 `{base_url}/tools/{name}`，而 `base_url` 末尾自带 `/v1`，
  所以真实路径是 **`/v1/tools/xxx`**。`server.py` 会剥掉 `/v1` 再匹配，改动路由时别漏掉这一层
  （漏了的表现是三个工具全部 404）。
- **CWD 不是插件目录**：核心拉起 sidecar 时把工作目录设为 **exe 所在目录**（即 `python_embeded/`），
  所以入口脚本写成 `../server.py`。`server.py` 内部所有路径都用 `__file__` 推导，不依赖 CWD。
- **日志**：stdout/stderr 会被核心写进插件目录的 `sidecar.log`，"起了但没起来"先看它。
- **预热**：`server.py` 启动时就拉起 SearXNG，等端口就绪后再跑一次扔掉的搜索做预热
  （冷启动首次搜索实测可达 20s）。注意它在**监听端口之前**完成，吃的是核心 90s 就绪预算，
  不会占用工具调用的 30s。
- **超时**：核心 `run_tool` 超时写死 30s → 本服务自控预算（总 25s、搜索 20s、单篇 8s），超时即跳过该篇。
- **截断**：返回前按 `MAX_CHARS` 截断，避免撑爆模型上下文。
- **抓不到就说抓不到**：`web_fetch` 拿到 HTML 不等于拿到正文。会做两道判定——
  正文少于 `MIN_TEXT` 判为空正文；HTML 很大（`JS_SHELL_HTML`）而正文极少（`JS_SHELL_TEXT`）
  判为 JS 渲染壳。两种情况都返回**明确失败 + 替代建议**，而不是把导航条/UI 文本塞给模型
  （模型拿到这类文本会据此编造内容，比直接失败更糟）。
- **失败必须分类**：403 / 超时 / 重定向异常 / 空正文 / JS 渲染各有各的提示，
  并告诉模型下一步该做什么（通常是改用 `web_search`）。文案在 `server.py` 的 `FAIL_HINT`。
- **Cookie 是必需的**：用 `http.cookiejar` 建 opener。飞书文档这类站点缺 Cookie 会 302 来回跳，
  urllib 直接报 `redirect error ... infinite loop`。

### SearXNG `settings.yml` 的三个坑（已规避，改动时别踩回去）

| 坑 | 表现 | 规避方式 |
|---|---|---|
| 没写 `use_default_settings` | 本文件**整体替换**默认配置，`default_doi_resolver` 等顶层键缺失 → `/search` 直接 500 | 顶部声明 `use_default_settings`，本文件只做增量覆盖 |
| 多个引擎 `shortcut` 都缺省 | 缺省值同为 `-`，触发 `ambiguous shortcut` → SearXNG 直接 `sys.exit(1)`，进程秒退、端口永远起不来 | 走默认配置的 shortcut（`keep_only` 即可），不要重复声明 |
| `search.formats` 只开 `html` | `format=json` 被拒 → **403** | 显式写 `formats: [html, json]` |
| 单引擎超时不设 | duckduckgo/google 默认各等 20s，一个不可达就拖垮整次搜索 | 每个引擎显式 `timeout: 6.0` |

> 排查技巧：SearXNG 子进程的输出**继承**父进程，会一并进 `sidecar.log`；
> "进程提前退出（code=1）"时在日志里往上翻，能直接看到 SearXNG 的真实报错。

---

## 6. 可选配置

见 `.env.example`（按环境变量口径设置即可）。常用的几项：

- `SEARXNG_URL`：指向你**已有**的 SearXNG 实例（填了就不再拉起内嵌实例）
- `MAX_CHARS` / `TOTAL_BUDGET`：控制返回体积与耗时预算
- **`PROXY`：见下一节，直连不通时必填**

> 上面两项在**插件设置面板**里都有对应输入框（HTTP 代理 / 内嵌 SearXNG 端口），
> 填了由核心透传，比设环境变量更方便。面板改动会让插件自动重启。
>
> 注意别混：面板里的「端口」（`plugin.json` 的 `port`，默认 17834）是**插件对外服务**的端口，
> 由核心拉起并探测；「内嵌 SearXNG 端口」（默认 18080）是 SearXNG 自己的，两者是两回事。

### 代理：为什么浏览器能开 Google，插件却不行

SearXNG 是**独立子进程**，它：

- 不继承浏览器的代理插件（SwitchyOmega 这类完全无效）
- 不自动读 Windows 系统代理 / PAC（Python 不会去读 IE 代理设置）
- 没有你的登录 Cookie

所以"浏览器能访问"和"它能访问"是两回事。直连被阻断时的典型症状在 `sidecar.log` 里：

```
searx.network.google: ConnectionError: the server has disconnected, retrying
searx.engines.google: engine timeout
```

`"the server has disconnected"` = TCP 连上后被重置，非常典型的无代理直连特征。
（对照：360search 这类国内直连可达的引擎正常出结果。）

**怎么填**：在插件设置面板的「HTTP 代理」里填，或设 `PROXY` 环境变量。
常见值 `http://127.0.0.1:7890`（Clash 默认）。查自己端口：Windows 设置 → 网络和 Internet → 代理，
或看 Clash / v2ray 客户端的"端口"设置。

填了之后两处都会生效：`web_fetch`（urllib）和 SearXNG（`outgoing.proxies`，
由 `server.py` 按「静态 settings.yml + 代理段」生成一份 `.settings.runtime.yml`）。

---

## 7. 排查

| 现象 | 检查 |
|---|---|
| 工具一直"执行中"直到超时 | 看插件目录 `sidecar.log`；多半是 SearXNG 没起来或端口没传进去 |
| 三个工具全部 **404** | 请求路径实为 `/v1/tools/xxx`；确认 `server.py` 的 `/v1` 剥离还在 |
| 日志里 "SearXNG 进程提前退出（code=1）" | settings.yml 配置错（shortcut 冲突 / 缺 `use_default_settings`），往上翻日志看 SearXNG 报错 |
| `web_search` **500** | settings.yml 缺 `use_default_settings`，默认配置被整体替换（见 §5 表） |
| `web_search` **403** | `search.formats` 没开 `json` |
| `web_search` 超时 / 很慢 | 某个引擎不可达且在干等；确认每个引擎都写了 `timeout: 6.0` |
| `web_search` 返回"SearXNG 不可用" | settings.yml 路径不对、或 `pip install searxng` 没成功 |
| 搜索无结果 | 引擎被禁用/被墙；确认 `searxng/settings.yml` 里 baidu/360/ddg/google 是 `disabled: false` |
| 浏览器能开 Google，插件却 `engine timeout` / `the server has disconnected` | **直连被阻断，需要代理**；见 §6「代理」一节填 `PROXY` |
| `web_fetch` 报「JS 渲染，抓不到正文」 | 正常行为，不是 bug。飞书/语雀这类页面正文由 JS 注入，改用 `web_search` |
| `web_fetch` 报「拒绝了自动化请求（403）」 | 硬反爬（百度百科实测如此）。本工具不绕过反爬，改用 `web_search` |
| `web_fetch` 报「超时 / 无法连接」 | 该站当前网络不可达（TensorArt 实测 40s 仍超时）。若你靠代理访问它，填 `PROXY` |
| app 强杀后 SearXNG 残留 | 用 `Get-NetTCPConnection -State Listen` 查 18080 占用并结束之 |
| 日志出现「端口已被占用，SearXNG 将启动失败」 | 换机器后 18080 被别的程序占了 → 在设置面板改「内嵌 SearXNG 端口」（重启插件生效） |
| SearXNG 秒退、日志写 `secret_key is not changed` | 说明 settings.yml **没被加载**（回落到内置默认配置）。检查 `SEARXNG_SETTINGS_PATH` 是否传给了子进程 |

### 不依赖核心的自测

```bat
python_embeded\python.exe server.py --port 17835
python_embeded\python.exe smoke.py  --port 17835
```

`smoke.py` 会依次打就绪桩、`web_search`、`web_fetch`、未知工具四个端点，输出直接可读。

---

## 8. 已知限制

- **仅 Windows**（范围锁定，不做跨平台）
- 不执行 JS，重度渲染页可能抽不全（纯标准库抓取）
- 反爬 / Cloudflare 站点可能抓不到（失败即跳过，返回明确提示）
- 需要联网；国内网络可能需代理
- **答案质量取决于对话槽所用模型**：本地小模型仍可能"一条路走到黑"。
  建议配合"来源必回传 + 要求 `[n]` 引用"来兜底。

---

## 9. 设计依据

- 实测参考：`ref/Vane-工具记录与问题排查.md`（SearXNG 引擎取舍、"speed 模式只有标题"等结论）
- 实现参考：`ref/Perplexica`（`searxng.ts` / `scraper.ts` / 提示词的引用约束思路）
- 方案评估：`docs/联网工具插件方案评估.md`

---

## 10. 环境来源与恢复（重装系统 / 换电脑时看这一节）

本插件的运行时（`python_embeded/` + `searxng/`，合计约 9386 个文件 / 181 MB）
**不进 Git 仓库**（见仓库根 `.gitignore`），因为里面的内容**全部可从官方重新获取**。
需要时跑一次 `setup.bat` 即可完整重建，**不需要手工记任何下载链接**。

### 三个来源都是官方位置

| 组件 | 来源 | 备注 |
|---|---|---|
| Windows embeddable Python **3.11.9** x64 | `https://www.python.org/ftp/python/3.11.9/python-3.11.9-embed-amd64.zip` | 版本写在 `setup.bat` 的 `PYVER` |
| pip 引导脚本 | `https://bootstrap.pypa.io/get-pip.py` | PyPA 官方 |
| SearXNG | PyPI：`pip install searxng` | 官方包；**不含**我们需要的 `settings.yml`（见下） |

### 唯一需要备份的东西：`searxng.settings.yml`

`server.py` 读的是 `<插件目录>\searxng\settings.yml`，而**pip 包不会提供这个文件**。
仓库里那份（`searxng\settings.yml`）又因整个 `searxng/` 被忽略而不入库——
于是这份调过的配置一度是"丢了就得重新踩四个坑"的东西。

现在改成：**`searxng.settings.yml`（本目录根，入库）是唯一事实来源**，
`setup.bat` 最后一步会把它复制到 `searxng\settings.yml`。

所以要备份/迁移的只有这两个字节级的小文件：

```
plugin.json / server.py / smoke.py / setup.bat / README.md / .env.example
searxng.settings.yml     ← 四个坑的规避配置，务必保留
```

### 完整恢复步骤

```bat
cd plugins\web-tool
setup.bat
```

跑完即可（需联网）。若之后发现 `searxng\settings.yml` 是默认的，
手动补一次：`copy /y searxng.settings.yml searxng\settings.yml`。

> 提示：QuickAI 的「创建备份」**不含** `plugins/`（体积大），
> 但本目录里入库的那几个文件在 Git 仓库里，克隆仓库即可取回。

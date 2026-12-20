# Agent 开发文档

Agent = **模型自主调用工具（function calling）**，与「Skill（用户用 /命令 显式触发）」是两种触发方式，共享「能力目录」概念。

**核心原则（与插件机制一致）**：核心只负责「工具声明透传 + 调用路由」，**不含任何具体工具实现**。工具全部由插件 sidecar 提供，删掉插件目录即消失，主程序不留一行工具代码。

> 注意：`DEVELOPMENT.md` 的 8 路线图里「Agent | 中 | 工具注册表 + function calling」**已过期**——function calling 主循环与工具路由均已实现，且已有 web-search 实例在跑。本文按当前代码实况记录。

---

## 1. 已实现的组成

| 位置 | 职责 |
|---|---|
| provider.rs :: ToolCall | 一次工具调用：id / name / arguments（从流式响应重组） |
| provider.rs :: stream_chat_with_tools | 透传 tools + tool_choice=auto，流式读取并重组出工具调用列表 |
| plugin.rs :: ToolDef | 工具声明：name / description / parameters（JSON Schema） |
| plugin.rs :: PluginManifest.tools | 插件清单里的工具列表 |
| plugin.rs :: collect_tools | 收集**已启用**插件的工具，产出 OpenAI tools 数组 + 工具名到 provider_id 的路由表 |
| lib.rs :: run_conversation | Agent 主循环（轮数上限 `agent.max_rounds`，默认 6，**可配**）：请求 → 回写 tool_calls → 执行工具 → 回写 role:tool → 再请求 |
| lib.rs :: run_tool | 把某次调用路由到插件 sidecar：POST {base_url}/tools/{name}，取返回 content |
| tools.rs :: builtin_tools | **内置工具**（不依赖插件，随核心发布）：`get_datetime` / `calculator` / `search_conversations` / `read_conversation` / `read_conversation_steps` / `generate_image` / `generate_video` / `create_plan` / `update_todo` / `read_skill` / `spawn_session` / `check_session` / `message_to_session` / `scratch_write` / `scratch_list` / `scratch_clear` / `think` / `run_command` / `kb_save` / `kb_search` / `kb_delete` / `remember` / `list_memories` / `forget`，另有文件类（`read_file` / `read_clipboard` / `glob` / `search_content` / `write_file` / `edit_file`，见 `file_io.rs`） |
| tools.rs :: upload_image | **系统级内部工具，模型不可见**：按需把本地图上传图床换公网 URL（见 `DEVELOPMENT.md` §12.7） |
| ~~`scripts/install-web-search.ps1`~~ | **已删除**：web-search 插件废弃，安装脚本随之移除 |

**实例插件**：**web-tool（联网工具）** —— 目录 `plugins/web-tool/`，端口 **17834**，
声明 `web_search` / `web_fetch`，`provides: []`（纯工具插件，不占能力槽）；
内嵌 SearXNG（**18080**）作聚合搜索后端，整个文件夹自包含、可整体复制到任意 Windows 机器。
**已落地并跑通**，实现细节与踩坑见 `docs/联网工具插件方案评估.md` §十一。

> 旧实例 `web-search`（端口 17833，只有 `web_search`）**已废弃**，不要拿它当参考。
>
> 名称是**「联网工具」**不是「联网搜索」——它还能直接访问指定链接，搜索只是入口之一。
> 「联网暂不做」的旧结论已作废：当年"效果不佳"的主因是**本地 7B 模型能力不足**，
> 而非搜索链路不行。搜索链路实测可靠，效果取决于**对话槽所用模型**（换云端强模型会显著不同）。

---

## 1.1 当前启用状态

> 以下按**当前代码实况**记录。旧版曾写"主循环恒开、没有全局开关、release 空转"——
> 现已引入 `AgentConfig` 总开关与**内置工具**，那些结论均已失效。

| 问题 | 结论 |
|---|---|
| Agent 是否默认启用 | 由 **`agent.enabled`（总开关）** 决定，设置页可配。`send_message`（含"重新生成"）固定走 `run_conversation`；总开关关闭时 `tools` 为空 → 请求体**不加** `tools`/`tool_choice`，行为等同普通对话 |
| 是否真的会带工具 | `tools = 插件工具 ∪ 内置工具`，再剔除 `disabled_tools`。**即使一个工具插件都没装，内置工具仍在** |
| 插件默认是否启用 | 是。`PluginManifest.enabled` 带 `#[serde(default = "default_true")]`，plugin.json 不写也默认 true |
| **实际状态** | **非空转**：内置工具（`get_datetime` / `calculator` / `search_conversations` / `generate_image` / `generate_video`）不依赖任何插件，始终可用；插件工具在其启用且 `tools[]` 非空时叠加 |
| 工具型插件是否需占能力槽 | **不需要**。`collect_tools` 只看清单的 `tools[]`，与 `provides`/能力槽无关。装上插件目录即生效，用户完全无感 |
| 如何关闭 | 三种粒度：① 设置页关 **`agent.enabled` 总开关**；② 设置页取消某个插件的「启用」（写回 `enabled:false`）；③ 在 `disabled_tools` 里单独停用某个工具（内置与插件通用） |

---

## 1.2 与三种模式的关系（关键）

只有**对话模式**走 Agent 主循环；绘图 / 视频**模式**是手动链路，不经过 Agent：

| 模式 | 后端命令 | 是否经过 run_conversation | 是否带 tools |
|---|---|---|---|
| 对话 | `send_message` | ✅ 是 | `agent.enabled` 开时带（插件工具 ∪ 内置工具） |
| 绘图 | `generate_image` | ❌ 否（直接 `provider::generate_image`） | 无 |
| 视频 | `generate_video` | ❌ 否（直接 `provider::generate_video`） | 无 |

- `mode` 只是前端状态，作用仅为决定**点发送时调用哪个命令**；三条链路互斥，**互不冲突**。
- 因此在绘图/视频模式下，模型不会"先查再画/先算再生成"，就是拿 prompt + 参数 + 参考图直接请求生成接口。

> ⚠️ **别把两件事混为一谈**（这是最容易误解的点）：
> 上表说的是**绘图/视频模式本身没有 Agent**。但**对话模式下**，模型可以自主调用内置工具
> `generate_image` / `generate_video` 来生成图片和视频——此时"Agent 生图/生视频"是真实存在的。
>
> 两条路径**最终汇入同一实现**：
> - 手动：`generate_image` / `generate_video` 命令 → `do_generate_image` / `do_generate_video`
> - Agent：内置工具 `generate_image` / `generate_video` → 同样是 `do_generate_*`
>
> 因此"手动生成"与"Agent 自主生成"共用同一套能力槽、图床解析与事件推送，行为一致
> （这也是为什么过程记录里两者形态完全相同）。
>
> **生效模式**：Agent 调哪个工具，就按那个工具所属的模式取参数——
> 调 `generate_video` → 视频模式参数，调 `generate_image` → 绘图模式参数，**与当前处于对话模式无关**
> （详见 `DEVELOPMENT.md` §12.1「取值看生效模式」）。
- 交叉点：一个插件可同时有 `provides`（当模型服务，绘图/视频/对话都能选它）和 `tools`（只在对话模式生效），二者独立不打架。三条路径共用的只有 `ensure_plugin_ready`（服务就绪，非 Agent）。

---

## 1.3 tool_choice 语义：不是"优先调用工具"

请求体里 `tool_choice` 取自 **`agent.tool_choice`（设置页可配，默认 `"auto"`）** —— 默认下**决定权在模型**：

- 模型判断**不需要** → 直接输出文本 → `calls` 为空 → 第一轮即返回，与普通对话一样；
- 模型判断**需要** → 输出 `tool_calls` → 执行工具 → 结果回喂 → 下一轮再决定，最多 `agent.max_rounds` 轮（默认 6），最终一定以文本答复收尾。

三种取值：
- `"auto"`（默认）= 模型自决；
- `"required"` = 强制必须先调工具（这才是"优先调用"）；
- `"none"` = 明确不给工具。

> 旧版曾硬编码 `"auto"` 且不可配，现已做成配置项（见 `DEVELOPMENT.md` §5 的 `agent.tool_choice`）。

> 这正是 web-search 效果不稳的根因之一：调不调取决于模型能力 + `description` 引导质量（写宽了滥用、写窄了该调不调）。

---

## 2. 数据流（一次带工具的对话）

```
send_message
  └─ 组装 messages（system_prompt + 历史 + 附件图片）
     └─ run_conversation
        ├─ agent.enabled ? (collect_tools(启用插件) ∪ builtin_tool_specs()) − disabled_tools
        │    → tools[] + route{name → provider_id}   【总开关关 → 空】
        └─ for _ in 0..max_rounds  （轮数上限，agent.max_rounds 可配，默认 6）
           ├─ stream_chat_with_tools(...)  → (text, calls)   【流式 emit chat://chunk】
           ├─ calls 为空  → return text（最终答复）
           ├─ push { role:assistant, content, tool_calls:[{id,type,function}] }
           ├─ 对每个 call：
           │    route 查 provider_id → ensure_plugin_ready（懒启动 sidecar）
           │    → run_tool → POST /tools/{name} → 取 content
           │    → push { role:tool, tool_call_id, content }
           └─ 进入下一轮
```

关键点：
- tool 结果必须**配对 tool_call_id** 回写（OpenAI 要求），run_conversation 已按此处理。
- 工具型插件无需能力槽；run_tool 取模型时会遍历 chat/vision/image/video/embedding 槽找该 provider_id，取不到就用空串（不影响启动）。
- 插件未就绪时，ensure_plugin_ready 会懒拉起 sidecar 并轮询端口，超时 90s（见 DEVELOPMENT.md 7.10）。

---

## 3. 工具契约（插件侧必须实现）

sidecar 需暴露 **OpenAI 兼容地址** `http://127.0.0.1:{port}/v1`，并实现：

```
POST /v1/tools/{name}          ← 注意有 /v1 前缀
请求体:  { "arguments": <模型给的参数对象> }
响应体:  { "content": "<字符串结果>" }
```

> ⚠️ **真实路径是 `/v1/tools/{name}`**，不是 `/tools/{name}`：`run_tool` 拼的是
> `{base_url}/tools/{name}`，而 `base_url` 末尾自带 `/v1`。
> 服务端若只匹配 `/tools/`，表现是**所有工具调用都 404**（web-tool 踩过，见评估文档 §11.2）。

- 核心只取响应里的 **content 字段的字符串**；缺失或非字符串 → 「（工具无返回）」，JSON 解析失败 → 「（工具返回无法解析）」。
- plugin.json 里用 tools[] 声明（name / description / parameters JSON Schema）；parameters 缺省视为空对象。
- provides 可以是空数组——纯工具插件不提供模型能力。
- config_ui[] 可自声明设置面板字段，主程序通用渲染，保存写回 plugin.json 并重启 sidecar。
- **port 必须真正传给 sidecar**（args 里用 {port} 占位符），否则 ensure_plugin_ready 会轮询到超时。

---

## 4. 与 Skill / 插件 / 知识库的关系

| | 触发方 | 所在层 | 现状 |
|---|---|---|---|
| Agent 工具 | 模型自主（function calling） | 后端 run_conversation 路由 | 已实现；工具 = 插件工具 ∪ **内置工具**（`generate_image` / `generate_video` / `search_conversations` / `calculator` / `get_datetime`）。实例插件 = **web-tool（联网工具，已落地）**；旧的 web-search 已废弃 |
| Skill（/命令） | 用户显式输入 /xxx | 前端 src/lib/commands.ts :: COMMANDS 注册表 | 只有静态注册表，作用等于切 mode，无 handler |
| 插件 | — | 能力与工具的载体（sidecar） | 已实现 |
| 知识库 | — | 依赖 embedding 槽 + sqlite-vec | 未实现（embedding 槽仍为空） |

- Skill 在代码注释里的定位是「未来 Skill 系统的统一入口，新增技能只需往 COMMANDS 追加项（带 handler 扩展点）」。
- **二者已单向打通（P3，2026-10-24）**：Agent 开启且技能库非空时，技能清单
  （trigger + 说明）注入 system，模型可**自主采用**技能——采用前必须先调
  `read_skill` 读全文（渐进式披露，方案 §九）。用户 `/trigger` 的显式触发仍在：
  小技能全量注入（现状不变），大技能（>1500 字符或带参考文件）改发
  「先 read_skill」指令。完整双向收敛（同一能力目录）仍留给 P2 流程型技能。
- 知识库若做成工具（如 knowledge_search），可直接挂进现有 tools 体系，无需改主循环。

---

## 5. 缺口与待办（按优先级）

> 说明：①②③⑤⑥⑪ **已完成**（阶段 0 / 前期落地），保留条目仅为留痕。**2026-10-24：④⑫ 也已完成**（收尾总结轮 + 并行安全批，方案见 `Agent框架升级方案_对标libr-agent.md` §五）。**仍为待办：⑦⑧⑨⑩**。

1. ✅ **已解决** —— 前端对工具过程可见：已新增 `chat://tool` 事件（start / done / error，含工具名、参数、结果摘要、耗时），前端 `onTool` 接收并渲染，工具执行期间不再空白。
   > **后续已合并**：`chat://tool` 与手动链路的 `gen://step` 已统一为一条 `step://event`，
   > 用 `source`（`agent` / `manual`）区分来源，前端只订阅一个事件。见 `DEVELOPMENT.md` §4.4。
2. ✅ **已解决** —— 工具过程落盘：随 Turn 体块模型落地，工具步骤作为第 2 层 `process.steps` 持久化（`appendStep`），重载后可复盘（见 `DEVELOPMENT.md` §13）。
3. ✅ **已解决（部分）** —— 轮数上限不再硬编码：改为 `agent.max_rounds`（默认 6，设置页可配）。**但"达到上限无提示"的边界缺陷仍在**，见第 12 条。
4. ~~**串行执行**~~ ✅ **已解决（2026-10-24）**：同批 tool_calls 先做「并行安全」整批判定（插件工具未配审批 + 内置纯读白名单），安全则 `join_all` 按调用顺序保序并发，否则整批回退串行。审批 / 去重 / 参数修复门 / 熔断 / 截断仍在收集阶段串行处理。见 `Agent框架升级方案_对标libr-agent.md` §5.2。
5. ✅ **已解决** —— 请求体不再字符串拼接：`run_tool` 先 `serde_json::from_str(arguments).unwrap_or(Json::Null)` 解析成 Value，再用 `.json(&json!({"arguments": args}))` 序列化；非法 JSON 退化成 `null`，请求体始终合法。
6. ✅ **已解决** —— 已加显式超时：`run_tool` 用 `Client::builder().timeout(30s)`，超时/失败以「工具请求失败：…」回喂模型，不会永久等待。
7. **无重试 / 无降级**：工具失败只把错误字符串回喂模型，不重试。
8. ~~**无权限与审批**~~ ✅ **已解决（2026-10-13）**：逐工具可勾「调用前征求确认」；
   执行前发 `tool://approve` 等待前端弹窗，**不回话 / 超时 120s 一律按拒绝**。
   详见 `DEVELOPMENT.md` §15.2。默认关闭，需用户自行勾选。
9. ~~**工具结果无截断**~~ ✅ **已解决（2026-10-13）**：`truncate_tool_result` 在回填前截断，
   **保留头尾并明示**被截多少；逐工具可配上限，默认 12000 字符，0 = 不限。
   详见 `DEVELOPMENT.md` §15.1。
10. **主程序侧调用日志面板**：工具过程本身已由 Turn 的 `process` 层承担（展示 + 落库），且 `config::log_line` 会写 `quickai.log`；**独立的调试日志面板仍未做**。
11. ✅ **已解决** —— `tool_choice` 已可配：`agent.tool_choice`（`auto` / `required` / `none`），设置页可选（见 §1.3）。
12. ~~**轮数上限的边界缺陷**~~ ✅ **已解决（2026-10-24）**：跑满 `max_rounds` 且末轮仍是 tool_calls 时，不再直接返回（通常为空的）`last_text`，而是补一轮**收尾总结**——追加一条「已达上限、不再执行工具、请总结进展」的 user 消息，用 `chat_once`（不带 tools）再请求一次；失败或返回空则合成明确提示。**任何路径都有文字收尾**。见 `Agent框架升级方案_对标libr-agent.md` §5.1。
    - 历史备注（真机现象留档）：web-tool 实测一次多轮搜索耗时 51s（4 次搜索 + 冷启动）。
      修复前「长时间等待后空白」的两种成因（真在算 / 跑满上限）无法区分；修复后跑满上限必出总结或兜底文案。

---

## 6. 已知坑（复用 DEVELOPMENT.md）

- 7.9 Tauri 同步命令会卡死 UI → 工具循环必须全程异步（当前已是 async）。
- 7.10 sidecar 的端口/参数契约：port 必须真正传给 sidecar，否则启动 90s 超时。
- 7.12 窗口操作必须在 capabilities 里授权。
- 新增：工具 sidecar 是本机 HTTP，注意端口冲突（local-llm 用 17832、**web-tool 用 17834**、其内嵌 SearXNG 用 18080）；已废弃的 web-search 曾用 17833。

---

## 7. 新增一个工具插件的步骤

1. 写 sidecar：暴露 OpenAI 兼容地址，并实现 `POST /tools/{name}`（返回含 content 字段）。
2. 写 plugin.json：id / name / provides（可空）/ runtime（command、port、args）/ tools[] / config_ui[]。
3. 放到 exe 同级目录 `plugins/<id>/`（debug 与 release 各自一份）。
4. 启动时扫描即注册；只有 `enabled: true` 的插件才会被 collect_tools 收集。
5. 设置页插件面板按 config_ui 渲染，保存写回 plugin.json 并自动重启 sidecar。

---

## 8.1 实施方案：工具插件模块 + 分阶段落地

### 为什么要先做「工具」设置模块

现状两个问题：
1. **插件寄生在「服务配置」里**（`plugin:xxx` 当特殊 provider 显示，管模型/启停），没有独立模块；
2. **「工具」这一层完全没有 UI**：`PluginStatus` 不含 `tools` 字段，前端看不到任何插件声明了什么工具；开关粒度也只有「插件 enabled 就整包工具都上」，没有单工具开关。

因此新增「工具」模块，与「服务配置」「公网图床」并列，**只管工具这一层**——服务配置管「这个插件作为服务怎么用」，工具模块管「它提供哪些工具、要不要用」，两层不重复。

### 模块分区（设置页）

1. **Agent 总控**（✅ 已实现，见阶段 0）：启用工具调用（`agent.enabled` **总开关**）／`tool_choice`（`agent.tool_choice`：`auto`/`required`/`none`）／最大轮数（`agent.max_rounds`，默认 6）
2. **内置工具**：核心自带，无需安装；列表含工具名 / 说明 / 启用开关
3. **插件工具**：按插件分组，含工具名 / 说明 / 参数 schema（可折叠）/ 来源插件 / 插件运行状态 / **单个工具开关**；提供「重新扫描」（复用 `rescanPlugins`）
   - 新增方式 = 把插件目录放到 exe 同级 `plugins/` 后扫描，**不是在 UI 里新建**（工具实现是 sidecar exe，UI 造不出来）
4. **（可选）工具试运行**：手填参数手动调一次看返回，用于排查「模型没调」还是「工具坏了」

### 两类工具的分工

| | 内置工具 | 插件工具 |
|---|---|---|
| 适合 | 确定性、无外部依赖：时间日期、计算器、会话检索、生图/生视频编排 | 需独立进程或外部依赖：浏览器、OCR、外部 API、本地模型推理 |
| 实现 | Rust 直接写，注册进内置工具表 | sidecar exe + `plugin.json` 的 `tools[]` |
| 调用 | `run_tool` 直接调内部函数 | `POST http://127.0.0.1:{port}/v1/tools/{name}` |
| 成本 | 低（无端口/进程） | 高（一个 sidecar 一个端口，且 port 必须传对） |

二者**对模型完全等价**（都是 `tools` 数组里的一项，模型分不清也不需要分清）。
原则：通用小工具内置；重依赖、需隔离、要独立升级的走插件。

### 需先定的两条规则

1. **同名冲突**：内置与插件撞名 → **内置优先**并在界面提示（或给内置名加保留前缀，禁止插件占用）。
2. **默认开关**：内置工具默认开；插件工具随插件 enabled 默认开，但可单独关。

### 阶段规划

| 阶段 | 内容 |
|---|---|
| **阶段 0** ✅ 已实现 | ① 设置新增「工具」模块（Agent 总开关 + 工具列表 + 单工具开关）② 对话里工具调用可见（`chat://tool` 事件）③ `run_tool` 参数改 serde 构造 + 加超时（30s） |
| **阶段 1** ✅ 已实现 | 内置工具注册表 + 三个内置工具（`get_datetime` / `calculator` / `search_conversations`）。<br>**后续已扩充**：新增 `read_conversation` / `read_conversation_steps`（历史对话的两条按需通道，与检索合称"三条独立通道"），另有 `upload_image`（系统内部调用，对模型不可见）。历史工具统一受「允许检索历史对话」开关控制（默认关闭）。详见 `docs/上下文记忆调研与Agent记忆方案.md` |
| **阶段 2** 🚧 进行中 | 能力编排（把 `generate_image`/`generate_video` 包成工具）、本地文件 / 知识库检索。**已上线：生图 + 生视频工具**；本地文件检索、知识库待做 |
| ~~阶段 3~~ ✅ 已实现 | 危险工具的审批与权限（2026-10-13）：`tool://approve` + 前端弹窗 + 超时默认拒绝，逐工具可勾。见 `DEVELOPMENT.md` §15.2 |

> 阶段 0 的意义：把 Agent 从「黑盒恒开」变成「看得见、控得住、可逐项开关」。之后再加内置工具就很稳——能立刻看到有没有被调、参数对不对、返回是什么。

### 阶段 1：已上线的内置工具

实现在 `src-tauri/src/tools.rs`，注册进 `builtin_tools()`，对模型而言与插件工具完全等价。

| 工具 | 作用 | 参数 | 备注 |
|---|---|---|---|
| `get_datetime` | 当前本地日期时间（含星期、UTC 偏移） | 无 | 用 `chrono::Local`，解决模型不知道"今天几号"的根本问题 |
| `calculator` | 数学表达式求值 | `expression`（必填） | 自写递归下降解析器，支持 `+ - * / % ^ ( )`；**字符白名单校验**，不引入外部依赖、不做系统调用 |
| `search_conversations` | 在历史对话里按关键词检索 | `query`（必填）、`limit`（默认 5，上限 20） | 完全本地，读 `state.conversations`；只检索 user/assistant 文本消息，返回命中处前后各约 40 字的片段 |

选型原则：**确定性高、返回干净、模型容易判断该不该调**。联网搜索当年效果不稳，根因正是"模型不知道该不该调 + 结果噪音灌回上下文"，所以内置工具刻意避开这类。

> 新增内置工具的步骤：在 `builtin_tools()` 里加一项声明（name/description/parameters），并在 `run_builtin` 的 `match` 里加一个分支即可——不需要 sidecar、不需要端口。需要读会话等状态时，从 `BuiltinCtx` 取（避免工具反向依赖整个 AppState）。
>
> **还要在 `router.rs` 登记**（进某个意图的 `tools` 或 `ALWAYS_TOOLS`）——
> 意图路由命中时工具集会被裁剪，没登记的工具**不会下发**，模型根本不知道它存在
> （2026-10-24 计划工具踩过：模型把计划写成纯文本。防回归测试在 `router.rs::tests`）。
>
> 不需要暴露给模型的**系统级内部工具**（如 `upload_image`），除上述步骤外还要在 `builtin_tool_specs()` 里过滤掉，
> 否则模型会尝试调用它并填出无法使用的假参数。

#### 子会话委派（P2a，2026-10-24）

对标 libr-agent 的 `agent__spawnSession`，v1 为**同步**语义（方案 §十）：

- `spawn_session(task, title?)`：把自包含子任务委派给隔离子会话，跑完整 agent
  循环后把最终文本作为工具结果返回；同批多个 spawn 经并行批天然并发（divide-conquer）。
- 子会话是**真实会话**（`Conversation.parent_id` / `depth` 谱系字段，随 body 落库），
  静默执行（quiet：非流式、不发前端事件，过程步骤由后端攒齐落库），
  侧边栏收进「子任务」折叠区，可打开检视完整过程。
- 三道闸：深度上限 2、并发信号量 3（`AppState.spawn_permits`）、同签名熔断（既有）。
- 取消为全局共享：点停止父子一起停；`cancel` 标志**仅顶层会话重置**（嵌套修复）。
- 子会话工具集不含 `generate_image` / `generate_video`（media 事件无会话 id 会串台）。
- 异步轮询（`check_session`）与续话（`message_to_session`）为 P2b。

#### 计划工具组（P1，2026-10-24）

对标 libr-agent planning 服务的「计划即工具状态」，收敛为**两个工具 + 一次系统注入**
（方案与取舍见 `Agent框架升级方案_对标libr-agent.md` §八）：

| 工具 | 作用 |
|---|---|
| `create_plan` | 创建/整体替换会话计划（goal + todos[]，todos 编号从 1 起，上限 20 条） |
| `update_todo` | 按 id 更新一条待办的 status（pending/in_progress/done/cancelled）或文字 |

- 计划是**会话级**状态（`Conversation.plan`，随 body 落库），跨轮次存活；
- 每轮 `run_conversation` 入口把 `Plan::to_prompt_block()` 注入 system——工具调用记录
  不会回流给模型，注入是它「记得计划」的唯一通道；不设 `get_plan`（读侧由注入承担）；
- 前端经 `plan://update` 事件实时刷新消息列表顶部的计划卡。

### 候选内置工具（记录备查，**暂不实现**）

以下为评估过的候选方向。结论：**当前需求不强，先只记录，等有明确需求再做**。
（判断依据仍是选型原则：确定性高、返回干净、模型容易判断该不该调。）

**A. 纯读进程内数据，零依赖零风险（价值中等，需求出现时优先做这几个）**

| 工具 | 作用 | 备注 |
|---|---|---|
| `list_conversations` | 列出会话 id / 标题 / 更新时间 / 轮数 / 末条摘要 | 现状模型只能按关键词搜（`search_conversations`），无法"浏览"，常找不到目标会话 |
| `get_conversation` | 按 id 取某会话最近 N 轮文本 | 支撑跨会话"接着上次聊" |
| `get_turn_detail` | 取某一轮的提示词 / 参数快照 / 过程摘要 / 产出类型 | 数据已现成（`TurnUser.params` 存有手动入参快照） |
| `list_capabilities` | 当前各能力槽是否配置、用的哪个模型 | 让模型如实回答能力问题，避免瞎猜或误称没有能力 |

**B. 可选（体验优化）**

- `set_conversation_title`：给会话命名。当前标题是前端取前 20 字（`ChatView`），只有图时显示"图片"，质量较差。
- `get_recent_media`：取最近 N 次生成的**元信息**（提示词 / 类型 / 时间 / 地址），**不含字节**，避免撑爆上下文。

**C. 需先落地审批与权限（阶段 3 之前不做）**

- `read_clipboard`：读剪贴板文本——契合"随时唤起助手"，但需 capabilities 授权 + 隐私提示。
- `read_text_file`：经文件对话框读文本——需授权 + 用户确认。

**D. 明确不适合内置**

| 方向 | 原因 |
|---|---|
| 联网（搜索 / 访问链接） | **应做插件，不做内置**：核心只提供接口，不含任何插件内容；插件需为自包含文件夹（可随意换电脑、即开即用）。详见 `docs/联网工具插件方案评估.md` |
| OCR / 浏览器 / 外部 API / 本地模型推理 | 需独立进程或外部依赖 → 应做插件 |
| 文件写入 / 命令执行 | 危险操作，必须等阶段 3 审批机制 |
| 知识库检索 | 前置未就绪（embedding 槽为空 + 需先迁 SQLite） |
| 图片编辑 / 视频剪辑 | 需外部依赖 → 插件 |

**新增时的注意事项**
1. 每个工具都进 `tools` 数组占上下文；`description` 质量直接决定模型调不调。建议内置工具总数控制在 10 个以内。
2. 已有**单工具开关**（`disabled_tools` + 设置页内置工具区），不用的可直接关，无需改代码。
3. 新增需同步四处：`tools.rs` 注册 → `run_builtin` 分发 → 前端设置页工具列表 → 本文的工具清单。

### 模型幻觉调用不存在的工具（常见现象，易被误认为"旧工具没删干净"）

- **现象**：模型（尤其本地小模型）会发出**它根本没被提供**的工具名，最常见的就是 `web_search`（训练语料里出现频率极高的函数名）。表现为界面上出现 `web_search` 步骤。
- **辨别**：`route`（插件路由）里没有、且 `tools::has_builtin()` 为 false → 判为未知工具。
- **处理**（`lib.rs::run_conversation`）：**不执行、不显示"执行中"**，直接回喂
  「未知工具：X。当前可用工具只有：…。请改用这些名字，或直接回答用户的问题。」，
  并在界面上以**删除线弱化**显示、标注「已忽略」。
- **结论**：这不是 web-search 的残留。release 的 `plugins/` 只有 `local-llm`（其 `tools` 为空数组），
  代码中也不存在该工具；它"看起来还在"纯粹是模型自己编了这个名字。
- 若某个模型频繁幻觉：可在系统提示词里明确"只能使用给定的工具"，或临时关闭「工具」模块的总开关。

### 阶段 2：能力编排（已上线：生图 + 生视频工具）

把核心已有能力包成内置工具，让模型在**对话模式**里也能自主生图/生视频（此前只能在对应模式手动触发）。

| 工具 | 参数 | 说明 |
|---|---|---|
| `generate_image` | `prompt`（必填）、`size`（可选，默认 1024x1024） | 走**与绘图模式完全相同**的链路 |
| `generate_video` | `prompt`（必填）、`size`/`seconds`（可选）、`images`/`first_frame`/`last_frame`（可选参考图与首尾帧） | 走**与视频模式完全相同**的链路（含异步轮询） |

关键实现：
- 抽出 `lib.rs::do_generate_image()` / `lib.rs::do_generate_video()`，对应命令与内置工具**共用同一条路径**——同一套能力槽、同一套图床解析、同一套异步轮询，保证"手动生"与"模型自主生"行为一致（不再有第二条代码路径）。
- 生图产出通过新事件 **`chat://media`** 推给前端：展示进对话并落库。生视频产出通过既有 **`video://result`** 事件推给前端（与手动生视频同一展示通道），并回给模型文本确认（`视频已生成：<地址>`，明确"不要再重复生成"）。
- 回给模型的仍是文本，符合 function calling 的 tool 结果约定。

> 待做：本地文件检索、知识库（依赖 embedding）。

#### 踩坑：生图结果没有 `url` 字段（曾导致模型反复重生成）

- `provider::generate_image` 返回的是 **`MediaResult { kind, value }`**（`kind` 为 `url` / `b64`），**没有 `url` 字段**。
- 早先按 `v["url"]` 取值恒为空 → 回给模型"服务没有返回图片地址" → 模型怀疑失败 -> **又生成了两张**，而图其实早已通过 `chat://media` 展示出来了。
- 修正：按 `kind`/`value` 取值，并在回给模型的文本里**明确写"已展示给用户、不要再重复生成本图"**。
- 另加一道保险（`lib.rs::run_conversation`）：同一次对话里**相同 prompt 只生成一次**，重复调用直接返回"刚才已生成过"并跳过（步骤条显示「重复调用已跳过」）。

> 教训：**工具返回给模型的文本必须能证伪"我成功了吗"**。只回一个地址不够，要显式说明结果已呈现，否则模型会重试。

#### 踩坑：Agent 图生视频/生图时图片传不进去、图床从未触发上传

- 用户在对话里**附了图**并要求"用这张图生成视频/图片"，但模型只"看见"内联的多模态图片，**手里没有可填的 URL**。它填 `first_frame`/`images` 时给的是**语法合法但根本无法下载的 http URL**（编造的地址）。
- 这导致两个连锁问题：
  1. `resolve_reference_images` 见到 `http(s)` 串就**原样放行、不进图床** → 所以图床站点里永远查不到 Agent 上传的记录；
  2. 那个编造的 URL 直传给 agnes → `400 Bad Request`，报错参数正是 `first_frame`（"图片 URL 无法下载/不支持的媒体格式"）。
- 生图侧同理：原本 `generate_image` 工具的 schema 只声明 `prompt`/`size`，**没有 `images` 参数**，且描述写着"生成的是新图，不是编辑已有图片"——模型既不传图、也被描述劝退，自然不会拿附件去生图。
- 手动模式不踩：手动时附件由前端直接以 data URL 传进命令，`images`/`first_frame` 本来就是合法 data URL，自然会走图床上传。
- 修正（`lib.rs::run_conversation` + `tools.rs`）：
  - 给 `run_conversation` 加 `user_images` 参数（`send_message` 传 `atts`、`regenerate_chat` 传 `user_atts`）；在路由到 `generate_*` 前**以用户附件为准整体覆盖** `images`/`first_frame`/`last_frame`，**丢弃模型编造的 URL**（不再用 `valid()` 之类的"看起来像 URL 就放行"判断，因为那正是坑）。
  - `generate_image` 工具补上 `images` 参数，并把描述改成"可基于本轮附带的参考图做变体/改造"，让模型愿意用它接附件。
- 结论：Agent 路径下，**用户附件是唯一可靠的图片来源**，必须靠后端注入，绝不能依赖模型自己填地址。

---

## 8. 记录（本会话核对确认的事实）

- 路线图 8 的「Agent」一项已过期：function calling 主循环 + 工具路由 + 工具型插件（web-search）均已落地，不是待开发项。
- 路线图 8 的「会话列表 / 多会话」也已实现（list_conversations / create_conversation / update_conversation + 侧边栏），同样过期。
- 仍未实现的是：**知识库**（依赖 embedding 槽 + sqlite-vec）与 **Skill 的 handler 扩展点**。
- ~~store 用的是 JSON 文件（conversations.json），不是需求文档里写的 SQLite~~ —— **✅ 已迁移到 SQLite**（`<data_dir>/conversations.db`）。知识库向量表仍未建（需先有 embedding 消费者）。

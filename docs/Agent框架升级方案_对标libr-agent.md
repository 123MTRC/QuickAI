# Agent 框架升级方案（对标 libr-agent）

> 2026-10-24 立项。目标：把 QuickAI 的 Agent 从「一次对话内的工具调用链」升级为
> 「能规划、能委派子任务、能长时间跑任务的 Agent 运行环境」，参考项目为
> **libr-agent**（LibrAgent v0.9.27，Tauri 2 + React + Rust，MIT，本地 `E:\AI\Ref\libr-agent`）。
>
> 本文是总方案：为什么升级、学什么不学什么、分几步、每步改哪里。
> **P0 已随本文一并实施**（见 §五），P1-P5 按本文推进，动工前在本文补充该阶段的详细设计。

---

## 一、背景：libr-agent 好在哪里

libr-agent 自我定位「本地 agent 运行环境：选你的模型、一键装工具、选一种协作模式」。
对 QuickAI 有参考价值的是它的五层机制设计与三道护栏，全部核对过源码（行号以 v0.9.27 为准）：

| 层 | libr-agent 的做法 | 关键位置（libr-agent 侧） |
|---|---|---|
| Agent 循环 | **事件驱动递归**而非 for 循环：Rust 发 `llm:completion-request` 事件 → 前端调 LLM → 回传 → 处理工具 → 递归继续。无调用栈累积，天然支持暂停/恢复/取消 | `src-tauri/src/agent/workflow/`、`src/context/llm/useLLMListener.ts` |
| 规划（plan/act） | **计划即工具状态**：不是两阶段 planner，而是 planning 内建服务提供 `createGoal/updateGoal/addTodo/reflect` 工具，agent 用工具维护 todo，UI 通过事件实时渲染 | `src-tauri/src/mcp/builtin/planning/` |
| 多 agent 协作 | **编排即技能**：pipeline / hub-spoke / divide-conquer / consensus-delegation 四种协作模式全是 `SKILL.md` 提示词资产，零代码框架；机制层只给三个原语工具 `agent__spawnSession / messageToSession / checkSession` + 会话谱系（parent_id / 深度 / 扇出限制，只许操作自己的后代） | `src-tauri/bundled_skills/`、`src-tauri/src/mcp/builtin/agent/` |
| 技能系统 | **渐进式披露**：常驻上下文的只有技能 name/description 的 XML 清单；模型用前必须先读 SKILL.md 全文。极低常驻 token 成本支撑无限技能库 | `src-tauri/src/mcp/builtin/skills/`、`agent/references/skill.rs` |
| 上下文工程 | system prompt 拆 stable/volatile 两段（稳定段带指纹缓存，利于 provider 前缀缓存）；**resume-fit 压缩**——压缩后把原始尾部消息重放一遍估算不超预算才算合格，分割点避开未闭合的 tool_calls 链 | `agent/llm/prompt.rs`、`agent/llm/completion/compaction/` |

三道护栏（长任务稳定性的工程沉淀）：

1. **熔断三档**：同签名（工具名+参数+结果）连续重复 → 先在工具结果里追加警告引导模型转向 →
   超阈值返回**带修复指引的合成 tool error**（自然恢复，让模型自己换路）→ 再超才硬断为 UI 交互。
2. **两段式并发闸门**：Active/Suspended 两级信号量，「等待子会话时先换挂起槽、再释放活跃槽」，
   数学上防死「父等子、子无槽」的死锁（多 agent 必备）。
3. **结算门与持久化 pending 队列**：终局消息先落库再广播 Idle；忙碌时新消息进持久队列（带序号、
   崩溃后不丢、失败可回插）。

另有两处值得记录但不急于学的：**「Rust 编排 + 前端执行 LLM」的双后端拓扑**（见 §二的取舍），
和**每会话 MCP 代理 + `server__tool` 命名路由**（QuickAI 没接入 MCP，但其「声明式注册表作为
唯一真源 + 编译期不变量测试防拼写漂移」的思路，在 P2 扩工具时会借用）。

---

## 二、借鉴原则：学机制，不搬拓扑

**不学：双后端 LLM 执行。** libr-agent 让 LLM API 调用跑在前端 TS，是为了
① API key 不出前端 Settings；② 直接复用各厂商 JS SDK。QuickAI 的 provider 层全在 Rust
（`provider.rs` 手写 reqwest），「一切服务 = base_url + api_key + model 三元组」的抽象已经
在 Rust 侧成立且经过实战；照搬等于把 provider 层重写一遍搬到前端，对单人桌面应用没有收益，
反而丢掉 `run_conversation` 里全部循环内防御的位置优势。**控制面与执行面都留在 Rust。**

**学：** 上表五层机制 + 三道护栏，按 QuickAI 的既有抽象（ToolSpec / 能力槽 / Turn 三层 /
Skill 目录）翻译落地，而不是引入新的平行概念。具体对应关系见 §四各阶段。

---

## 三、QuickAI 现状与差距

**已具备、不用重做**（对标后确认，这些在细节上不输 libr-agent）：

- 完整 function calling 循环 + 流式 + 1 秒粒度取消（`agent.rs::run_conversation`）
- 实战级防御：参数分档修复、同签名熔断（3 警告 / 5 强停）、危险工具审批、结果截断、
  幻觉工具名回喂、附件覆盖假 URL、同 prompt 生图去重
- 插件 sidecar 宿主 + 内置/插件统一 `ToolSpec` + 逐工具运行参数（超时/重试/审批/截断）
- 意图路由三阶段（规则粗筛 → LLM 辅助 → 软路由提示）
- 记忆阶段 0-2（按需回忆三通道 + 会话内压缩）；存储分层（SQLite + 分文件）

**差距（按严重度，前两项是质变级）**：

1. **无任务编排层**：没有 plan/todo 数据结构、没有子代理、没有后台任务；且跑满 `max_rounds`
   会静默返回空白（`agent.md` 待办⑫，真机已观测）。
2. **单循环无并行**：工具逐个 await；`AppState.cancel` 全局假设「同一时刻只有一轮在跑」。
3. **Skill 与工具两套目录未打通**：Skill 一期是纯提示词（正文整体拼进一条 user 消息，
   token 成本随体积线性涨）；三期「流程型技能（可调工具）」未做——恰是 libr-agent
   「编排即技能」的等价物。
4. **上下文工程不完整**：压缩只按轮数不按 token 预算；无 resume-fit 校验；无稳定前缀意识
   （每轮 system hint 追加方式对 provider 前缀缓存不友好）。
5. **embedding 空悬**：槽位存在但 `provider.rs` 无 `generate_embedding`，记忆阶段 3 /
   知识库被卡（已在《待办清单》单列，本方案不重复展开，归入 P5）。

---

## 四、阶段规划

> 排序原则与《待办清单》一致：先修地基（P0），再做「观感质变」的低价项（P1、P3），
> 然后是最大改造（P2），最后补上下文与记忆（P4、P5）。

| 阶段 | 内容 | 主要改动点 | 验收 | 状态 |
|---|---|---|---|---|
| **P0** | 基础缺陷修复：① 轮数上限空白返回 → 收尾总结轮；② 同批无依赖工具并行执行 | `agent.rs`（本文 §五） | 跑满上限永远有文字收尾；两条 `web_fetch` 并行耗时 ≈ 单条 | ✅ 2026-10-24 |
| **P1** | **计划工具组**：`create_plan` / `update_todo` 两个内置工具 + 前端计划面板 | `tools.rs`（注册+实现）、`agent.rs`（无改动，工具天然进循环）、`store.rs`（plan 落 Turn 第 2 层）、前端 `ChatView` 渲染 | 长任务中模型自主维护 todo，面板实时更新 | ✅ 2026-10-24（详见 §八） |
| **P2** | **子代理与编排技能**：`spawn_session` / `message_to_session` / `check_session` 三原语 + 会话谱系 + 并发闸门 + 两三个编排技能（流程型 Skill 三期） | `AppState`（会话级状态机替代全局单轮假设）、`agent.rs`（子会话 run_conversation 复用）、`store.rs`（parent_id 谱系字段）、`Skill技能模块规划.md` 三期（流程型技能载体）、并发闸门（tokio 两段式 Semaphore） | `pipeline` 技能跑通「拆三段→三子会话→汇合产物」；父等子不死锁 | ✅ 2026-10-24 **P2a**（同步 spawn_session + 静默子会话 + 谱系 + 三道闸，详见 §十；异步原语与编排技能为 P2b） |
| **P3** | **技能渐进式披露**：常驻只注入 name/description 清单；触发后模型先 `read_file` 读 SKILL.md 再行动 | `ChatView.tsx`（改 `composeSkillPrompt` 为清单注入）、`agent.rs`（技能清单 system hint）、`library.rs`（不动，目录结构已就绪） | 技能正文不再整体进上下文；token 消耗与技能体积解耦 | ✅ 2026-10-24（详见 §九；实现以 `read_skill` 工具替代原设想的直接 `read_file`——技能在 data_dir 而非工作空间，`read_file` 够不着） |
| **P4** | **上下文工程**：token 预算判断接入 `maybe_compress`；resume-fit 校验（压缩后重放不超预算）；system hint 分稳定/易变段 | `chat.rs`、`agent.rs`（hint 组织）、`provider.rs`（估算函数） | 长会话 token 曲线可控；压缩不再「压完还是超」 | ✅ 2026-10-24（详见 §十一；原列的「分割点避开未闭合 tool 链」经核实**不适用**——build_prior 不回放 tool 消息，§11.5 有订正） |
| **P5** | **embedding + 记忆阶段 3**：`generate_embedding` → memory.db 常驻事实记忆（`remember` / `list_memories` / `forget`） | `provider.rs`、`db.rs`、`tools.rs` | 对齐《上下文记忆调研与Agent记忆方案.md》阶段 3 的验收 | ✅ 2026-10-24（详见 §十二；自动抽取按原文待定 #3 不做，阶段 4/5 维持原文前提） |

> **六阶段全部完成（2026-10-24）**。P2b（异步 spawn / 续话 / 编排技能资产）为 P2 的
> 后续增量，不阻塞总方案结项。

各阶段动工前，把详细设计补进本文对应小节（P0 的样板见 §五），再动代码——这是本项目的固定流程。

---

## 五、P0 设计与实施记录

### 5.1 待办⑫：跑满 `max_rounds` 返回空白 → 补一轮「收尾总结」

**现象与根因**：`run_conversation` 的 for 循环跑满 `max_rounds` 后直接返回 `last_text`。
能走到循环出口，唯一路径是**末轮模型仍在输出 tool_calls**（否则早在 `calls.is_empty()` 处返回），
而带 tool_calls 的 assistant 消息 `content` 通常为空 → 用户收到空白回复，没结论也不报错。

**方案**（`agent.md` 待办⑫给出的两个方向都做，前者为主后者兜底）：

1. **收尾总结轮**：循环出口处追加一条 user 消息——「已达工具调用次数上限，不再执行工具，
   请基于以上全部工具结果总结已完成的工作、结论与未完成部分」——用 `chat_once`
   （不带 tools，模型只能输出文本）再请求一次。正常情况用户拿到的是模型的**进度总结**，
   而不是空白。
2. **合成兜底**：总结请求失败或返回空时，返回合成的明确提示
   （已达上限 N 轮、工具调用均已完成、结果见过程记录、可继续追问）。**保证任何路径都有文字收尾。**

**取舍**：

- 收尾轮会多一次 LLM 调用——但它只在「跑满上限」这个本就异常的路径上发生，
  恰是用户最需要解释的时刻，成本合理。
- 收尾轮的用量不计入 `total_usage`（`chat_once` 不回传 usage）——已知且可接受，
  代码注释里写明。
- 不给收尾轮传 tools，等价 `tool_choice=none`，从机制上杜绝「收尾轮又要工具」的递归。

### 5.2 待办④：同批工具串行执行 → 并行安全批

**现象**：模型一轮返回多个 tool_calls 时逐个 await。典型受害场景：两条 `web_fetch`
各 10 秒 → 20 秒；而它们之间没有任何依赖。

**方案：整批判定，双路径执行。** 不做逐调用混排（那要把审批、去重、熔断全部改成并发安全，
复杂度不成比例），而是**先对整批做一次安全性判定**：

- 批内 >1 个调用，且**每个**调用都满足「并行安全」→ 走并行路径（`futures_util::future::join_all`，
  按调用顺序收集结果，天然保序）；
- 否则整批走原有串行路径，**一行行为不变**。

「并行安全」的判定（保守白名单）：

| 来源 | 判定 |
|---|---|
| 插件工具 | 无状态 HTTP sidecar，安全；但**配置了「调用前征求确认」的不并行**——弹窗必须一个一个来 |
| 内置工具 | 仅纯读白名单：`get_datetime` / `calculator` / `search_conversations` / `read_conversation` / `read_conversation_steps` / `read_file` / `read_clipboard` / `glob` / `search_content`；且未配置审批 |
| 排除 | `write_file` / `edit_file`（副作用，且与同批读操作有顺序语义）、`generate_image` / `generate_video`（共享去重态 + 媒体事件顺序）、未知工具名（回喂纠错逻辑在串行路径） |

**刻意保持不变的部分**：

- 审批 / 去重 / 参数修复门 / 循环熔断 / 截断，全部留在**收集阶段按调用顺序串行处理**
  （熔断签名依赖顺序语义，截断结果与喂给模型的内容必须同源）；
- 并行路径只并发「执行」这一段：`run_builtin` 或 `run_tool`；
- `start` 事件在派发前逐个发出（界面上 N 个工具同时转圈，与事实一致），
  `done` 事件在收集时按调用顺序发出，与串行路径的事件形状一致；
- 取消检查：派发前查一次、收集后查一次；并行执行期间不逐个查
  （工具各自有超时上限，最长多等一个超时周期，可接受）。

**libr-agent 对照**：libr-agent 的工具执行刻意保持串行（防 writeFile→editFile 竞态），
本方案与其精神一致——**并发只给无依赖的读/查询类调用**，顺序敏感的一律串行；
差别是 QuickAI 的插件工具（联网搜索/抓取）恰是最慢且最常并发的场景，收益比 libr-agent 更直接。

### 5.3 测试

纯函数补进 `agent.rs::mod tests`（沿用 `store.rs` / `config.rs` 的模块内测试惯例）：

- `is_parallel_safe_builtin`：白名单内各名 / write_file / generate_image / 未知名；
- 收尾兜底文案包含轮数与「可继续追问」要素。

`run_conversation` 本体依赖 LLM 与 Tauri 事件，维持不直接单测（与现状一致），
靠真机验收：① 把 `max_rounds` 调成 2、让它跑满 → 必须收到总结或兜底文案；
② 问一个需要多次搜索的问题 → 过程面板里多个 `web_fetch` 的 start 事件先于任一 done 事件。

### 5.4 实施落点（2026-10-24）

代码全部在 `src-tauri/src/agent.rs`，新形态是**把整批工具执行从 `run_conversation`
抽成 `execute_tool_batch`**（顺带推进《巨石文件拆分计划》——按"变化原因"拆，
`run_conversation` 函数从约 620 行降到 355 行；文件整体 1118 → 1395 行，
增量是执行批模块与测试）：

| 新增成员 | 职责 |
|---|---|
| `execute_tool_batch` | 一批 tool_calls 的执行入口：整批判定「并行安全」→ 并发路径，否则原串行路径（原逻辑原样搬运） |
| `call_parallel_safe` / `is_parallel_safe_builtin` | 单调用 / 内置工具的并行安全判定（§5.2 的两张表） |
| `execute_call_plain` | 并行路径的单调用执行体：只做执行，无审批/去重/修复门 |
| `finalize_tool_result` | 收集侧统一处理（截断 → 熔断 → done 事件 → 回填）：**两条路径共用**，熔断语义只有一份实现 |
| `BatchOutcome` | 执行结局：`Done` 继续下一轮 / `Early(text)` 提前带文案结束（熔断、取消） |
| `max_rounds_notice` | §5.1 的合成兜底文案 |

两处顺带修复（搬运时发现的隐患，记录在案）：

1. **计时变量遮蔽**：原串行路径里单调用计时器 `started` 遮蔽了整轮对话的 `started`，
   熔断提前返回时 `elapsed_ms` 记的是"单次调用耗时"而非整轮耗时。已改名
   `call_started` 并在提前返回处统一用整轮计时。
2. **死变量**：`last_text` 在收尾改造后不再有读者（原先唯一的读者就是被替换掉的
   「跑满上限直接返回」），已删除。

测试：`agent.rs::tests` 新增 2 例（并行白名单恰为纯读集合、兜底文案可行动），
后端 15/15、前端 8/8、`cargo check` 零警告。真机验收项见 §5.3。

---

## 六、与其他文档的关系

- 《agent.md》§5：待办④⑫随 P0 勾销（已更新，标注日期与本文指针）。
- 《待办清单.md》：Agent 线新增「框架升级 P1-P5」条目（唯一待办入口原则不变），
  P0 两项直接进「已完成」。
- 《Skill技能模块规划.md》三期（流程型技能）：**由本方案 P2 承接**，载体与触发机制
  沿用该文档的设计，本文不重复。
- 《上下文记忆调研与Agent记忆方案.md》阶段 3/4：由本方案 P5 承接，分期验收不变。
- 《巨石文件拆分计划.md》：P2 改 `AppState` 时顺带推进（会话状态机拆出独立模块）。

## 七、风险与回退

- **P0-2 并行路径**引入新的执行形态，但它有保守白名单 + 整批回退串行的双保险；
  出问题最坏表现是「某类工具结果顺序变化」（OpenAI 协议按 tool_call_id 配对，顺序不敏感）。
  回退 = 删掉并行分支调用点，恢复 `for c in &calls` 单路径。
- **P0-1 收尾轮**最坏情况是多一次失败请求（有兜底文案），无状态残留。
- P2 是大改造（会话状态机），动工前必须先补详细设计并单独评审；本方案只锁定方向：
  子会话复用 `run_conversation`、谱系字段进 `store.rs`、编排逻辑全部放技能层不进核心代码。

---

## 八、P1 详细设计：计划工具组（2026-10-24）

对标 libr-agent 的 planning 内建服务（`createGoal/updateGoal/addTodo/updateTodo/getCurrentState/reflect`，
「计划即工具状态」）。QuickAI 收敛为**两个工具 + 一次系统注入**，工具数即上下文成本
（`agent.md` 的「内置工具总数控制」原则），getCurrentState 的职责由注入覆盖，reflect 不做。

### 8.1 数据模型（`store.rs`）

```rust
pub struct PlanTodo { id: u32, text: String, status: String }   // status: pending|in_progress|done|cancelled
pub struct Plan    { goal: String, created_at: i64, updated_at: i64, todos: Vec<PlanTodo> }
```

- 挂 `Conversation.plan: Option<Plan>`（`#[serde(default)]`，旧记录反序列化不受影响）。
- **会话级而非轮级**：计划天然跨轮次（这轮建的 todo 下轮继续做）；挂在轮上会逼出
  「跨轮找计划」的检索逻辑。与 `summary` 同级、同生命周期。
- `status` 用字符串而非枚举：与 `Out.kind` / `Step.phase` 同一口径——serde 宽松、
  前端按值分支渲染，坏值退化成未知状态而不是反序列化失败。
- todo 上限 20 条、单条 text 上限 300 字符：防模型刷屏把计划区变成第二上下文。

### 8.2 两个工具（`tools.rs`）

| 工具 | 参数 | 行为 |
|---|---|---|
| `create_plan` | `goal`（必填）、`todos`（字符串数组，可空） | **整体替换**现有计划；todos 的 id 从 1 递增 |
| `update_todo` | `id`（必填）、`status`（枚举）、`text`（可选） | 按 id 改一条的状态 / 文本 |

- **不做 `get_plan`**：计划状态每轮注入 system（见 8.3），模型永远看得到，
  读工具只会浪费一次往返。
- 错误回喂真实状态（沿用项目「提示必须与真实错误一致」的纪律）：`update_todo`
  给了不存在的 id 时，返回**当前全部 id 与状态**让模型自纠，而不是干巴巴一句「没找到」。
- 两者都改 `state.conversations` → `save_all` 落库 → 发 `plan://update` 事件。
- **不进并行白名单**（同批 create→update 有顺序语义）；**不走审批**（只动计划数据，
  无副作用，与 read 类工具同级）。

### 8.3 计划注入（`agent.rs`）

`run_conversation` 入口（与工作空间提示同一位置）：会话已有计划时，把
`Plan::to_prompt_block()` 追加进 system hint——目标 + 各 todo 的带状态标记列表，
外加一句「完成一步就 update_todo、计划错了就 create_plan 重建」的用法提示。

为什么必须注入：`build_prior` 只回放第 1/3 层（用户输入与文本产出），
工具调用记录（第 2 层）**不会回流**给模型——不注入的话，下一轮模型就忘了
自己建过计划，这是「计划跨轮存活」的唯一通道。

### 8.4 事件与前端

- `events.rs` 新增 `emit_plan_update` → `plan://update`，载荷 `{ conversation_id, plan }`。
- `api.ts`：`PlanTodo` / `Plan` 类型、`Conversation.plan`、`onPlanUpdate` 监听助手。
- `ChatView`（按 `key={conversation.id}` 重挂载，直接 `useState` 初始化）：
  - 订阅 `plan://update`，会话 id 匹配才更新本地 plan 状态；
  - 消息列表顶部渲染计划卡：目标 + todo 列表 + 状态图标（待办 ○ / 进行中 ◐ /
    已完成 ✔ / 已取消 ─），有计划才渲染；样式进 `styles.css`，与现有卡片风格一致。

### 8.5 验收

- 纯函数：`Plan::to_prompt_block`（状态标记正确、空 todos 不炸）；todo 上限裁剪。
- 真机：给一个多步任务 → 模型应先 create_plan，过程面板出现计划卡；
  每步完成 → update_todo → 计划卡状态实时变；**关掉重开对话，计划还在**（落库验证）；
  新一轮提问 → 模型能引用计划内容（注入验证）。

### 8.6 实施记录（2026-10-24）

- `store.rs`：`Plan` / `PlanTodo`、`plan_status_label`、`Plan::new`（空文本丢弃、编号连续、
  超限裁剪）、`Plan::to_prompt_block`；`Conversation.plan` 与 `ConvBody.plan` **两处都要加**
  ——body 列只存 ConvBody，漏掉它计划就「存了即丢」（编译期 `load_db` 的字面量缺字段
  直接暴露了这一点；与 `summary` 当年「必须随 body 落库」是同款坑）。
- `tools.rs`：`create_plan` / `update_todo` 注册与实现（改会话 → `save_all` →
  `emit_plan_update`）；`update_todo` 的 id 不存在时**回喂整份当前计划**让模型自纠。
- `events.rs`：`emit_plan_update` → `plan://update { conversation_id, plan }`。
- `agent.rs`：`run_conversation` 入口注入计划块（挂在当前工作空间提示之后；无计划零成本）。
- 前端：`api.ts` 的 `PlanTodo` / `Plan` / `PlanEvent` / `onPlanUpdate`；`ChatView` 计划卡
  （事件驱动刷新 + 按 `conversation.id` 重挂载从 props 初始化）；`styles.css` 计划卡样式。
- 与 §8.1 设计的差异：无（数据模型、工具面、注入点、事件形状均按设计落地）。
- 测试：`store.rs` 新增 2 例（构造的编号/裁剪/空文本丢弃；注入块的状态标记与未知状态退化）。
  后端 17/17、前端 8/8、`tsc --noEmit` 0 错误。真机验收项见 §8.5（需真实模型）。

### 8.7 实施后修正：工具没进路由表，被意图裁剪「隐形」（2026-10-24 真机反馈）

**现象**：真机让模型建计划，它把计划当**纯文本**输出，计划卡不出现，过程记录里也没有
`create_plan` 步骤——工具压根没被调用。

**根因**：`router.rs` 的意图路由。用户消息只要命中任一意图关键词（「修改」「找文件」…）
或被 LLM 辅助路由归类，工具集就被裁成**该意图候选 + `ALWAYS_TOOLS`**。
`create_plan` / `update_todo` 既不在任何 `ROUTE_RULES` 也不在 `ALWAYS_TOOLS` →
被裁掉 → 模型从没见过这两个工具。`router.rs` 顶部注释本来就写着
「**新增工具时必须在此登记**」——加工具时漏查了这张表。

**修复**：

1. 计划工具进 `ALWAYS_TOOLS`（计划是横切能力，任何意图的多步任务都可能需要，
   挂具体意图会让"改文件时建计划"这类组合场景拿不到工具）；
2. 软路由提示的「多步任务」段明确「先 create_plan 再动手、每步 update_todo」；
3. **防回归测试**（`router.rs::tests`，4 例）：意图命中后 ALWAYS_TOOLS 必须存活；
   `tools_for_intent` 同样带兜底；未命中返回 None；**路由表引用的每个工具名必须是
   真实存在的内置工具**——这条是 libr-agent「声明式注册表 + 编译期不变量」思路的
   最小移植，专防「拼错名字永远路由不到」和「新增工具忘了登记」两类事故。

**教训（写进流程）**：本项目新增 Agent 工具的完整清单是**五处**而非四处——
`tools.rs` 注册 → `run_builtin` 分发 → **`router.rs` 登记（ALWAYS_TOOLS 或某意图）** →
前端设置页工具列表 → `agent.md` 工具清单。`agent.md` §8.1 的「新增步骤」已同步订正。

### 8.8 实施后修正二：计划卡在视野外 + 刷新只有单通道（2026-10-24 真机反馈）

**现象**：路由修复后模型正确调用 `create_plan`（过程区有步骤、结果正常），计划卡仍不显示。

**根因（两个叠加）**：

1. **卡片放在滚动区内部（消息列表顶部）**：聊天时 `.messages` 视图常驻底部，
   `overflow-y: auto` 把 DOM 靠前的卡片滚出视野——卡片其实渲染了，只是看不见。
2. **刷新只有 `plan://update` 事件一条通道**，没有兜底，事件一丢卡片就永远不出现。

**修复**：

1. 卡片移到 `.messages-wrap` 顶部、滚动区**外面**（`flex: none` 不参与消息区伸缩，
   `max-height: 30vh` 防长计划挤压聊天区）——常驻可见；
2. ChatView 增加 **prop 兜底同步**：App 每轮结束 refresh 出含 `plan` 的新会话快照
   （数据库真源），组件跟着对齐——事件万一丢失，最迟一轮结束卡片也会出现。
   两路数据同源（工具改动先落库再发事件），不会互相打架。

**教训**：会话级状态卡的默认位置应该是**滚动区外的常驻位**，而不是列表首元素；
且「事件驱动刷新」必须配一条「数据快照兜底」，单通道等于把可靠性押在事件不丢上。

### 8.9 增补：计划的继续与放弃（2026-10-24，真机反馈三）

**问题**：任务执行到一半中止（最常见原因：跑满 `max_rounds`，默认 16 轮，设置页「工具」可调高；
P0 之后跑满会有总结收尾，不再是空白），用户需要「接上」或「放弃」——两者都没有入口。

**设计**：

- **继续**——底层机制本就存在：计划每轮注入 system，模型天然知道从哪接。补两个入口：
  1. 计划卡「继续」按钮：直接发送一条固定话术（从第一个未完成的待办接着做），
     复用整条发送管线（`send` 加可选 override 参数，不走 setState 竞态）；
     存在未完成待办时才显示；
  2. 注入提示头补「用户要求继续时从第一个未完成的待办接着做」，消除模型歧义。
- **放弃**——两条粒度：
  1. **用户侧整体放弃**：计划卡「放弃」按钮（两击确认：第一击变「确认放弃?」，
     3 秒不点自动恢复——不用原生弹窗，Tauri WebView 里 `confirm` 不可靠）→
     新命令 `clear_plan` 整体移除计划。`plan://update` 载荷的 `plan` 改为可空，
     null 时卡片消失；prop 兜底同步天然支持（数据库已置空）；
  2. **模型侧逐条放弃**：不新增第三个工具——用户在对话里说「不做了」时，
     模型把剩余待办逐条 `update_todo` 为 cancelled 并停手（现有工具描述已覆盖该语义）；
     整体删除是用户的决定，留给按钮。
- **命令登记**：`clear_plan` 是新 Tauri 命令，`#[tauri::command]` 与
  `generate_handler` 两处同步（`check_commands.ps1` 会自动核对，漏登记会在 check 暴露）。

---

## 九、P3 详细设计：技能渐进式披露（2026-10-24）

对标 libr-agent 的「渐进式披露 + 强制读取」。现状两个问题：

1. **技能对模型完全不可见**——只有用户敲 `/trigger` 才生效，模型无法自主采用
   （用户说"帮我翻译"时，模型不知道有个翻译技能）；
2. **`/trigger` 把正文 + 全部参考文件整体拼进一条 user 消息**
   （`composeSkillPrompt`），token 成本随技能体积线性增长——导入的大型技能包
   一次就能吃掉几千 token。

### 9.1 `read_skill` 工具（`tools.rs`）

- 参数：`trigger`（必填，斜杠触发名）、`file`（可选，参考文件相对路径）。
- 返回 SKILL.md 全文；给 `file` 时返回该参考文件内容；trigger 不存在时
  **回喂全部可用触发名**（§8.2 同款纪律：错误提示带真实状态）。
- 注册**四处**（§8.7 教训后的完整清单）：`builtin_tools` → `run_builtin` →
  `router.rs` 的 `ALWAYS_TOOLS`（清单注入在任何意图下都可能引导模型来读，
  挂具体意图会重蹈 §8.7）→ `agent.md` 工具清单。
- 不设 `list_skills` 工具：清单由 9.2 的注入承担（读才是动作，列不是）。

### 9.2 技能清单注入（`agent.rs`）

- `agent.enabled` 开且技能库非空时，system 追加一段**单行清单**：
  `- trigger — 说明`，每技能一行，上限 30 条（超出截断并注明），常驻成本与技能体积解耦。
- 指令措辞：「用户消息与某技能描述匹配时可主动采用；采用前必须先 `read_skill`
  读全文再照做」。这是 libr-agent「禁止凭描述行动」纪律的移植。
- `mode` 为绘图/视频的技能**不进清单**（它们是手动链路的提示词模板，
  模型自主"执行"没有意义，混进去只会误导）。

### 9.3 触发流程分档（`ChatView` / `anchor.ts`）

| 条件 | 行为 |
|---|---|
| 小技能（正文 ≤1500 字符且无参考文件） | **维持现状全量注入**——可靠优先，省一次工具往返 |
| 大技能（超限或带参考文件） | **渐进指令**：发「技能 /x 已触发，先 `read_skill` 读全文（含参考文件），按指示处理用户输入」+ 用户原文，不拼正文 |
| `agent.enabled` 关闭 | 恒走全量——没有 `read_skill` 可调，渐进指令是死路 |

- 记录层不变：仍存 `/trigger 原文`、仍记 `skill:<trigger>` 步骤。
- 阈值 1500 是经验值：再小的正文省不出一次往返的成本，再大就该让模型自己拉。

### 9.4 验收

- 纯函数：清单构造（空库 → 不注入；含绘图技能 → 不进清单；超 30 条 → 截断注明）。
- 真机：对话中提一个与某技能描述匹配的需求（**不敲 /**）→ 模型应先 `read_skill`
  再按技能行事；`/` 触发大技能 → 过程区出现 `read_skill` 步骤，正文不再整体进消息。

### 9.5 实施记录（2026-10-24）

- `tools.rs`：`read_skill`（trigger 必填 / file 可选）——正文返回时只附**参考文件清单**，
  内容按需 `file` 参数逐个拉，不在读正文时一次性全灌（大技能包的参考内容
  动辄几千 token，一次性灌回正是渐进披露要消灭的形态）。触发名不存在回喂全部可用名。
- `router.rs`：`read_skill` 进 `ALWAYS_TOOLS`（§8.7 教训直接执行），测试同步。
- `agent.rs`：`skill_catalog_hint` 纯函数（媒体技能排除 / desc 空回落展示名 /
  上限 30 条截断注明）+ `agent_on` 时注入。
- 前端：`anchor.ts` 新增 `isSkillLarge`（>1500 字符或带参考文件）与
  `skillProgressivePrompt`；`ChatView.send` 分档——渐进仅在
  `isSkillLarge && config.agent.enabled` 时走，其余维持全量注入。
- 与 §9.1 设计的差异：原设想模型用 `read_file` 读 SKILL.md——**不可行**，
  技能存在 `<data_dir>/skills/` 而 `read_file` 的工作空间边界够不着，
  改为专用 `read_skill` 工具（更干净，也不用放开 read_file 的边界）。
  §四总表已订正。
- 测试：`agent.rs` 新增 1 例（清单构造的排除/回落/截断）。后端 22/22、
  前端 8/8、`tsc` 0 错误、cargo 0 警告。真机验收项见 §9.4。

---

## 十、P2 详细设计：子会话委派（2026-10-24，评审稿）

> 对标 libr-agent 的 `agent__spawnSession` / 会话谱系 / 并发闸门。
> 按总方案 §七的约定，P2 动工前须单独评审——本文即为评审对象。
> **v1 范围刻意收窄**：只做一个同步 `spawn_session` 原语；异步轮询
> （`check_session`）、给子会话续话（`message_to_session`）、编排技能资产
> （pipeline 等 SKILL.md）全部留到 P2b。

### 10.1 目标与非目标

**目标**：模型能把自包含的子任务委派给隔离子会话并拿到其最终答复——
「帮我把 A、B 两件事分别调研再合并」这类任务从串行单线程变成可并行多线。

**非目标（P2b 再做）**：异步 spawn/轮询；子会话多轮续话；按 complexity 路由
子代理模型；团队共享工作区；编排模式技能包。

### 10.2 数据模型（`store.rs`）

`Conversation`（**与 `ConvBody` 两处都加**，§8.6 教训）：

- `parent_id: Option<String>`——父会话 id，None = 顶层；
- `depth: u32`——谱系深度，顶层 0。

子会话是**真实会话**：完整 Turn 三层、照常落库——「委派可审计」的前提就是
事后能打开子会话看到它做了什么，而不是只留一句结果。

### 10.3 `spawn_session` 工具（`tools.rs`）

- 参数：`task`（必填，**自包含**的任务描述）、`title`（可选，缺省取 task 前 20 字）。
- 语义：**同步**——创建子会话 → 跑完整 agent 循环 → 子会话最终文本作为工具
  结果返回（经 `truncate_tool_result` 截断）。失败返回错误说明，模型可改派或自己干。
- 工具描述写明两条纪律：task 必须自包含（子会话看不到父对话的任何上下文，
  目标、背景、期望产出格式都要写进 task）；相互独立的子任务应在**同一批**发出
  多个 spawn_session（并行执行，见 10.5）。
- **进并行白名单**（`is_parallel_safe_builtin`）：同批 N 个 spawn 由 P0 的
  `join_all` 天然并发——divide-conquer 不需要任何新机制。审批/截断/熔断签名
  全部复用现有工具机制，spawn 无专属分支（「核心零工具专属分支」原则）。

### 10.4 静默子会话（本设计最难的一节：事件串台）

**问题**：现有事件不带会话 id——子会话的 `chat://chunk` 会被前端
`activeTurnIdRef` 写进**父会话正在生成的正文流**；`step://event` 会混进父的
过程记录。不隔离就是界面污染 + 数据错乱。

**方案**：`run_conversation` 增加 `quiet: bool`（默认 false，父会话不变）：

- quiet 时每轮改用 **`chat_once_with_tools`（非流式）**——不 emit chunk，
  也绕开流式重组的已知不稳（存疑问题清单②）；
- quiet 时所有 `emit_step` / `chat://usage` 不发（`execute_tool_batch` /
  `finalize_tool_result` 透传该标志）；
- 子会话的 Turn 与步骤**照常落库**——检视靠打开子会话，不靠实时事件。
- 取舍：`chat_once_with_tools` 不回传 usage，子会话用量不计入父的
  `total_usage`（与收尾总结轮同款取舍）；为事件加 conv_id 是更彻底的方案，
  但要动全部事件协议与前端七处订阅，留给 P2b 评估。

### 10.5 取消、并发与深度的三道闸

- **取消共享是特性**：用户点停止 → 全局 `cancel` 置位 → 父与所有子会话在
  各自检查点一起退出。v1 不做「只停子不停父」。
- **修复嵌套重置 bug**：`run_conversation` 开头 `state.cancel.store(false)`
  在子会话启动时会把「用户刚按的停止」清掉——改为**仅顶层会话重置**
  （`parent_id.is_none()`）。
- **并发上限**：`AppState` 加 `spawn_permits: Arc<tokio::sync::Semaphore>`（3）。
  子会话开跑前 acquire，拿不到排队等（不失败）——防一次批 10 个 spawn 打爆
  provider。同步语义下不存在 libr-agent 要防的「父等子死锁」：v1 没有会话级
  状态机，父的"占用"就是那个被 await 的工具 future 本身，不是稀缺槽位。
- **深度闸**：spawn 时子 depth = 父 depth + 1；`MAX_SPAWN_DEPTH = 2`（即
  孙会话可再派一层，曾孙被拒）——拒绝时回喂说明文本让模型改为自己做。
  配合已有的同签名熔断（连续相同 spawn 会被 LOOP_STOP 拦），三道闸齐。

### 10.6 前端隔离与检视（`ConversationPanel.tsx`）

- `Conversation` TS 类型加 `parent_id`；
- 主列表过滤 `parent_id == null`（子会话不刷屏）；
- 列表底部加**「子任务 (N)」折叠区**：列出子会话（标题加「子任务·」前缀样式），
  点击即作为普通会话打开——委派的信任来自可审计，这个入口 v1 就带；
- `list_conversations` 返回全量不动，过滤在前端做（导出/检索天然包含子会话）。

### 10.7 改动清单（文件级）

| 文件 | 改动 |
|---|---|
| `store.rs` | `Conversation`/`ConvBody` + `parent_id`/`depth`（serde default，旧数据兼容） |
| `agent.rs` | `run_conversation` + `quiet` 参数；cancel 仅顶层重置；quiet 轮次换 `chat_once_with_tools`；批执行/收集透传 quiet |
| `tools.rs` | `spawn_session` 声明 + 实现（深度闸、信号量、子会话建/存/跑/收） |
| `router.rs` | `spawn_session` 进 `ALWAYS_TOOLS` + 测试更新 |
| `lib.rs` | `AppState` + `spawn_permits` 信号量 |
| `api.ts` / `ConversationPanel.tsx` | 类型 + 主列表过滤 + 子任务折叠区 |

### 10.8 验收

- 真机：①「同时调研 A 和 B，各 200 字，最后合并对比」→ 过程区 2 个并行
  spawn 步骤、子任务区出现 2 条；② 打开子会话可见完整过程与产出；
  ③ 生成中点停止 → 父子一起停；④ 诱导三级委派 → 第三级被拒并回喂说明。
- 回退：spawn_session 移出白名单与注册表即回到无子代理形态；
  数据模型新字段向后兼容。

### 10.9 开放问题（附推荐，评审时可改）

1. 子会话并发上限 3（推荐）——libr-agent 默认 active 4；单人桌面 + 个人
   API 限额下 3 更稳。
2. 「子任务」折叠区 v1 就做（推荐）——可审计是委派信任的地基，成本一个折叠区。
3. 子会话模型取 chat 槽（推荐，与父可能不同槽）——不加 model 覆盖参数，
   YAGNI，真有需求 P2b 再加。

### 10.10 实施记录（2026-10-24，P2a）

按 §十 设计落地，四处与设计预想不同的实况记录如下：

1. **递归环的切断比预想难**（本次最大的工程收获，三步才走通）：
   - 第一次：子会话循环 `tauri::async_runtime::spawn` 后直接 await JoinHandle——
     失败：JoinHandle 的 Send 约束把环拉了回来；
   - 第二次：在 `run_builtin` 的分发臂 `Box::pin` 装箱——失败：E0391（opaque 类型循环，
     内联 async 块的类型仍出现在 spawn_session 的 future 状态机里）；
   - 最终解：**独立函数 `agent::spawn_conversation_task` 返回 oneshot Receiver** +
     分发臂装箱，两处同时断环——类型侧靠函数边界（块类型不再外泄），
     行为侧靠通道（spawn_session 的 future 里只有 Receiver）。
   `spawn_conversation_task` 的注释已把这套因果写清，防止后人「简化」回去。
2. **子会话的过程步骤落库路径**与设计时想的不同：普通会话的步骤是**前端订阅事件后
   调 `append_step` 落库**的，子会话没有前端参与——改为 `record_step` 统一出口
   （普通会话发事件 / quiet 会话攒进 `Vec<Step>`），最后由 `spawn_session` 把
   「任务 + 全部步骤 + 最终文本」组装成一个完整 Turn 写库（`append_child_turn`）。
3. **子会话工具集裁掉 `generate_image` / `generate_video`**（§10.4 预留的实施取舍）：
   media 事件同样不带会话 id，会串进父会话的产出层；子任务产出以文本回喂已够用。
4. **失败也落库**：子会话执行失败时写一条 error 产出的 Turn——打开子会话能看到
   「发生了什么」，而不是一条永远空白的记录。

其余按设计：谱系字段两处落库（Conversation + ConvBody）、cancel 仅顶层重置、
并发信号量 3、深度闸 2（拒绝文案回喂）、`spawn_session` 进并行白名单与
ALWAYS_TOOLS、前端主列表过滤 + 「子任务 (N)」折叠区。

验证：后端 22/22（白名单/路由测试已同步）、前端 8/8、`tsc` 0 错误、
cargo 0 警告。真机验收项见 §10.8（需真实模型）。

---

## 十一、P4 详细设计：上下文工程（2026-10-24）

对标 libr-agent 的 token 预算检查与 resume-fit 压缩。三项内容 + 一项订正。

### 11.1 token 估算器（`provider.rs::estimate_tokens`）

- 规则：CJK 字符 ≈ 1 token/字，其余 ≈ 4 字符/token（主流 tokenizer 对中文的
  实际表现区间取保守值）。纯函数、零依赖。
- **只用于压缩触发与 resume-fit 校验**，不追求精确——判据要的是数量级。

### 11.2 字符预算触发（`chat.rs::maybe_compress` 改造）

- 现状：只有「未压缩轮数 > 24」一个触发条件——轮数少但单轮巨大
  （多次工具结果回喂）的会话永远压不到。
- 改为：**轮数超限 或 估算 token 超预算** 任一触发。预算来自
  `AgentConfig.context_budget_chars`（默认 24000 字符 ≈ 1.6 万 token 量级，
  给系统提示 + 工具声明 + 保留段留出余量；config.json 可改，设置页 UI 暂不做）。
- 压缩时机不变：仍在回包之后（不占本次请求等待时间）、失败不影响对话。

### 11.3 resume-fit 压缩循环（同一函数内）

libr-Agent 的定义：压缩后「摘要 + 保留段」重放仍不超预算才算合格。
本项目落地为重试循环：

1. 按初始切点压缩（轮数触发：留 8 轮；字符触发：同样先按留 8 轮切）；
2. 校验 `est(摘要) + est(保留段) ≤ 预算`；
3. 超了 → **并入 4 轮早期轮次再压**（「已有摘要 + 新增对话」的合并提示词
   本来就有，天然支持增量），保留段下限 2 轮，最多重试 3 次；
4. 重试耗尽仍超 → 用最后一次成果（尽力而为），日志说明；
5. LLM 调用失败 → 维持现状返回（压缩永远不能打断对话——既有纪律）。

### 11.4 system hint 按稳定/易变重排（`agent.rs`）

现状六段 hint 按「想到就加」的顺序拼进同一条 system 消息，计划块（P1）插在
中段——`update_todo` 一改，其后所有内容的前缀缓存全部失效。

重排为**稳定在前、易变在后**（provider 前缀缓存友好：跨请求字节级相同的
前缀越长，缓存命中越多）：

| 段 | 变化频率 | 位置 |
|---|---|---|
| 用户系统提示词 / 记忆提示 / 工作空间行 / 路由规则 | 会话内不变 | 前 |
| 技能清单 | 技能编辑时才变 | 中 |
| 计划块（P1） | 每次 update_todo 都变 | 后 |
| 工作空间索引（文件树快照） | 文件变动即变（最易变） | 末 |

### 11.5 订正：总表 P4 里的「分割点避开未闭合 tool 链」不适用

libr-agent 的重放上下文包含 tool_calls/tool 消息，压缩分割点必须避开未闭合
链；本项目 `build_prior` **只回放第 1/3 层**（用户输入与文本产出），tool 消息
从不进入重放上下文——没有链可断。该子项从 P4 划掉，总表措辞已订正。

### 11.6 实施记录（2026-10-24）

- `provider.rs::estimate_tokens`：CJK ≈ 1 token/字、其余 ≈ 1/4（纯函数 + 1 例测试；
  实现时发现假名区间已被 0x3000..=0x9FFF 覆盖，冗余分支被编译器点破后删除）。
- `config.rs`：`AgentConfig.context_budget_chars`（默认 24000，`#[serde(default)]`
  结构级兜底，旧 config.json 无感兼容）；设置页 UI 暂不做，config.json 直改即生效。
- `chat.rs::maybe_compress` 整体重写：触发 = 轮数 > 24 **或** est > 预算；
  resume-fit 循环（并入 4 轮重压 / 保留段下限 2 / 最多 3 次 / 耗尽用最后成果并记日志）。
  两处行为增强保留原纪律：失败绝不打断对话、**中途失败连半截摘要也不落库**
  （比原实现更严——原实现单次失败本来也不落，重试循环里保持一致）。
- `agent.rs`：六段 hint 重排为 稳定（系统提示/记忆/工作空间行/路由/技能清单）→
  计划块 → 工作空间索引（最易变殿后），次序理由写在代码注释里。
- 验证：后端 23/23、前端 8/8、`tsc` 0 错误、cargo 0 警告。真机观察项：
  长会话（多轮大工具结果）后 `quickai.log` 应出现 `compress:` 日志；
  开启 provider 前缀计费可见缓存命中变化（hint 重排收益）。

---

## 十二、P5 详细设计：embedding 打通 + 记忆阶段 3（2026-10-24）

对齐《上下文记忆调研与Agent记忆方案.md》阶段 3 的表设计与阶段 0 边界；
其待定事项 #3（自动抽取的模型/提示词/频率）**按原文维持待定**——本阶段不做。

### 12.1 存储：独立 `memory.db`（阶段 0.5「源 / 派生分开」的落地）

- `<data_dir>/memory.db`，与 `conversations.db` 分开：对话是源（丢了不可逆），
  记忆是派生（可重建）；搬目录 / 备份时两者各自完整。
- 表按 3.1 原文八列：`memories(id, fact, source_conv_id, scope, created_at,
  updated_at, importance, accessed_at)`。
- v1 落地范围：`importance` 参与注入排序；`scope` 恒 `'global'`（列留作扩展）；
  `accessed_at` 在 `list_memories` 命中时刷新；`source_conv_id` 记录来源会话
  （追溯用，不强引用——源删除不影响记忆，原文风险表第 3 条）。

### 12.2 三个工具（受 `agent.memory` 门控，与检索三通道同一开关——隐私默认关）

| 工具 | 行为 |
|---|---|
| `remember(fact)` | 显式写一条（≤500 字）；**精确重复检测**（已有相同 fact → 回喂「已存在 #id」）；描述引导只记稳定事实与偏好，不记闲聊与一次性内容 |
| `list_memories(query?, limit?)` | LIKE 检索或按更新时间倒序列出；默认 5 条、上限 20（阶段 0 预算口径）；命中刷新 `accessed_at` |
| `forget(id)` | 删除一条，回喂确认（含被删内容摘要，防误删无感） |

- 三者全部进 `ALWAYS_TOOLS`（§8.7 教训）；`memory` 关闭时在工具收集段被裁掉，
  根本不会下发（与检索三通道同一处门控）。

### 12.3 注入（3.3）

- `memory` 开且库里有记忆时：`importance` 降序 + `updated_at` 降序取**前 5 条**，
  拼进 system（「新开对话就知道用户偏好」的唯一通道；预算沿用阶段 0 的 ≤5 条精神）。
- 位置：技能清单之后、计划块之前——记忆的更新频率介于两者之间，服从 §11.4
  的「稳定在前、易变在后」次序。

### 12.4 自动抽取（3.2）：明确不做

原文待定 #3：「事实抽取用哪个模型、什么提示词、抽取频率，待阶段 1/2 验证后再定」。
v1 只做**模型显式 remember + 用户可审查**——先验证「Agent 真的会用记忆」，
这同时也是原文阶段 4（语义召回）的前置判据。

### 12.5 embedding 打通

- `provider.rs::generate_embedding`：OpenAI 兼容 `POST /embeddings`
  （批量 input，返回向量组），风格与 `chat_once` 同构。
- 命令 `generate_embedding` 登记（消费者是阶段 4 / 知识库，本阶段无调用方——
  按待办清单「打通调用即完成知识库线 P0」的口径结项）。

### 12.6 可审查（3.5）

- 命令 `list_all_memories`（全量，设置页用）/ `delete_memory(id)`；
- 设置 → 数据存储 → 新增「常驻记忆」块：列表（内容 + 时间 + 来源）+ 单条删除；
  空库显示占位说明。对应原文原则「记忆必须可审查、可删除」。

### 12.7 验收

- 真机（`agent.memory` 开）：① 对话中让模型记住一个偏好 → `remember` 步骤出现；
  ② 新开会话直接问相关偏好 → 模型不检索就知道（注入生效）；
  ③ 设置里能看到这条记忆并删掉（3.5）；④ 关闭 `agent.memory` → 三工具消失、
  注入消失（门控生效）。
- 阶段 4 / 5 维持原文前提，不在本阶段。

### 12.8 实施记录（2026-10-24）

- `db.rs`：`memory.db` 独立库（OnceLock 模式与主库同构）+ 3.1 原文八列 schema；
  `memory_insert`（精确查重）/ `memory_search`（LIKE 多词 AND + accessed_at 刷新）/
  `memory_top_facts`（注入取前 N）/ `memory_all` / `memory_delete`；
  `mem_reopen` 支持数据目录搬移（`set_data_dir` 同步搬 memory.db 并换连接）。
- `tools.rs`：三工具按 §12.2 落地（remember 查重回喂已存在编号、forget 回喂被删摘要）；
  与检索三通道同一处门控（`!memory_on` 时收集段裁掉）。
- `agent.rs`：注入块位于技能清单之后、计划块之前（§12.3 位置与 §11.4 次序一致）。
- `provider.rs::generate_embedding` + 命令（embedding 槽解析 + 懒启动插件）；
  消费者留给阶段 4 / 知识库，按待办清单口径「打通即结项」。
- 命令 `list_all_memories` / `delete_memory`（设置页审查，阶段 3.5）；
  `check_commands.ps1` 54/54。
- 前端：`api.ts` 封装 + `StorageSection` 新增「常驻记忆」块（列表 + 单条删除 + 空态说明）。
- 验证：后端 23/23、前端 8/8、`tsc` 0 错误、cargo 0 警告。真机验收项见 §12.7
  （需真实模型且 `agent.memory` 开启）。

**总方案收官**：P0 基础修复 / P1 计划 / P2a 子会话 / P3 技能披露 / P4 上下文工程 /
P5 记忆与 embedding 全部落地，每阶段先设计后实施、实施记录与踩坑全部留档本文。

---

## 十三、增补设计：分轮消息流（2026-10-24，对标 libr-agent 的会话呈现）

> 用户反馈的对齐点：libr-agent 里**每个 agent 轮次是一条独立消息**——
> 思考 → 说明文字 → 工具调用 → 下一条消息……最终轮才是完整回答；
> QuickAI 现状是整个循环挤成一条流式正文（中间轮说明全部拼接）+ 一个折叠的
> 工具过程区，且思考内容（`reasoning_content`）被 provider 直接丢弃。

### 13.1 现状盘点（关键管道已有，缺的是三样）

| 环节 | 现状 | 缺口 |
|---|---|---|
| 渲染 | `outs` 数组逐条渲染为独立气泡（`renderOut`） | 中间轮没有进 outs——只有最终文本一条 |
| 流式 | `chat://chunk` 全程同一条流 | 无轮次边界信号，前端无法「封口上一轮」 |
| 思考 | provider 解析只认 `delta.content` / `tool_calls` | `reasoning_content` 丢弃（连事件都没有） |
| 持久 | `Out`/`Step` 无轮次归属 | 无法按轮内联渲染步骤 |

### 13.2 数据模型（`store.rs`，全部 serde default 向后兼容）

- `Out` + `round: Option<u32>`、`thinking: Option<String>`；
- `Step` + `round: Option<u32>`；
- 旧数据（无字段）反序列化为 `None` → 走原有渲染路径，老会话外观不变。

### 13.3 事件协议（两条新事件，均不带载荷数据、只带信号）

- `chat://think`（string chunk）：思考增量。与 `chat://chunk` 分通道，
  前端分别累积，互不污染正文流。
- `chat://round`（`{round}`）：**轮次封口信号**——一轮流式结束且模型发起了
  tool_calls 时发出；前端把当前累积的 thinking+text 封成一条本地 Out，
  清空两条流，开始下一轮。封口数据前端本地就有，事件只当信号用（不重复传文）。

### 13.4 后端流程（`agent.rs::run_conversation`）

- 维护 `round`（1 起）；每轮 `stream_chat_with_tools` 返回后：
  - 有 tool_calls（非最终轮）→ `!quiet` 时发 `chat://round`；把这轮的
    `(round, thinking, text)` 收进返回值新增的 `Vec<RoundNote>`；
  - 最终轮 → 原有 `chat://done` 通道不变，最终 Out 带 `round` 与 `thinking`。
- `execute_tool_batch` / `record_step` / `finalize_tool_result` 透传 `round`，
  落库的 Step 带 `round: Some(n)`——「按轮内联渲染步骤」的数据基础。
- **quiet 子会话**：不发两条新事件（本来就不发任何事件），`RoundNote` 照常
  收集，`append_child_turn` 把每轮叙述写成独立 Out——子会话检视同样是分轮的。

### 13.5 持久与上下文回流（`chat.rs`）

- `send_message` / `regenerate_chat`：`RoundNote` 逐条写 Out（`kind:"text"` +
  round + thinking），**再**写最终 Out（带 usage）。
- `build_prior` 回放**全部** text Out——中间轮说明从此回流给模型（此前模型
  下一轮看不到自己上一轮说过什么说明，只有工具结果）。说明文字通常很短，
  这是「更接近真实对话结构」的收益，token 代价可接受；`Step` 仍不回流（原状）。

### 13.6 前端渲染（`ChatView.tsx`）

- 新增 `thinkText` 流（与 `streamText` 同构的 ref+state）；`onThink` 追加、
  `onRound` 封口（本地 patchTurn 加 Out）后双清。
- `renderOut`：`o.thinking` 非空时渲染**思考折叠块**（默认收起，标题「思考过程」），
  正文在下——libr 的「先思考后说话」观感。
- `renderTurn` 第 2/3 层重排：**有 round 归属的步骤按轮内联**——每条叙述气泡之后
  紧跟该轮的步骤（紧凑折叠条「N 次调用 · x.xs」，展开复用 `renderStep`）；
  无 round 的步骤（旧数据 / 手动生图链路）保留原「工具调用过程」整块折叠区。
- 折叠小窗取「最后一条有内容的 Out」而非 `outs[0]`（多轮后 outs[0] 是叙述不是结论）。
- 生成中：当前轮 thinking+text 流式气泡照旧渲染在 outs 末尾。

### 13.7 验收

- 纯函数：`Out`/`Step` 旧 JSON（无 round/thinking 字段）反序列化兼容。
- 真机：多轮工具任务 → 每轮说明是**独立气泡**、气泡间是该轮的步骤折叠条、
  思考模型（如 GLM-4.x thinking）能看到思考块；最终回答是最后一条气泡；
  老会话打开外观不变；子任务会话同样分轮。

### 13.8 实施记录（2026-10-24）

- `store.rs`：`Out.round/thinking`、`Step.round`（serde default；旧 JSON 反序列化为
  None 走原渲染路径——新增 1 例兼容测试）。全库共 6 处 `Out`/`Step` 字面量补字段
  （含旧模型迁移与前端命令兜底两处容易漏的）。
- `provider.rs`：流解析补 `delta.reasoning_content`（兼容 `reasoning` 方言）→
  `chat://think` 增量 + 随返回值带回；`stream_chat_with_tools` 返回 4 元组。
- `agent.rs`：`RoundNote` / `RunOutcome`（返回值收拢成结构体，字段渐多后比 5 元组
  可读）；`for round in 1..=max_rounds` 显式计轮；非最终轮封口（收 `rounds` +
  `!quiet` 时发 `chat://round`，空叙述不留空气泡）；`round` 经
  `execute_tool_batch` → `record_step` 落进 `Step.round`。
- `chat.rs`：两处 Ok 分支改为「narrations 逐条 Out + 最终 Out（带 usage/thinking/
  round=N+1）」；`build_prior` 不动（它本就回放全部 text Out，叙述天然回流）。
- `tools.rs`：`append_child_turn` 写分轮叙述（子会话检视同样分轮）；失败路径独立成
  `append_child_turn_error`。
- 前端：`api.ts` 类型与 `onThink`/`onRound`；`ChatView` 思考流（与正文同构的
  ref+state 双镜）、封口（本地 patchTurn + 双清）、`renderOut` 思考折叠块
  （原生 details/summary 免状态）、`renderRoundSteps` 按轮内联（复用 renderStep，
  「第 N 轮 · x 次调用 · x.xs」紧凑折叠条）、整块过程区只装无轮次步骤
  （旧数据外观不变）、折叠小窗改取最后一条有内容的 Out。
- 验证：后端 24/24、前端 8/8、`tsc` 0 错误、cargo 0 警告。真机验收见 §13.7
  （需真实模型；思考块需 thinking 型模型如 GLM-4.x / DeepSeek-R1 才有内容）。

### 13.9 实施后修正：三个真机问题（2026-10-24 反馈）

现象：无思考过程；无分轮气泡；步骤仍整块在一起。逐一定位：

1. **步骤轮次断在事件边界**（代码级 bug）：`record_step` 普通模式只发事件，
   载荷没带 `round`——而普通模式的步骤落库是**前端收到事件后写回**的，
   round 丢失 → 全部步骤退回整块折叠区。修复：事件载荷带 `round`，
   前端 `toStep` 透传。**教训：凡「事件 → 前端回写落库」的数据链，
   新增字段必须两端同步，漏一端就静默降级。**
2. **空叙述轮次不可见**（设计盲区）：很多模型中间轮**只发 tool_calls 不说话**，
   没有可封口的文字就没有气泡，该轮步骤也随之不渲染——这一轮像没发生过。
   修复：孤儿轮次（只有步骤没有叙述）的步骤条按轮号**穿插**到正确位置
   （不是堆在末尾，否则第 2 轮会跑到最终答案后面）。
3. **思考内容为零**（服务侧待验证）：`agens.txt` 无任何 thinking 参数记载。
   GLM 系服务需显式 `thinking: {"type":"enabled"}` 才返回 reasoning_content。
   修复：`agent.request_thinking` 配置（默认关；设置 → 工具 → Agent 总控有
   「请求思考过程」开关，改动即存即生效）；
   开启后每轮日志记「思考内容 N 字符」——始终 0 字符 = 服务不支持，
   一看 `quickai.log` 便知。

### 13.10 实施后修正二：思考阶段的空白心跳包（2026-10-24 反馈二）

**现象**（开 thinking 后）：气泡「像在输出回车一样」逐渐拉长；最终答案出来后
上面留一片空白，思考块看起来消失了。

**根因**：agnes 在思考阶段（reasoning_content 流式期间）持续发送**空白 content
心跳包**（`delta.content` 为 `"\n"` 或空串）——正文流把这些空行全部累积，
表现就是气泡逐行拉长；真实正文出来后空行仍留在正文头部，落库未 trim
→「上面一片空白」。而真正的思考块只是气泡顶部一行小号折叠条，被大片空白
淹没，看起来像消失了。

**修复**（三处，同一口径）：

1. 源头：provider 丢弃空串 content 包（纯空白包无法与正文段落换行区分，
   交给 2 处理）；
2. 归一：agent 层每轮把 text/thinking 统一 trim 再封口/落库；
   前端封口与最终产出同步 trim；流式渲染时隐藏头部空白；
3. 可见性：**流式中的气泡其思考块自动展开**（真实思考文字边流边可见），
   封口/收尾后回落为默认折叠，仍可手动展开——「直播时看得见、结束后收起来」。

**回答用户的问题**：流式期间思考与正文在**同一个气泡**里（思考块在气泡内、
正文之下）；该轮封口后思考随该轮产出永久落库，折叠在该轮气泡顶部。

### 13.11 实施后修正三：执行中反馈与收尾轮思考（2026-10-24 反馈三）

**现象一**：写入类工具执行期间界面无任何动态——步骤条要等工具跑完才更新，
长写入期间像卡死。**根因**：start 事件其实即时发了，但步骤条默认收起且头部
文案静态（「第 N 轮 · 1 次调用」），没有「正在干什么」的指示。
**修复**：生成中的轮次若存在未完成步骤（phase=start）——步骤条**自动展开**、
头部显示「**正在执行 {工具名}…**」并带脉冲点动效；工具完成后回落默认收起。
用户手动展开/收起过的（expanded 有值）尊重用户选择，不抢状态。

**现象二**：最后总结那次的思考没显示。**根因**：收尾总结轮（跑满轮数后的
总结，P0 特性）走非流式 `chat_once`，而非流式响应里的 `reasoning_content`
没有解析——代码里就是 `final_thinking: String::new()`，思考直接丢。
**修复**：provider 拆出 `chat_once_ex`（返回正文+思考，`chat_once` 薄包装
保持原签名），收尾轮改用之。顺带加固：onDone 在正文为空但思考有内容的
边界也落最终产出（此前空正文轮的思考会随流式气泡一起消失）。

### 13.12 实施后修正四：执行中误判为全程执行（2026-10-24 反馈四）

§13.11 的执行中判定有 bug：只看「轮内存在 phase=start 的条目」——但前端把
每个事件**追加为独立条目**（start 与 done 是两条，落库时才 merge），执行完的
工具 start 条目仍在 → 整轮所有已完成调用都被判成「正在执行」，条也永远
不回落折叠（用户观察：「全程正在执行、不会自动折叠」）。

**修复**：按工具名配对计数——start +1、done/error −1，**计数为正**才是真在跑；
全部配对完成后 `runningName` 为空 → 头部回到静态文案、条回落默认收起
（用户手动切换过的仍尊重用户）。同工具并行多次（如同批两个 web_fetch）
计数同样成立。

### 13.13 实施后修正五：写入的无声期与参数截断（2026-10-24 反馈五）

**现象一**：write 看不到「正在执行」（spawn_session 反而看得到）。
**根因**：本地写文件是毫秒级，start→done 眨眼而过；用户感到的停顿其实在
工具开始**之前**——模型流式生成巨大写入参数（几千字符在 arguments 里慢慢吐）
+ 审批等待，这两个阶段此前零反馈。
**修复**：provider 在本轮**首个 tool_call 参数增量**到达时发 `chat://toolargs`，
前端显示「正在组织工具调用…」脉冲条（瞬态不落库）；工具开跑（step start）、
轮次封口、收尾、出错时自动清除。

**现象二**：write/edit 容易在 done 阶段失败。**根因**：参数被截断
（Repair::Closed 拒绝）——**请求体从未设过 `max_tokens`**，服务默认输出上限
（常见 4k）会把大 content 的参数流掐断成半截 JSON。
**修复**：`agent.max_output_tokens`（默认 0=不传；设置页有输入框，建议 16384）
+ 路由提示补分块写入纪律（单次 ≤150 行 / 大内容 append 分次 / 改文件优先
edit_file——`write_file` 的 append 模式本就有，工具描述也早有提醒，但模型
需要 system 层面的纪律才稳定遵守）。

**对照 libr 的做法**（回答「libr 里的工具是怎么做的」）：libr 对工具参数是
**执行前校验 + 坏参数自动重采样恢复**（`stream_recovery.rs`，带每会话重试
预算）——参数坏了不回喂错误，直接重新请求一次让模型重出；超大**结果**走
spillover 外溢到文件。QuickAI 现为错误回喂引导模型分块（更省一次请求），
自动重采样列为后续可选增强；结果外溢暂不需要（已有 12000 字符截断）。

### 13.14 实施后修正六：读取分页与工具纪律（2026-10-24 反馈六）

**现象链**：①read_file 每次读 2 万字符被截断，模型反复续读直到读完；
②轮数被读取循环烧光，「准备修改时对话停止」（实为 max_rounds 耗尽触发
收尾总结）；③遇到问题倾向整体重写而非局部修改。

**根因**（①是源头）：read_file 按字符分页（默认 2 万），但上层
`truncate_tool_result`（12000、保头拼尾）会再截一次——模型实际拿到
「头 8400 + 尾 3600」的拼接体，续读 offset 与所见对不上，只能反复试。

**修复**：

1. **read_file 改行号分页**（对标 libr readFile）：offset=起始行（1 起）、
   limit=行数（默认 200 上限 500）、输出带 `行号|` 前缀；自限字符总量
   ≤11000（截在行边界）→ 上层截断**永不触发**，续读位置精确可控；
   search_content 本就输出 `路径:行号`——「grep 定位 → offset 直达 →
   edit_file 局部改」的 libr 工作流闭环打通。
2. **路由纪律**：多个读取同一轮并行发出（read_file 在并行白名单，省轮数）；
   修改纪律——改已有文件一律 edit_file，失败时禁止整体重写，先查因再重试。
3. 单步轮的头部显示 `工具名 · 耗时`（ms 级工具没有可感知的「执行中」窗口，
   完成态直接给出名字与耗时，弥补存在感）。

**关于「直接搬 libr 的工具」**：libr 的工具是嵌在其 MCP builtin server 与
会话/工作空间隔离机制里的 Rust handler，代码不可直接复用；可搬的是设计——
本次的行号分页即为其 readFile 的核心形态，自动重采样（坏参数重出）仍为
后续可选。

### 13.15 实施后修正七：所有 offset 返回同一页（2026-10-24 反馈七）

**现象**：agent 调 read_file，传不同 offset 拿到的内容完全相同。

**根因**：`as_u64()` 只认 JSON 整数——模型（GLM 系常见）常把整数写成
**浮点**（`201.0`）或**字符串**（`"201"`），两者都解析失败 → 静默回落
默认 offset=1 → 每次都返回第一页。分页逻辑本身没有问题，坏在入口。

**修复**：

1. `arg_usize` 宽容解析（int / float 四舍五入 / 数字字符串三者都收，
   带回归测试）；
2. offset 超出行数时的提示带**行/字符双口径**——模型若按旧字符语义传了
   大数，一轮内即可自纠（提示直接告诉它换算口径和 search_content 定位法）。

**教训**：模型填的数值参数一律走宽容解析——同款风险存在于所有用
`as_u64()` 读参数的工具（search_conversations 的 limit 等），
后续顺手统一替换。

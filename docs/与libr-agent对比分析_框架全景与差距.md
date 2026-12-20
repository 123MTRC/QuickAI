# 与 libr-agent 对比分析：框架全景与差距（2026-10-24）

> 应「先对比清楚，看看还有哪些问题和不足」而写。对比基于两边源码实读：
> libr-agent v0.9.27（E:\AI\Ref\libr-agent）与本项目截至 `66bb592` 的全部改造。
> 结论先行：**Agent 执行层两边已基本同档；差距集中在聊天窗口框架（渲染/滚动）
> 与工具层的"精确性机制"**，共识别出 11 项现存问题，按优先级列在 §七。

---

## 一、对比范围

| 层 | 内容 |
|---|---|
| Agent 框架 | 循环结构、状态机、恢复机制、取消/并发 |
| 聊天窗口框架 | 消息数据模型、渲染组件树、滚动管理、流式 UI |
| 工具层 | read/write/edit 语义、参数处理、结果处理、错误处理 |
| 工具调用框架 | 工具下发/路由/执行/并行/审批 |

---

## 二、Agent 框架：已基本同档

| 维度 | libr-agent | QuickAI 现状 | 评估 |
|---|---|---|---|
| 循环结构 | 事件驱动递归（emit→前端执行 LLM→回传→递归） | 单循环 + RunOutcome + 分轮消息流 | 同档；拓扑不同是刻意取舍（§二 of 总方案） |
| 状态机 | Idle/Queued/Busy/Paused/Provisioning/Error + 持久 pending 队列 | 无会话状态机；`cancel` 全局单轮假设 | **libr 明显强**——多轮排队、暂停恢复、崩溃恢复都是它的 |
| 坏输出恢复 | stream_recovery：thinking 循环/文本循环/坏参数/推理预算 4 类，各自重试预算（2/2/2/1 次，坏参数另有 3 次事故上限） | 参数修复分档 + 同签名熔断（3 警告 5 停）+ 收尾总结轮 | **重采样是 libr 独有**；QuickAI 是"错误回喂引导自纠"，省请求但依赖模型听话 |
| 取消/并发 | 会话级取消隔离 + 两段式并发闸门（Active/Suspended 换牌防死锁） | 全局 cancel 父子共享（点停止全停）+ 单个信号量 | QuickAI 的取舍适合单人；libr 为多会话并发而生 |
| 子代理 | spawnSession/messageToSession/check_session 全套 + 谱系 + org 团队 | 同步 spawn_session + 谱系 + 三道闸（P2a） | **异步原语与编排技能（P2b）未做**——这是 agent 层剩下的主要差距 |
| 上下文工程 | stable/volatile 分段 + resume-fit 压缩 + token 预算检查 | hint 稳定/易变排序 + 字符预算触发 + resume-fit 重压（P4） | 同档 |

---

## 三、聊天窗口框架：**差距最大的一层**

### 3.1 消息数据模型

| | libr | QuickAI |
|---|---|---|
| 模型 | 扁平 `Message[]`（role/thinking/text/tool_calls/metadata.toolError），**与 provider 协议同构** | Turn 三层（user/process/outs）+ 分轮字段（round/thinking）——**应用层结构**，与协议不同构 |
| 分组 | `useMessageGrouping` 运行时分组：single / tool_group（一条 assistant 消息 + 其全部调用 + 结果配对）/ tool_error_group（连续失败单独成组醒目）；含孤儿调用的 recovery 墓碑处理 | 渲染期手工交织（outs + 孤儿轮穿插 §13.9），无配对抽象 |

libr 的扁平模型让「一条消息 = 一轮 assistant 输出」天然成立，分组是**纯渲染关注点**；
QuickAI 的 Turn 模型把过程/产出焊在轮里，分轮改造只能靠字段补丁（round/thinking），
每加一种呈现维度就要动一次数据模型——这是这一层反复出 bug 的结构性原因。

### 3.2 渲染与滚动（**直接解释本次 UI 错乱反馈**）

| | libr | QuickAI |
|---|---|---|
| 列表 | **react-virtuoso 虚拟化**：分组键、`increaseViewportBy {top:640, bottom:960}` 预渲染缓冲、历史向上翻页加载 | 裸 `overflow-y: auto` div，全部 DOM 常驻 |
| 滚动控制 | ScrollerContext + `overflowAnchor: 'none'`（禁浏览器滚动锚定，防流式插入内容时视口跳动）+ `isPinnedToBottom` 视觉阈值判定 + 滚动状态日志 | 手动 `scrollTop = scrollHeight` 赋值 + `atBottom<48px` 判定 |
| 嵌套滚动 | 虚拟化 + overflowAnchor 从根上规避了「外层列表 vs 内层长文本」的滚轮冲突 | 思考块 `max-height:40vh` 内滚 + 步骤条内滚 + 外层列表滚——**三层嵌套滚动无任何协调** |
| 长会话 | 虚拟化，万条消息恒定内存 | DOM 无限增长（长会话 + 分轮气泡数 × 每轮含 details/折叠条，节点数暴涨） |

**本次「气泡/滚轮/文字错乱、切会话恢复」的根因判断**：流式期间每 token 触发
re-render + `scrollTop` 强制赋值，与浏览器滚动锚定（overflowAnchor 默认）、
嵌套滚动区、大 DOM 重组（封口/折叠条插入）三方打架；切会话重挂载重建 DOM
所以"恢复"。这不是单点 bug，是滚动架构缺位。

### 3.3 流式与状态呈现

| | libr | QuickAI |
|---|---|---|
| thinking | Message.thinking + thinkingTime，AgentMessageRenderer 统一渲染（与正文/工具同管线） | chat://think 独立通道 + details 折叠 + live 自动展开（§13.10） | 功能对齐，实现更绕 |
| 工具状态 | AgentToolCallGroup：**状态徽章**（running/success/error 计数）、simple/expanded 双模式、结果配对 map | 步骤条头部「正在执行 X…/工具名·耗时」+ 配对计数（§13.12） | 功能对齐 |
| 规划 | AgentPlanningPanel 独立面板 + 事件流 | 计划卡（滚动区外常驻）+ 继续/放弃 | 功能对齐，形态不同 |

---

## 四、工具层：libr 有三件"精确性机制"我们没有

### 4.1 readFile / edit 的精确寻址（libr 最亮眼的设计）

- **行锚（line anchors）**：readFile 可输出 `42:a31f2c` 格式（行号 + 该行内容的
  6 位 hash）；edit_line 的 `start`/`end` 参数**必须**引用这种锚——编辑时先验证
  行内容 hash 还匹配，**行变了就拒绝**。彻底消灭"行号漂移改错行"。
- readFile 的 offset 支持**负数**（从文件尾倒数）、响应带
  `displayed_start/end_line + next_start_line + suggested_end_line`（续读建议直接算好）。
- QuickAI 现状：行号分页已对齐（§13.14），但 edit_file 是纯 old/new 字符串替换——
  靠 old_string 唯一性保正确，无内容锚验证。

### 4.2 参数处理哲学：严格 + 引导错误 vs 宽容解析

- libr：**严格类型**（offset 非整数直接报错），但配 error_guidance 框架——
  错误分类（ErrorCategory）+ 修复指引原文（"Use an integer like {\"offset\": 10}"）。
  模型一轮即可自纠，且错误可统计。
- QuickAI：宽容解析（arg_usize 三形态都收，§13.15）。**两种哲学都成立**；
  QuickAI 的隐患是宽容掩盖了模型的真实错误形态（没统计数据），libr 的指引错误
  值得借鉴：重要参数（路径/模式）报错时带"正确示例"。

### 4.3 结果与失败处理

| | libr | QuickAI |
|---|---|---|
| 大结果 | **spillover**：>16KB 外溢到 `.libragent/tool-results/` 文件，内联只留预览（4-256KB 可调），非文本探测（控制字符比 15%），完整行截断 | truncate_tool_result 12000 字符保头拼尾（曾造成分页灾难，已由 read_file 自限规避） |
| 坏参数 | 分类（截断/非法）→ 自动重采样（预算 2 次 + 3 次事故上限） | 分档修复 + 写入拒绝 + 错误回喂 |
| 写入验证 | append 后**读回预览**（尾部行 + hash 连续性验证），create 撞名自动分配 `stem-N.ext` | 写完即返回路径，无读回验证 |

---

## 五、工具调用框架：互有胜负

| 维度 | libr | QuickAI | 评估 |
|---|---|---|---|
| 下发 | 每 assistant 配置过滤 + 全量收集 | 意图路由裁剪 + ALWAYS_TOOLS 兜底 + 记忆门控 | QuickAI 的路由更省 token 但有裁剪风险（§8.7 教训）；libr 无路由 |
| 注册表 | BUILTIN_SERVICE_REGISTRY + 编译期不变量测试 | builtin_tools + run_builtin + router 三处登记 + 防回归测试 | 同档（不变量测试思路正是从 libr 搬的） |
| 并行 | 顺序执行（防写竞态） | 并行安全白名单 + join_all 保序（读/查询/委派并行，写串行） | **QuickAI 更细**（libr 全串行） |
| 审批 | ExecutionMode 三档 + oneshot 挂起 + HTTP 外部审批 | 逐工具审批开关 + 120s 兜底拒绝 | 同档 |
| 熔断 | 三档（警告→自然恢复→硬断） | 同签名 3 警 5 停 + 写入修复分档 | 同档 |

---

## 六、QuickAI 不输或领先的点

1. **循环内防御**：参数修复四档、幻觉工具回喂、附件覆盖假 URL、同 prompt 生图去重——细节密度高于 libr
2. **并行工具执行**（libr 全串行）
3. **意图路由省 token**（libr 无路由，全量下发）
4. **插件 sidecar 架构**：工具实现完全在插件侧、核心零专属分支（libr 工具全内置）
5. **计划卡的继续/放弃闭环**（libr 规划面板无显式放弃按钮）
6. 便携版 / 图床 / 多能力槽——产品维度超出 libr 范围

---

## 七、现存问题清单（按优先级）

| # | 问题 | 根因 | 修复方向 | 量级 |
|---|---|---|---|---|
| **1** | **UI 滚动/渲染错乱**（本次反馈：气泡滚轮文字错乱，切会话恢复） | 无滚动架构：裸滚动 + 强制 scrollTop + 三层嵌套滚动 + 无虚拟化 + DOM 无限增长（§3.2） | `overflowAnchor:'none'` + pin 阈值判定替代 scrollTop 赋值 + 思考/步骤内滚限一层；长会话考虑虚拟化（react-virtuoso 或先 content-visibility） | **大**（架构级） |
| **2** | **旧会话 read_file 偏移全返回同内容**（本次反馈；新会话正常） | 旧会话的叙述回放里带着模型自己"按字符续读"的先例，它沿用字符语义传大 offset → 反复收到同一条超范围提示 | 兼容垫片：offset 超行数但 ≤ 字符总数时**自动换算**为对应行号继续读（返回里注明已换算） | 小 |
| **3** | write/edit done 阶段偶发失败（参数截断） | 服务端输出上限掐断大参数 | ✅ **已实施**（§11.1）：坏参数自动重采样（同轮重请求不耗轮数，预算 2 次/事故上限 3，超限回落错误回喂） | 中 |
| **4** | 事件协议无会话 id；步骤落库靠前端回写 | 历史设计（单会话假设） | ✅ **已实施**（§11.2）：agent 步骤后端直写（record_step 双写，收尾 save_all 落盘），事件载荷带 conversation_id，前端 agent 步骤停写 | 中 |
| **5** | 消息模型与协议不同构，呈现维度扩张要动数据模型 | Turn 三层是应用层结构 | 远期：向扁平 Message+ 渲染分组靠拢（大手术，观察 #1 修复后是否仍痛） | 大（暂缓） |
| **6** | 无会话状态机：排队/暂停恢复/崩溃恢复缺失 | 单轮假设 | P2b 顺带（会话级状态 + pending 队列） | 大 |
| **7** | 子会话仅同步、无媒体；异步 spawn/续话/编排技能未做 | P2a 范围取舍 | P2b | 大 |
| **8** | edit_file 无内容锚验证（改错行风险） | old/new 唯一性靠模型 | **不做**（§15.1）：old_string 匹配本身防错行；行锚核心价值是检测外部并发修改，个人桌面场景收益极低 | 中 |
| **9** | 路由命中会裁掉插件工具（如 web_search） | 既有激进裁剪设计 | ✅ **已实施**（§13）：裁剪规则改按来源分支——插件工具豁免（routing_keeps 纯函数+测试） | 小 |
| **10** | 大结果无外溢（超 12000 直接拼头尾） | 现设计 | ✅ **已实施**（§15）：truncate_tool_result 改为外溢——完整内容写 `<data_dir>/tool-results/`，回喂 8000 字符预览 + 路径，模型用 read_file 按行取回；写不进退回老截断 | 中 |
| **11** | 宽容解析无统计（掩盖模型错误形态） | §13.15 取舍 | ✅ **已实施**（§13）：arg_usize_logged 非规范形态逐笔日志（read_file 的 offset/limit） | 小 |

## 八、建议路线

1. **先修 #2（小）与 #1（滚动架构）**——#1 是当前体验的最大杀手，且是架构债；
2. **#3 重采样 + #4 事件 conv_id**——稳定性收口；
3. **P2b（异步 spawn/编排技能）**——agent 能力补完；
4. **#8 行锚 edit、#10 spillover**——工具精确性，等真实错误率数据再决定；
5. **#5 消息模型重构**——除非 #1 修完仍痛，否则不动（收益/风险比最差）。

---

## 九、修复设计：#2 偏移兼容垫片 + #1 滚动架构（2026-10-24）

### 9.1 #2 偏移兼容垫片（read_file）

**行为**：offset 超出行数但 ≤ 字符总数时，判定为旧字符语义残留（旧会话的叙述
回放诱导模型沿用），**自动换算**为对应行号继续读，返回开头注明
「已按字符位置换算为第 N 行」。超出行数也超出字符数才走超范围提示。
一行自纠都省掉，旧会话立即恢复可用。

### 9.2 #1 滚动架构（v1：不动数据模型，先立滚动纪律）

对齐 libr 的四个关键件（虚拟化暂缓——先看纪律修复后是否仍痛）：

1. **`overflow-anchor: none`**（.messages）：禁用浏览器滚动锚定——流式插入
   内容时浏览器自行调整 scrollTop，与我们的显式赋值打架，是错乱主嫌；
2. **rAF 合流自动滚动**：每个 token/步骤都直接 `scrollTop = scrollHeight`
   改为 requestAnimationFrame 合流，且仅 pin 住（atBottom）时执行——
   消除高频强制布局；
3. **内层滚动隔离**：think-body / 过程体 / 记忆列表加
   `overscroll-behavior: contain`，滚到头不再链式甩给外层；
4. **content-visibility 轻量虚拟化**：非生成中的历史 turn 块
   `content-visibility: auto` + `contain-intrinsic-size: auto 240px`——
   离屏内容跳过渲染，长会话 DOM 成本骤降，且 auto 语义用上次实际尺寸
   防滚动条跳动。

验证：长会话流式生成期间不再出现视口跳动/文字错乱；滚轮在思考块内滚到
尽头行为正常；长会话滚动流畅度明显改善。

---

## 十、#1/#2 修复已撤回（2026-10-24 真机否决）

§9.1/§9.2 的两项实施（`b6242e4`）经真机测试**整体撤回**（`2e3af4d`）：

- **滚动架构 v1 反而更差**：出现跳跃式滚动、滚动中间位置被跳过——
  `content-visibility` 的估算占位与实际尺寸差导致快速滚动时位置跳变，
  `overflow-anchor: none` 去掉锚定后又没有配套的 pin 机制，历史阅读体验劣化。
- **用户判断：原始「错乱」更像渲染问题而非滚动架构问题**——此前的
  根因诊断（浏览器滚动锚定打架）被真机否决，#1 的根因**待重新调查**
  （方向：WebView2 渲染/DOM 结构，需复现步骤后再定位，不再先验套 libr 方案）。

教训留档：**对齐成熟方案前先确认根因一致**——libr 的滚动架构服务于
虚拟化列表的前提，我们没有虚拟化，单搬 overflow-anchor/content-visibility
等于只取其表。#2 垫片一并撤回，待 #1 重新定性后一并重新设计。

---

## 十一、修复设计：#3 自动重采样 + #4 步骤直写（2026-10-24）

### 11.1 #3 坏参数自动重采样（对标 libr stream_recovery 的 BadToolArgs）

**触发判定**（一轮的工具调用里任一命中即「坏」）：
- `Repair::Failed && 非空参`（怎么修都修不好）；
- `Repair::Closed && 写入类工具`（补全才可用、会被拒绝执行的那类）。

**行为**：丢弃这轮响应（assistant 消息不进上下文），追加一条轻提示
（user 角色：「上次工具调用参数在传输中损坏已丢弃，请重发；大内容分多次
小段写入」），**同一轮次内重新请求**（不消耗 max_rounds 轮数）。

**预算**（对齐 libr 的常数）：每次事故最多重采 2 次；整个对话事故上限 3 次
（超过后回落到现行「错误回喂」路径，不再重采）。逐次写日志。

**收益**：坏参数从「浪费一轮工具往返 + 依赖模型读懂指引」变为
「一次重请求」——与 max_tokens 上限、分块纪律互补（那两个防发生，这个兜发生）。

### 11.2 #4 步骤后端直写 + 事件带会话 id

**现状问题**：agent 步骤的落库链是「后端发事件 → 前端组装 Step → 调
append_step 命令写回」——§13.9 的 round 丢失正是断在这条链上（凡两端同步
的链路，加字段漏一端就静默降级）。

**改造**：
- `run_conversation` 增加 `turn_id: Option<&str>`（send_message / regenerate
  传真实值；spawn 子会话传 None——quiet 路径本来就在后端攒步骤）；
- `record_step` 非 quiet 分支改为**双写**：照发 `step://event`（前端实时显示）
  同时把同一份 Step 追加进 `state.conversations` 对应轮的 process.steps
  （**不逐条落盘**——send_message 收尾的 save_all 自然覆盖）；
- 事件载荷补 `conversation_id`（record_step 各调用点都有 ctx.conv_id），
  前端暂不消费，为多会话并发铺路；
- 前端 `pushStep` **不再对 agent 来源的步骤调 appendStep**（本地显示保留）；
  manual 链路（生图/生视频）的步骤仍走前端回写——它的发射点在
  commands_media，不在 record_step 管辖内，后续再收。

**验收**：重开会话，agent 步骤（含 round/thinking 归属）完整在库；
前端断点不再影响步骤持久化。

---

## 十二、#3/#4 实施记录（2026-10-24）

- **#3 重采样**：`needs_resample` 纯函数判定（Failed 非空参 / 写入类 Closed，
  带测试）；轮循环内层 `loop` 同轮重请求，不消耗 max_rounds、损坏响应不进
  上下文；预算 2 次/事故、事故上限 3（对齐 libr 常数），逐次日志。
  quiet 子会话同样生效（chat_once 路径参数修复同构）。
- **#4 步骤直写**：`run_conversation` + `turn_id`（send/regenerate 传真实值、
  子会话 None）；`record_step` 单份 Step 构造双去路（quiet 内存收集 /
  普通直接 append 进对应轮 + 照发事件）；事件载荷补 `conversation_id`；
  前端 agent 步骤不再回写（manual 链路维持回写，其发射点在 commands_media，
  后续再收编）。**「事件→前端回写」这条两端同步链从根上退役**——§13.9
  那类静默降级不可能再发生在步骤上。
- 验证：后端 26/26（新增重采样判定测试）、前端 8/8、tsc 0、cargo 0 警告。
  真机验收：多步任务后重开会话，各轮步骤（含归属）完整在库且分轮内联正常。

---

## 十三、#9/#11 实施记录（2026-10-24）

- **#9**：裁剪规则抽为 `routing_keeps` 纯函数——内置按意图白名单，**插件一律
  保留**（路由表是静态内置名单，裁插件等于「搜一下」命中文件定位后联网消失）。
  带测试（插件工具空白名单下也保留）。
- **#11**：`arg_usize_logged`——解析成功但原始形态非 JSON 整数（200.0/"200"）
  时逐笔 log。先攒真实数据，再决定推广全工具还是转 libr 式严格+引导错误。

## 十四、P2b 设计：异步子代理原语与编排技能（评审稿，2026-10-24）

### 14.1 子会话注册表与生命周期

`AppState` 增 `spawns: Mutex<HashMap<String /*child_id*/, SpawnEntry>>`：

```rust
struct SpawnEntry { status: SpawnStatus, title: String, parent: String,
                    done: Arc<tokio::sync::Notify> }
enum SpawnStatus { Running, Done(String /*最终文本*/), Failed(String) }
```

- 同步 spawn（现状）也走注册表（先登记 Running，完成置 Done）——统一状态源；
- 注册表只在内存（重启后子会话记录仍在库，状态视为 Done——从 Turn 产出重建）。

### 14.2 spawn_session 增 `wait` 参数 + 新工具 check_session

- `wait` 缺省 true（现状语义）；false = 登记后**立即返回** child_id + 标题，
  父会话可继续其它调用（典型：同批多个异步 spawn = 真并行扇出）。
- `check_session(id, wait?, timeout_secs?)`：查状态；wait=true 挂在 `Notify`
  上等完成（不占并发闸——闸由子会话自身持有）；返回 Running / 最终文本 /
  失败原因。超时返回 Running（模型可再 check 或继续别的）。

### 14.3 新工具 message_to_session（续话）

- `(id, text, reset?)`：往已有子会话追加一条用户消息再跑一轮。
  **上下文从子会话的 Turn 记录重建**（chat.rs::build_prior 同款）+ 新消息
  → `spawn_conversation_task` 复用（ quiet 通道现成）。reset=true 清子会话
  轮次（保留会话外壳）——对齐 libr messageToSession 的 reset 语义。
- 深度闸沿用（续话不加深）；结果与状态进注册表。

### 14.4 事件与前端

- 新事件 `child://state {conversation_id, status}`（spawn 完成时发）；
- 子任务折叠区每行加状态徽章（运行中脉冲 / ✓ / ✗），child://state 驱动刷新。

### 14.5 编排技能资产

libr 的 pipeline / hub-spoke SKILL.md（MIT）改编为两个示例技能，放
`docs/skills-examples/`（技能是用户数据，不写入 data_dir；文档说明导入方法）：
- `pipeline`：拆段 → 同批异步 spawn(wait=false) → 逐个 check 汇总；
- `hub-spoke`：协调者分析 → 专家子会话各答一域 → 汇合对比。

### 14.6 验收

- 「同时调研 A/B/C，各自 200 字，最后合并」：过程区一批 3 个异步 spawn →
  3 个 check（或一个 check 轮流等）→ 合并结论；子任务区三个徽章渐次变 ✓；
- message_to_session：让子会话基于其上一轮结果补充分析（能看到其历史）；
- 回退：三个原语不进 ALWAYS 白名单之外的新机制，移除工具即回退。

### 14.7 实施记录（2026-10-24）

- `agent.rs`：`SpawnStatus/SpawnEntry`（Notify 唤醒 + 标签）。
- `lib.rs`：`AppState.spawns: Arc<Mutex<HashMap<String, Arc<SpawnEntry>>>>`（内存注册表）。
- `tools.rs`：
  - `spawn_session` 增加 `wait` 参数（false=异步派发，立即返回 id）；
    注册表登记 Running → 后台任务完成后置状态、Notify 唤醒、发 child://state；
  - `check_session(id, wait?, timeout_secs?)`：查询/等待（Notify 标准用法先订阅再查），
    超时返回运行中；重启后从子会话产出推断状态；
  - `message_to_session(id, text, reset?)`：给**本会话直接子会话**追加指令再跑一轮
    （build_prior 重建上下文；reset 清记录保留外壳）。
  - `append_child_turn/_error` 改自由函数（后台任务无 BuiltinCtx，只有 AppHandle）。
- `events.rs`：`emit_child_state` → `child://state {conversation_id, state}`。
- `router.rs`：`check_session` / `message_to_session` 进 ALWAYS_TOOLS + 测试同步。
- 前端：`api.ts` 的 `onChildState`；`ConversationPanel` 子任务行加状态徽章
  （running 脉冲点 / done ✓ / failed ✗）。
- `docs/skills-examples/`：pipeline / hub-spoke 两个 SKILL.md（从 libr 的 MIT 资产
  改编，教模型用 spawn(wait=false) + check + message_to_session）。
- 验证：后端 27/27、前端 8/8、tsc 0、cargo 0 警告。

---

## 十五、修复设计：#10 大结果 spillover（2026-10-24）

### 问题

`truncate_tool_result`（12000 字符默认）对超长结果做「保头拼尾」——中间内容
**静默丢失**，模型不知道丢了什么、也没有渠道取回。read_file 已自限行号分页
（§13.14），但 **web_fetch 抓大页面、generate_* 返回长确认文本**仍会触发。

### 方案（对标 libr spillover，简化版）

超限时**不再截断丢中间**，改为：

1. **完整内容写入文件**：`<data_dir>/tool-results/<工具名>-<时间戳>.txt`
   （自动创建目录；文件名 sanitize）；
2. **回喂给模型**：前 8000 字符预览 + 外溢说明 + 文件路径——告诉模型
   「完整内容在哪、可用 read_file 读取」；
3. **0 = 不限** 的配置不变（0 时永不外溢）。

与 libr 的差异：libr 的 spillover 可配 inline limit（4KB-256KB）且探测非文本
（控制字符比）；QuickAI 简化为固定预览 8000 字符（已足够模型判断内容性质），
非文本探测暂不做（web_fetch 返回的是纯文本）。

### 15.1 #8 行锚编辑评估结论

**不做**。edit_file 的 old_string 精确匹配本身已是防错行机制（找不到即失败，
不会改错行）；行锚的核心价值是「检测文件在上次读和这次改之间被外部改动」，
对个人桌面助手场景（模型是唯一写入方）收益极低。如果将来出现多人协作场景
再评估。

### 15.2 实施要点

- `truncate_tool_result` 改签名：`(app, s, max, tool_name) -> String`
  超限时走外溢路径（需 AppHandle 写文件）；
- `finalize_tool_result` 调用处传 `name`（已有）；
- 文件清理：不自动清（外溢文件在 data_dir 下，用户可整目录删）。

### 15.3 实施记录（2026-10-24）

`truncate_tool_result` 重写：签名加 `(app, tool_name)`；超限时完整内容写入
`<data_dir>/tool-results/<工具名>-<时间戳>.txt`，回喂 8000 字符预览 +
外溢说明 + 相对路径；写不进去退回老截断（spillover 是优化不是硬依赖）。
外溢文件不自动清（用户可整目录删）。后端 27/27、cargo 0 警告。

---

## 十六、真机反馈修复：429 退避 / 子任务清理 / 切换会话（2026-10-24）

### 16.1 429 Too Many Requests

**根因**：provider 现有退避是**线性**（500ms×attempt），最多 3 次——异步 spawn
3 个子代理 + 父会话同时发请求，4 路并发打同一个 API，线性退避根本压不住。

**修复**：
- 退避改**指数 + 抖动**：`base × 2^(attempt-1) × (0.75~1.25 随机)`，对齐 libr；
- 429 专项 MAX_ATTEMPTS 提到 5（503 保持 3）；
- **全局请求间距**：所有 LLM 请求共享一个全局间隔闸（300ms），防多点同时开火。

### 16.2 子任务清理

**根因**：delete_conversation 只删自己（`retain(|x| x.id != id)`）——子会话
全部变孤儿堆积；也没有批量清理入口。

**修复**：
- **级联删除**：删父会话时同时删全部子会话（parent_id 匹配）；
- **清理已完成**：子任务折叠区头部加「清理已完成」按钮——删除注册表非 Running
  的子会话（正在跑的不删）。

### 16.3 切换会话导致生成停止（表象）

**诊断**：后端 `tauri::async_runtime::spawn` 的生成任务**独立于前端**——切走后
它继续跑、结果照样写库。真正丢失的是：
1. 流式视图：ChatView 卸载时事件监听器被清除，切回来 activeTurnIdRef=null，
   正在到达的 chunk 无人接（**显示断**）；
2. 刷新触发：生成完成的 `chat://done` 事件无人消费 → App 不 refresh →
   切回来看到的是旧数据（**数据不丢但不刷新**）。

**修复（v1 处理数据不丢 + 自动刷新；流式跨切面留待架构层修复）**：
- App.tsx 订阅 `chat://done` / `chat://error` / `child://state`——无论当前在
  哪个会话，生成完成/子任务状态变化都触发 refresh，切回来即看到最新结果。

### 16.4 在途并发闸 + Retry-After（429 的治本修复）

**再诊断**：§16.1 的 300ms 间距只错开**发起时刻**——流式请求一跑几十秒，
父会话 + 3 子代理仍有 4 个请求**同时在途**。免费 API 的并发上限（常见 1-2）
按「同时在途数」限流，间距闸压不住。

**修复**：

1. **在途并发闸**：全局 `Semaphore`（`max_concurrent_llm`，默认 2，可配 1），
   所有 LLM 请求（流式/非流式）**整个请求期间持有许可**——含全部重试，
   释放前别的请求进不来。真正的「同时最多 N 个在途」。
   实现：provider 内 `OnceLock<Arc<Semaphore>>` + `llm_acquire()`（取得许可
   后再做 300ms 间距，突发释放也错峰）；lib.rs 启动时用配置初始化。
   改动后重启生效。
2. **尊重 Retry-After**：429 响应若带该头（免费 API 常见），退避直接用它
   （封顶 60s），不再自算指数——服务端说等多久就等多久。
3. 设置页工具页新增「并发 LLM 请求数」输入（1=完全串行，免费 API 建议 1）。

### 16.5 实施记录（2026-10-24）

- `provider.rs`：`LLM_GATE`（OnceLock<Semaphore>，启动时按配置初始化）+
  `llm_acquire()`（取得许可后 300ms 间距）；`stream_chat_with_tools` /
  `chat_once` 请求全程持闸（含重试）；429 分支优先读 `Retry-After` 头
  （封顶 60s）。`llm_request_spacing` 转 private 仅供闸内调用。
- `config.rs`：`agent.max_concurrent_llm`（默认 2；设置页输入框，
  **改动重启生效**）。
- `lib.rs`：setup 里 `init_llm_gate(cfg.agent.max_concurrent_llm)`。
- 验证：后端 27/27、前端 8/8、tsc 0、cargo 0 警告。

### 16.6 实施后修正：429 真因是速率而非并发（用户纠正，2026-10-24）

**纠正**：§16.4 把 429 归因到「父会话 + 子代理多路并发」是**误诊**——用户从未
使用子代理，429 在单会话纯父链路就触发。单会话在途永远只有 1 个，
在途并发闸对此**无效**。

**真因**：**请求速率**。单会话的请求全是背靠背零间隔连发：
路由辅助请求（关键词未命中时）→ 主请求 → 毫秒级工具完成 → 下一轮请求 →
跑满收尾总结 → 会话压缩。免费 API 的 RPM 限额被这种连发迅速烧穿；
且被 429 退避成功一次后，下一个请求 300ms 后照常发出——**反复撞墙**。

**修复：自适应全局间距**（无配置，系统自调谐）：

- `MIN_GAP_MS`（AtomicU64，初始 300）；
- **429 记疼**：任意请求（流式/chat_once 两族）遇 429 → 全局间距抬到
  本次退避时长或 Retry-After（封顶 10s）——下一个请求（哪怕属于新一轮）
  自动被拉开；
- **成功减半**：任何 200 → 间距减半回落至 300ms——API 扛得住就自动提速。

效果曲线：连发触限 → 间距自动拉长到秒级 → 稳定通过 → 逐步回落到快车道。
对付费 API 零影响（永远不触发惩罚，间距保持 300ms）。

**教训**：诊断限流问题先问「在途并发还是请求速率」——单会话串行链路的
429 永远是速率问题；§16.4 的在途闸仅对 spawn 并发有效（保留，无害）。

### 16.7 实施后修正：read_file 别名参数（2026-10-24 反馈八）

**现象**：同一轮两个 read_file（start_line=200/250、640/739），返回完全相同的
第 1-200 行。

**真凶**（粘贴暴露）：模型按其它工具的惯例传了 **`start_line` / `end_line`**
（还是字符串数字），而 read_file 只认 `offset` / `limit`——**未知参数被静默
忽略，两次都回落默认 1/200**。模型行为完全正确（两次范围不同），是工具不认识
它的参数。此前两轮修的是「数值解析」（200.0/"200"）与「行号语义」，这次是
第三层：**参数名本身对不上**。

**修复**：

1. `parse_read_range`（纯函数 + 测试）：`start_line` ≡ offset；
   `end_line`（含端点）换算 limit = end_line - offset + 1；limit 显式给出时
   优先于 end_line；
2. schema 补两个别名字段（模型看得到它们是合法参数）；
3. 别名使用时 log 一笔（§11 统计延续）。

**教训（三层参数防御的最后一层）**：模型会把它训练数据里常见的 schema 惯例
套到你的工具上（start_line/end_line 是编辑器类工具的通用命名）。防御顺序：
数值宽容（§13.15）→ 语义换算（§13.14 字符→行）→ **命名别名（本次）**。
schema 里显式列出别名是让模型「看得到合法拼法」，比事后纠错更省往返。

### 16.8 实施后修正：同轮相同调用连发（2026-10-24 反馈九）

**现象**：一轮里 3 个完全相同的 `read_file {"path": "snake_game.html"}`。

**为什么模型会这么干**（三个因素叠加）：
1. 该会话的上下文里带着此前「同页 bug」的历史——模型在上下文内学到
   「一次读可能不够」，倾向于多发几次碰运气；
2. §13.14 我们加的纪律「多个要读的文件同一轮一起发出」被模型**过度泛化**
   到同一个文件上；
3. 中等强度模型的常见毛病：并行工具调用霰弹枪化。

**实际伤害**：3 × 200 行相同结果灌进上下文（≈30KB 纯重复），挤占预算、
干扰后续判断。本地读本身 0ms，伤害全在上下文。

**修复（批内去重，§16.8）**：
- `dedupable_tool`：写入类/媒体类不去重（顺序语义/已有去重），其余全去重；
- 签名 = 工具名 + 规整后参数；同批第二个起不执行，回喂
  「与本轮此前的相同调用重复，未重复执行；结果同上」；
- 两条路径（并行/串行）都生效；重复调用不发 start（界面不空转）、
  done 带 repeat 标记；不污染熔断签名（重复不进 finalize）；
- 路由纪律收紧：「同一个文件一轮只读一次，要更多用 offset 分页续读」。
- 测试：dedupable_tool 范围（读/查询/插件可去重，写入/媒体排除）。

### 16.9 实施后修正：模型从不使用 offset（2026-10-24 反馈十）

**现象**：每轮都是 `read_file(path)` 裸调，结果截断提示「继续读传 offset=N」，
下一轮还是裸调——循环撞同一页。

**为什么指引失效**（三层）：① 续读指令埋在 200 行（≈11KB）内容的**末尾**，
弱模型「迷失在中段」根本看不到；② schema 里 offset 非必填（required 只有
path），裸调永远合法；③ 弱模型对分页指引的服从性本来就低。

**修复**（不再依赖模型听话，让工具在模型犯蠢时也能做对——与 libr 的
suggested_end_line 同哲学）：

1. **顶部指引**：截断时把「文件共 N 行；本次第 X-Y 行。续读：offset=Z」放到
   结果**最前面**——开头指令的服从率远高于末尾；
2. **自动续读**：同一会话内对同一文件的**无 offset 重复读取**，自动从上次
   停止处继续（`AppState.read_pages` 按 conv_id|路径 记 mtime+下一行号；
   文件 mtime 变了重置；读到末尾清除），并在结果头注明「已自动从第 N 行
   继续；重读开头传 offset=1」。模型的愚蠢重复从此变成有效分页——
   每次裸调前进 200 行，循环撞墙变成顺序翻页。

实现注意：fs::Metadata 的 mtime 提前取（尾部 `meta` 字符串会遮蔽变量名）；
位置表按会话隔离（conv_id 入 key），跨会话不串。


### 16.10 实施后修正：「路径越界」误判——Windows verbatim 前缀（2026-10-24 反馈十一）

**现象**：路径明明对（read_file 用同一绝对路径读成功），edit_file 却报
「路径越界（绝对路径不在当前工作空间内）」。

**真凶（Windows 经典坑）**：`Path::canonicalize` 在 Windows 返回带
**verbatim 前缀**的路径（`\\\\?\\D:\\AI\\RWKV`），而模型传的是普通绝对路径
（`D:\\AI\\RWKV\\snake_game.html`——正是 read_file 结果尾注里显示并被它照抄的）。
`Path::starts_with` 按组件比较，`\\\\?D:` 与 `D:` 是不同前缀组件 → **永远
false → 所有绝对路径都被判越界**。read 宽松（guard_path 允许任意绝对路径读）、
edit 严格（resolve_within 工作空间边界），所以「读得了、改不了」。

**修复**（`file_io.rs`）：

1. `normalize_path`：剥掉 `\\\\?` / `\\\\?UNC` 前缀（canonicalize 的
   root 与 ensure_within 的 canonicalize 结果都过一遍）；
2. `within_root`：Windows 下大小写不敏感（NTFS 不区分大小写）+ **分隔符归一**
   （模型路径被我们转成了正斜杠，根是反斜杠——测试当场抓到这个残余）+ 边界
   对齐（防 `RWKV2` 匹配 `RWKV`）；
3. 越界报错带上双方路径与出路指引（切工作空间 / 用相对路径）。

**测试**（4 例，含回归）：工作空间内绝对路径接受（修复前必挂）、
工作空间外拒绝（护栏不放松）、Windows 大小写不敏感、`..` 逃逸仍拦。
后端 33/33、cargo 0 警告。

---

## 十七、工具搬运：scratchpad / think / run_command（2026-10-25，✅ 已按 §四确认形态实施）

libr 16 个内建服务盘点后的搬运清单（详见本轮盘点）：

| 工具 | 来源 | 设计 |
|---|---|---|
| `scratch` | scratchpad（6 件合一） | action 参数（add/list/update/delete/clear）；**会话隔离**（`<data_dir>/scratchpad/<conv_id>.json`）；上限 10 条、单条 2000 字符。用途：agent 在长任务/压缩前把关键中间发现（路径/ID/结论）落便签，压缩丢上下文也不丢发现 |
| `think` | scratchpad 的 think | 无副作用显式思考：非思考型模型的推理外化出口；返回确认即可 |
| `run_command` | workspace 的 code_execution/terminal | 命令执行（编译/测试/git）——编码 agent 最大缺口。护栏：cwd 锁工作空间内（resolve_within）、超时默认 60s 上限 300、输出走 truncate/spillover、**强制审批**（default_requires_approval）、`chcp 65001` 强制 UTF-8 输出（中文 Windows GBK 问题，零依赖方案）、CREATE_NO_WINDOW 防弹窗。v1 无持久 shell（一次性 cmd /C） |

不搬：desktop（电脑控制，高风险大工程）、browser（插件领地）、knowledge（等知识库线）、
scheduled_task（大特性）、app_control/ui（libr 自家 UI 专用）、history/playbook（已有对应）。

### 17.1 验收

- scratch：add→list 往返、10 条上限、clear；跨轮（同会话）可读（落盘）；
- run_command：审批弹窗默认开；`git status` 类命令返回输出；超时杀进程；
  工作空间外 cwd 拒绝；乱码缓解（chcp）。
- 工具数：19 → 22（可见）。

### 16.11 增补：轮内预检压缩（用户提出，对齐 libr preflight compaction，2026-10-25）

**差距确认**：QuickAI 的压缩只发生在**整轮结束后**（maybe_compress 压历史
轮次）；而**单轮 agent 任务内部**（多轮工具循环）的消息只增不减——大工具
结果一路累积。libr 在每轮请求前做 token 预检，超预算就地压缩当前任务的
过程消息再继续。

**设计**：

- 触发：每轮请求前估算全部在途消息（estimate_tokens 逐条求和）>
  `agent.context_budget_chars`（复用 P4 配置）；
- 切分（`plan_compact_split` 纯函数）：保留 `[system, 首条 user（任务原文）]`
  为头；其余按「非 tool 消息开新组，tool 结果附属于前组」分组——**组边界
  永不切开 tool_calls/tool 配对**（OpenAI 协议硬约束）；保留末尾 2 组原文，
  中间整段压缩；
- 摘要：chat_once_ex（过闸/限速），提示词强制保留文件路径与行号、关键数值、
  结论、未完成事项；失败则跳过本次（不打断任务）；
- 中段 <800 tokens 不值得压；可多次触发（每轮重估）；
- 可观测：record_step 记 `compact` 步骤（前端过程区可见）+ 日志。

### 16.11 实施记录（2026-10-25）

- `agent.rs`：`CompactSplit` / `plan_compact_split`（纯函数：组边界 = 非 tool
  消息，**永不切开 tool_calls/tool 配对**；组数 ≤ keep 返回 None）+
  `maybe_compact_turn`（估算 → 切分 → 中段 <800 tokens 跳过 → chat_once_ex
  摘要（过闸/限速）→ 重组消息 → record_step 记 `compact` 步骤 + 日志；
  摘要失败跳过不打断）；
- 触发点：`run_conversation` 每轮请求前（预算复用 `agent.context_budget_chars`，
  默认 24000）；可多次触发（每轮重估，压缩后再长再压）；
- 测试：切分纯函数 1 例（标准序列/组数不足/resample 提示夹层不破坏配对）。
- 验证：后端 34/34、cargo 0 警告。真机观察项：长任务中过程区出现 `compact`
  步骤、后续轮次请求体积回落。
- 与 maybe_compress（P4 会话级）互补：那个压「跨轮历史」，这个压「单轮任务
  执行中的在途消息」——libr 两层都有，现在我们也两层都有。

### 16.12 实施后修正：compact 独立显示（用户确认功能后提出，2026-10-25）

compact 原先混在该轮工具折叠条里，用户确认功能有效后要求像 libr 一样
独立显示。改前端渲染：compact 步骤从轮内折叠条**剥离为独立横幅**
（`✦ 轮内压缩：N 条消息 → 摘要 X 字…`），位置在它发生的那一轮的
步骤条上方；该轮只有压缩没有工具调用时只渲染横幅。运行状态配对检测
改用剔除后的步骤集（compact 瞬时 done 不参与）。横幅随步骤落库持久，
重开对话仍在。后端零改动。

### 17.1 实施记录（2026-10-25，第一批）

- `tools.rs`：5 个新工具（22→27 可见）；scratch 存储为
  `<data_dir>/scratchpad/<conv_id>.json`（会话隔离、跨轮保留），
  write 带 id 更新/不带新增（满 10 条拒绝并提示清理——libr 同纪律）、
  content ≤2000 字符；run_command：`cmd /C chcp 65001>NUL & <命令>`
  （强制 UTF-8，中文 Windows GBK 乱码零依赖方案）、CREATE_NO_WINDOW
  防弹窗、cwd 经 resolve_within 锁工作空间、超时杀进程（5-300s 可调）、
  输出交 finalize 走 truncate/spillover。
- `agent.rs`：default_requires_approval += run_command（审批默认开，
  已确认②）；并行白名单 += think / scratch_list（测试同步，正反两表）。
- `router.rs`：5 个新工具进 ALWAYS_TOOLS（路由测试同步）。
- 命令登记 56/56。后端 34/34、cargo 0 警告。
- 真机验收：①让模型用 scratch 跑长任务 → 便签跨轮保留；②run_command
  弹审批 → 放行后返回输出（中文不乱码）；③超时命令被杀；④工作空间外
  cwd 拒绝。

### 16.13 实施后修正：「说完就停」（历史遗留，2026-10-25 反馈十二）

**现象**（DB 实锤）：操作类任务（「检查关卡模式的实现逻辑」「添加缺失的代码」）
首轮 0 步骤、只有一句宣布（「让我检查…」）就整轮结束。同一任务重试有时又正常
——间歇性，弱模型行为。

**根因**：路由指引「多步任务：先用一句话说明打算做什么」被弱模型执行成
**交付物**——说完一句话就收工；且无任何机制把它推回去。

**修复**（提示词 + 机械双保险）：

1. 指引加禁停条款：「宣布计划后必须在同一轮立即开始调用工具——只说明就结束
   是错误行为」「操作类请求必须实际调用工具获取事实，禁止凭印象回答或只给计划」；
2. **nudge 兜底**：`is_operational_task`（动作动词宽匹配，带测试）判定任务
   为操作类时，首轮纯文本（0 工具调用）→ 把宣布封口成独立气泡、注入一次
   「请立即调用工具开始执行」的 user 提示、同任务再跑一轮。整个任务最多
   补一脚（nudged 标志），纯聊天/非操作任务不受影响，quiet 子会话不适用。

误报代价分析：非操作任务误判（如「为什么要用向量库」不含动词，不会命中；
「为什么会这样」会命中）→ 模型重答一次照常返回，代价一次请求；
漏报代价 = 任务原地结束（现状）。划算。

### 16.14 实施后修正：nudge 未接住「继续」（2026-10-25 反馈十三）

**日志+DB 定位**：compact 正常触发（第 7/8/14/21/38 轮）；但「继续」这轮
nudge 未开火。两个缺口：

1. **判定缺口**：任务文本是「继续」——无动作动词，`is_operational_task`
   = false。续做类消息天然没有动词；
2. **轮次限制**：nudge 限死 round==1，而上一轮的「让我添加缺失的代码：」
   发生在第 N 轮（任务中途）——没接住，整轮结束。

**同时确认底层原因**：模型「说了要做却没做」很可能是 agnes 流式丢
tool_calls（存疑问题清单②：stream=true 下 FC 不稳，非流式可靠）——
nudge 重试若仍走流式，等于给了一次同样会失败的第二次机会。

**修复**：

1. nudge 去掉轮次限制（整个任务一次）；
2. 操作类判定追加**会话历史活动**：本会话任一此前轮次有步骤 → 操作任务
   （「继续」即命中），纯新会话聊天不受影响；
3. **nudge 补跑强制非流式**（`force_once_nonstream` → chat_once_with_tools
   一次），规避服务端流式 FC 不稳；用后恢复流式。

### 16.15 实施后修正：按 libr 框架重构非生产性完成恢复（用户指出先看 libr，2026-10-25）

用户指出：三轮「继续」两次一句话结束，跟盲盒一样——建议先看 libr 怎么做。
读透 `stream_recovery.rs`（816 行）后确认差距是**框架级**的：

**libr 的做法**（此前只扫了名字没读透）：
- `NonProductiveCompletionReason` 枚举所有「没有产出」的完成形态：
  RepeatedThinkingLoop / RepeatedTextLoop / **ThinkingOnlyCompletion** /
  MalformedToolCallArguments / ReasoningBudgetExceeded；
- 统一预算化重试：每类 2 次（会话级计数），动作 = **CancelAndRetry——丢弃
  坏响应、原样重发请求**（纯重掷，不加提示词）；预算耗尽 → FallThrough
  （带引导的工具错误收尾）或 Fail；
- 检测分布在前端（repeatedTailDetector 流式实时检测）+ 后端（响应处理）。

**对照我们的差距**：nudge 是每任务一次 + 关键词门控；纯思考完成直接返回
空白；空响应没有处理。这三类在 libr 都是预算化重试的对象。

**重构（保留两处适配增强）**：

1. `calls.is_empty()` 块重写为三类统一恢复：空响应 / 纯思考 / 宣布式文本
   （操作类任务说了不做），预算 2 次/轮内，逐次日志；
2. 宣布式重采：nudge 提示保留（比纯重掷对弱模型更有效——项目反复验证）
   **+ `tool_choice=required`**（API 级保证响应必含工具调用，模型无关的
   硬保证——libr 没用它但 libr 的模型不需要；这是对弱模型 API 的适配）；
   非流式通道（上一轮已加）；
3. 空/纯思考重采：纯重掷无提示（libr 同款）；预算耗尽落地**可见兜底文本**
   （纯思考则把思考内容作为答复返回——消灭空白回复）；
4. tool_choice 覆盖经 `tc` 变量统一进流式/非流式两分支，重试用后复位。

**未搬**：重复思考/文本循环检测（libr 前端流式检测器，我们思考内容不分页
暂无此问题形态）；ReasoningBudget（我们未设 reasoning 上限）。

### 16.16 增补：续做进度快照注入（用户提出，2026-10-25）

**问题**：任务中断（429 / 软件退出 / 轮数耗尽）后说「继续」，模型看到的
只有叙述文本——工具层的断点状态（读了哪、写到哪、便签记了什么）不会经
build_prior 回流，模型只能猜，猜不对就重跑一遍。

**思路**：进度数据其实都在库里（步骤随写随存 §16.15、便签 §17、计划带
状态 §8、读位置 §16.9），缺的是「继续」时的**拼装注入**。对齐 libr 的
pending queue 恢复思路，用现有持久化数据拼快照。

**实施**：

- `is_continuation`：继续/接着/continue **前缀**匹配（纯函数+测试）；
- `build_progress_digest`：从持久化数据拼快照——最近 5 条 done/error 步骤
  （工具+结果摘要）、最后说明、中断原因（错误产出）、工作便签（条目 +
  scratch_list 指引）、未读完的文件（read_pages 续读位置）；排除当前轮；
- 注入点：run_conversation 循环前，「继续」消息之后追加一条 user 消息，
  明确「从最后一步之后接着做，不要重做已完成的部分」。
- 与已有机制协同：计划状态每轮注入（§8）、read_file 裸调自动续读
  （§16.9）——快照负责「告诉模型断点在哪」，计划与自动续读负责「接着
  做时状态不丢」。
- ScratchNote/存储函数提升为 crate 可见。

### 16.17 增补：服务错误轮级自动续接（用户提出，2026-10-25）

**问题**：429 仍频发（免费 API 速率限额紧），而 provider 内部退避（5 次）
耗尽后错误直接**杀死整轮任务**——此前的恢复机制（compact/nudge/快照）都
只处理「模型行为问题」，请求层面彻底失败时用户只能手动发「继续」。

**用户方案**（照做）：服务端报错自动重试续接，不用手动发继续；次数可配；
独立显示。

**实施**：

- **分类**：`is_retryable_service_error` 纯函数（带测试）——429/5xx/网络
  超时可续接；400/401/403 参数鉴权类立即失败（重试无意义）；
- **轮级续接**：请求区加 `'request` 标签循环——provider 错误返回后，
  可续接类按 `max_error_retries`（默认 3，设置页可调，0=关闭）等待退避
  （5s 指数封顶 40s）后**重发同一请求**——上下文原封不动，任务从断点
  接着跑，不需要用户手动「继续」；
- **独立显示**：每次续接记 `retry` 步骤（error 相位），前端渲染为琥珀色
  独立横幅（`⟳ 服务错误，30 秒后自动续接（第 1/3 次）：…`），与压缩横幅
  同一管道、不同配色；
- 预算耗尽 → 原错误返回（任务失败，用户可见全部续接横幅）。

**协作关系**：provider 内部退避（秒级，5 次）→ 全局自适应间距（§16.6）→
轮级续接（本次，任务级）→ 非生产性重采（§16.15，模型行为）→ 续做快照
（§16.16，用户手动）——五层从瞬时抖动到彻底失败全覆盖。

---

## 十八、知识库 v1 设计（2026-10-25，用户选定方向）

> 知识库线的定位（对比 §17 盘点）：memory = 跨会话事实，scratchpad = 会话内
> 工作笔记，**knowledge = 文档沉淀**（用户/模型主动策展的大段内容）。三者互补。

### 18.1 选型：自算余弦（零依赖）

个人规模（几千条、向量 1-4k 维）暴力余弦毫秒级；不引 sqlite-vec /
外部运行时依赖（项目一贯偏好）。规模膨胀后的迁移路径：sqlite-vec 扩展，
存储层已按 BLOB 隔离，迁移只动读取方式。

### 18.2 存储：独立 knowledge.db

`<data_dir>/knowledge.db`（文档沉淀是**用户策展的源数据**，删除不可逆——
与 memory.db 派生物分开，遵循阶段 0.5 原则）。表：

    knowledge(id, title, source, content, embedding BLOB, created_at, updated_at, accessed_at)

embedding 存 f32 LE BLOB；NULL = 无向量（未配 embedding 槽时的降级形态）。
数据目录搬移与 memory.db 同待遇（搬文件 + reopen）。

### 18.3 三个工具（参数域异构，不合一——§四原则）

| 工具 | 参数 | 行为 |
|---|---|---|
| `kb_save` | title 必填、content 必填（≤4000 字，一条一个主题——分条入库由模型按此切）、source? | 生成向量（embedding 槽）后入库；槽未配/调用失败 → 空向量降级为纯关键词，返回注明 |
| `kb_search` | query 必填、limit?（默认 5 上限 20） | 混合评分：0.7×余弦 + 0.3×关键词命中率；无向量条目纯关键词；维度不匹配（换过模型）的条目退化为关键词；命中刷新 accessed_at |
| `kb_delete` | id | 删除并回喂被删标题 |

- 三个工具均进 ALWAYS_TOOLS（横切能力，§8.7 教训）；
- 不走审批（同 remember，agent 策展空间）；
- 描述写明分工：「文档要点/方案/FAQ 存这里；跨会话事实用 remember；
  会话内草稿用 scratch」——防三者混用。

### 18.4 验收

- cosine 纯函数测试；降级路径（无 embedding 槽 → 纯关键词可用）；
- 真机：存入几条 → 换新会话语义化检索（不精确匹配关键词也能命中）→
  删除；数据目录搬移后知识库跟随。

### 18.5 实施记录（2026-10-25）

- 新模块 `kb.rs`：独立 knowledge.db（OnceLock 模式）、cosine 纯函数、
  vec↔BLOB 往返、insert/all_with_vectors/delete/touch/reopen/count
  （2 例测试：余弦基线、BLOB 往返）；
- `tools.rs`：三工具落地（kb_save 降级链：槽未配/调用失败/空向量 →
  纯关键词不阻塞入库；kb_search 混合评分 0.7×余弦 + 0.3×关键词命中率、
  维度不匹配退化、命中刷新 accessed_at、单条内容 1200 字截断注明）；
- 数据目录搬移带 knowledge.db（move + reopen，commands_app.rs）；
- router ALWAYS_TOOLS 登记（测试同步）；工具面 27 → 30。
- 验证：后端 37/37、前端 8/8、tsc 0、cargo 0 警告。
- 真机验收：①设置 embedding 槽 → 存几条 → 换新会话语义化检索命中；
  ②无 embedding 槽 → 入库降级提示 + 纯关键词检索可用；③数据目录搬移
  后知识库跟随。

---

## 十九、插件配置存储回归插件目录（2026-10-25，方向修正）

> **方向修正**：2026-10-13「配置归配置」改造中，当时的 AI 把「插件是插件，
> 配置是配置」（职责边界：插件管声明，主程序管用户配置值的保管）误读成了
> 存储位置决策，把插件配置值迁入了主程序 config.json。用户确认原则：
> **插件配置归插件，主程序不管任何插件**。本次修正存储位置。

### 19.1 新存储

每插件一份：`<plugins_root>/<id>/config.json`（内容 = 原 PluginCfg：
command / port / args / config / autostart / enabled）。插件文件夹自包含：
拷文件夹 = 配置跟走；删插件 = 配置同删（原则行为）。

### 19.2 迁移（一次性，启动时）

config.json 遗留 plugin_cfg → 目标插件目录**无** config.json 时写入
（已有 per-plugin 文件的不覆盖——那是更新的真源）→ 清空主配置里的
plugin_cfg。迁移记日志。

### 19.3 读写路径

- 启动 / rescan：读各插件目录 config.json → apply_cfg → 更新前端镜像
  （state.config.plugin_cfg 保留为**内存镜像**，前端契约不变）；
- save_plugin_config：写 per-plugin 文件 + 应用运行态 + 更新镜像；
- config::save 剥离 plugin_cfg（与 workspaces 同款剥离层）——
  **config.json 从此不再含任何插件内容**，首次保存即自清理。

### 19.4 取舍（写明，防止再翻烧饼）

- 换/升级插件本体：需保留目录里的 config.json（唯一代价）；
- 拷插件到别的机器：配置跟走（收益）；
- 主配置 config.json：不再含任何插件内容（原则达成）。

### 19.5 验收

- 启动日志出现迁移记录；config.json 里 plugin_cfg 变空；
  改音色/代理 → 插件目录 config.json 更新；删插件目录 = 配置同删。

### 19.6 实施记录（2026-10-25）

- `plugin.rs`：`cfg_path` / `load_plugin_cfg` / `save_plugin_cfg_file`
  （per-plugin config.json，PluginCfg 引用 crate::config）；
- `lib.rs` setup：迁移块（config.json 遗留 plugin_cfg → 各插件目录，
  已有 per-plugin 文件不覆盖；插件本体不在的条目保留在 legacy 回退）+
  从插件目录加载 + apply_cfg + `AppState.config.plugin_cfg` 内存镜像
  （前端契约不变）；`PluginHost::new(found.clone())`（found 后续仍被
  autostart/per_plugin 引用）；
- `commands_app.rs`：rescan 改从插件目录重读配置并刷新镜像；
  save_plugin_config 直接写 per-plugin 文件 + 镜像更新（不再依赖
  「前端 draft → config::save」的间接路径）；
- `config.rs save`：剥离 `plugin_cfg`（与 workspaces 同款剥离层）——
  **config.json 从此不再含插件配置**，首次保存即自清理；
- SettingsView 插件卡底部文案更新为新存储位置。
- 中途一次 python 字符串拼接脚本把 agent.rs 切坏，git restore 后以
  保留间隙的方式重打（无内容丢失）。
- 验证：后端 39/39、cargo 0 警告。真机验收：启动日志 `cfg-migrate:
  N 条插件配置已迁入`；config.json 里 plugin_cfg 变空；改音色/代理 →
  插件目录 config.json 更新。

---

## 二十、视频工具 v1（video-tool，2026-10-25）

> 用户需求：让 agent 能「看」视频。设计确认（四项）：抽帧 + 视觉注入路线；
> ffmpeg 80MB 放插件目录；agnes vision 槽看图；本地路径 + URL 来源。

### 20.1 插件 video-tool（plugins/video-tool/，自包含）

- **引擎**：ffmpeg.exe / ffprobe.exe（setup.bat 下载约 80MB 的 essentials 构建）；
- **工具**：
  - `video_info(path)`：ffprobe 元信息（时长/分辨率/编码/音轨）；
  - `video_frames(path, count=6, start_sec?, end_sec?)`：区间均匀抽帧
    （每区间中点取帧防转场黑帧），960px 宽度上限 + q:v 3 压缩，
    返回 JSON { images: [{path, t}], meta }——声明 **vision_output: true**；
- out/ 自清理保留最近 200 帧；端口 17838。

### 20.2 核心新能力：视觉注入机制（本设计的关键新能力）

工具结果是纯文本、模型看不见图片——这是「agent 看视频」的架构关键。新增：

- `ToolDef` / `ToolSpec` 新字段 `vision_output: bool`（plugin.json 声明 →
  collect_tools 传递）；
- `parse_vision_images`（结果 JSON → images[].path，纯函数+测试）、
  `inject_vision_frames`（帧图白名单校验【必须落在产出插件目录内】→
  base64 data URL → 以 user 消息注入下一轮 → **返回 vision 槽端点**）；
- `run_conversation`：`vision_tools` 集合 + 注入后 `cur_base/cur_api/cur_model`
  切到 vision 槽（本轮剩余请求由 vision 模型继续——帧图在上下文里，
  非vision模型会拒收）；**400 降级**：注入图像被当前模型拒绝时剥掉图像
  消息重试一次（文本不丢）。

### 20.3 接线

- 路由：新增「视频分析」intent（keywords: 视频/看视频/这段视频/视频里）；
  video_* 为插件工具，路由不变量测试放行 video_ 前缀；
- 审批：`video_frames` 默认强制审批（读本地文件，与 read_file 同级）；
- 并行白名单：不含（读文件+潜在长耗时，保持串行）。

### 20.4 验证与验收

后端 39/39（新增 2 例：注入解析/注入消息识别）、cargo 0 警告。
真机：① 配 vision 槽 → 给视频路径让 agent 分析 → 过程区 video_frames
步骤 + 模型描述帧内容；② 非 vision 模型 → 400 自动剥离重试（文本继续）；
③ 音轨转写待语音插件 STT（v2）。

### 16.18 撤回：「宣布式」重采分支——把完整答复当宣布强续（用户反馈，2026-10-25）

**现象**：任务正常完成后模型给出文本答复，恢复机制把任何文本答复都当成
「只宣布没执行」，nudge + tool_choice=required 强制续跑——任务重做一遍。
比原来的病更重（重复操作可能重复改文件）。

**根因**：§16.13-16.15 引入的 `announce` 分支设计错误。对照 libr 原则：
libr 的 NonProductiveCompletionReason 清单里只有**纯思考完成**（无文本无调用）——
**纯文本答复永远是合法的最终答复**，libr 从不重采它。我的「宣布式重采」
是自作聪明——把「模型说了什么」当成了可判定「没执行」的信号，但文本
无法区分「宣布计划」和「给出结论」，强续必然误伤。

**撤回**：

- reason 只剩 `empty`（无文本无思考）和 `thinking-only`（有思考无文本）两个
  无文本形态——对齐 libr 纯重掷，不加提示词；
- 删 `announce` 分支、`force_required`（tool_choice=required 覆盖）、
  `is_operational_task` / `operational_task`（含测试）全部死代码。

**保留**：空响应/纯思考完成的重采与兜底（libr 同款）、§16.17 服务错误轮级
续接、§16.16 续做快照——这三个是分层恢复链的正确组成部分，不受影响。

**教训**：恢复机制的判定条件必须**无歧义**——「有没有文本」是客观的，
「文本算不算宣布」是主观的；主观判定配自动重试就是随机重做。

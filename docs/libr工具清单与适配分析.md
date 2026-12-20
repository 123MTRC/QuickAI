# libr 工具清单与适配分析（2026-10-25，待确认）

> 应「整理 libr 的工具列表，分析适配当前项目的部分，确认后才实施」而写。
> 盘点口径：libr v0.9.27 `src-tauri/src/mcp/builtin/` 下 16 个内建服务的全部
> MCPTool 定义逐一提取（约 119 个，含少量同名词/服务常量）；适配结论对照
> QuickAI 截至 `61c76df` 的工具面。
>
> **状态：仅记录，未实施。§17 的草案一并待确认。**

---

## 一、QuickAI 现有工具（对照基准，22 个可见）

| 来源 | 工具 |
|---|---|
| builtin | get_datetime / calculator / search_conversations / read_conversation / read_conversation_steps / generate_image / generate_video / create_plan / update_todo / read_skill / spawn_session / check_session / message_to_session / remember / list_memories / forget |
| file_io | read_file / read_clipboard / glob / search_content / write_file / edit_file |
| 系统内部（模型不可见） | upload_image |

---

## 二、libr 全量工具清单（按服务）与适配结论

图例：✅ 已覆盖 ｜ 🌟 建议搬运 ｜ 🕐 暂缓（有价值但等条件） ｜ ❌ 不搬

### 1. workspace（27 个）——文件与进程

| 工具 | 用途 | 结论 |
|---|---|---|
| readFile / writeFile / editFile | 文件读写改 | ✅ read_file（分页+别名+自动续读）/ write_file / edit_file |
| strReplace | 字符串替换 | ✅ edit_file 即此语义 |
| editObject / deleteLines / replaceLines / insertAfterLine | 对象/行级编辑 | ❌ 暂缓——edit_file 覆盖主场景；行锚已评估不做（§15.1） |
| globFiles / grepFiles / searchFiles / listDirectory | 文件定位/内容搜索/列目录 | ✅ glob / search_content（含列目录内部实现） |
| importFiles / export | 导入导出 | ✅ 已有导出 Markdown / 附件直进上下文 |
| **runShell / runPowerShell** | 一次性命令执行 | 🌟 **搬——run_command**（§17 草案：cwd 锁工作空间、超时、强制审批、chcp 65001、输出走 spillover） |
| **runInPersistentShell / runInPersistentPowerShell** | 持久终端（cd/env 跨调用保持） | 🕐 暂缓——状态管理复杂；v1 一次性执行先行，确有需要再加会话保持 |
| **spawnProcess / readProcessOutput / waitForProcess / stopProcess / listProcesses** | 进程对象化（后台长任务如 dev server） | 🕐 暂缓——run_command 先行；「后台进程句柄」是真需求但工程不小 |

### 2. agent（12 个）——子代理与团队

| 工具 | 结论 |
|---|---|
| spawnSession / messageToSession / checkSession | ✅ P2a/P2b 已覆盖 |
| **stopSession** | 🌟 建议搬（小工作量）——异步派发后取消失控子任务；现在只能等它自己跑完 |
| compactSessionContext | 🕐 暂缓——子会话上下文压缩（我们 P4 的压缩只做主会话） |
| createAgent / updateAgent / listAgents / deleteAgent | ❌ 多助手人格（QuickAI 无此模型） |
| createOrg / getOrg / prepareTeamworkWorkspace | ❌ 持久团队/org（P2b 后的远期方向） |

### 3. planning（9 个）——规划

| 工具 | 结论 |
|---|---|
| createGoal / updateGoal / addTodo / updateTodo | ✅ create_plan / update_todo（goal 并进了 plan） |
| getCurrentState | ✅ 等价物 = 每轮 system 注入（Plan::to_prompt_block） |
| clearGoal / clearSession / reflect | ❌ 暂缓——clear 场景被「整体重建」覆盖；reflect（反思工具）可作为 update_todo 的增强后续加 |

### 4. scratchpad（7 个）——会话便签 🌟

| 工具 | 结论 |
|---|---|
| addNote / updateNote / listNote / readNote / clearNote | 🌟 **搬**——1 个 action 工具（add/list/update/delete/clear）；会话隔离、≤10 条、单条 2000 字符；**长任务/压缩前存中间发现**（路径/ID/结论），这是现有工具面唯一没覆盖的记忆形态（memory 是跨会话事实，scratchpad 是会话内工作笔记） |
| think | 🌟 **搬**——无副作用显式思考工具；非思考型模型的推理外化出口，成本≈0 |

### 5. history（6 个）——历史对话

| 工具 | 结论 |
|---|---|
| listSessions / readSession / readMessage / searchHistory | ✅ search_conversations / read_conversation / read_conversation_steps |
| exportDataset | ✅ 导出 Markdown 已有（ATIF 轨迹格式可借鉴，暂缓） |

### 6. skills（0 个工具）——渐进披露

✅ 已照此实现（清单注入 + read_skill），无工具本体。

### 7. knowledge（6 个）——知识库

| 工具 | 结论 |
|---|---|
| recordKnowledge / searchKnowledge / exploreContext / pruneKnowledge | 🕐 **暂缓**——文档型知识库（大段内容入库 + 向量/关键词混合检索）；依赖 embedding（已打通）+ 向量存储（未选型）。scratchpad 可先覆盖「临时中间发现」，memory 覆盖「跨会话事实」，知识库补「文档沉淀」 |

### 8. media（6 个）——媒体

| 工具 | 结论 |
|---|---|
| seeContent | ✅ 等价物 = 用户附图进 vision |
| **captureScreen** | ✅ 已实施 = capture_screen（工具第二批 07e342a）：xcap 截屏 → 视觉注入链复用，审批默认开 |
| listenContent / assistPluginStatus / deployAssistPlugin | ❌ 音频/插件部署，不在范围 |

### 9. browser（17 个）——浏览器自动化

全套（createSession/navigate/click/input/evaluateJS/screenshot…）❌ **不搬**——sidecar + CDP 大工程与安全面；web-tool 插件已覆盖 search/fetch（fetchUrl ≈ web_fetch）。未来要「带交互的浏览」应做成插件。

### 10. desktop（2 个）——电脑控制

computerControl（点击/拖拽/按键/打字/截屏合一）❌ **不搬**——高风险大工程，无当前需求；真要做应是插件。

### 11. scheduled_task（7 个）——定时任务

scheduleCallback（一次性回调）/ create/list/get/update/toggle/deleteScheduledTask（循环任务）
🕐 **暂缓**——价值高（「一小时后提醒我」「每天整理」）但工程大（调度器 + 后台唤醒 + 新事件流），立项再做。

### 12. ui（4 个）——自家 UI 交互

| 工具 | 结论 |
|---|---|
| **presentInteractive** | 🕐 可选——模型出选项让用户点选（复用审批的 oneshot 模式 + 新前端 UI，中等工程）；好 UX 但非缺口 |
| reportResult | ❌ 等价物 = 最终文本 + 附件机制 |
| 其余 | ❌ libr 自家 UI 导航，不适配 |

### 13. app_control（5 个）——app__focus/highlight/install_preset/navigate/wait_ui

❌ 不搬——libr 自家界面控制；预设安装我们的模型不可触碰（安全面）。

### 14. playbook（3 个）——流程手册

❌ 不搬——QuickAI 技能体系（三期流程型）覆盖同一需求。

### 15. tool（5 个）——MCP 服务器管理

❌ 不搬——模型自己装/验服务，安全面不考虑；QuickAI 插件由用户管理。

### 16. setup_wizard（3 个）——首次运行引导

❌ 不搬——个人应用无需。

---

## 三、搬运建议汇总（待确认）

| 批次 | 内容 | 新增工具数 | 工作量 |
|---|---|---|---|
| **第一批（建议立即）** | `scratch`（action 合一）+ `think` + `run_command`（强制审批 + cwd 锁 + chcp + spillover） | +3（22→25） | 约一个工作时段 |
| **第二批（已实施 2026-10-28，64cba52/07e342a/28a0be6）** | `stop_session`（独立 cancel 标志 + Stopped 状态）、`present_interactive`（markdown 卡片阻塞交互，resolve_interactive 回话）、captureScreen（截屏→vision） | +3 | 设计与实施记录见《工具第二批设计.md》 |
| **第三批（大特性，立项再做）** | scheduled_task（调度器）、knowledge（向量知识库）、persistent shell / 进程对象 | — | 各数天 |
| **不搬** | app_control / ui 导航 / setup_wizard / attachments / playbook / browser / desktop / tool 管理 / history / planning（均已覆盖或不适配） | 0 | — |

## 四、确认结果与工具合并探讨（2026-10-25）

**已确认**：② run_command 审批默认开；③ shell 用 cmd /C；④ 按批推进。
① scratch 形态经探讨后修正如下。

### 4.1 libr 的 5 个拆分

addNote（content 必填/title 可选）· updateNote（id+字段）· listNote（page）·
readNote（id）· clearNote（ids 可选）——每个工具 schema 只含自己需要的字段。

### 4.2 合并 vs 分开

- **分开赢在「schema 即文档」**：模型不用学「action=add 时必传 content」的条件
  规则——弱模型对条件参数错误率明显更高（本项目反复验证）；description 只讲
  自己的适用时机，调用意图最明确。
- **合并赢在上下文成本**：每工具声明 100~300 token，5 个 = 5 份；libr 有前缀
  缓存 + 面向强模型所以敢拆。我们的免费 API 上下文紧、模型弱，同一笔账算出来是反的。
- **合并的真实适用场景很窄**：同一数据对象、参数同构的 CRUD。参数域异构时，
  条件规则全挤进 description，错误率上升，省的 token 被变长描述吃回去。

### 4.3 现有工具逐族合并分析（结论：全部保持）

| 族 | 判断 | 理由 |
|---|---|---|
| 会话检索三件套 | 保持 | 刻意语义分层（找→读全文→看过程），参数域异构，合一省几百 token 不值 |
| 文件定位族（glob/search_content/read_file） | 保持 | libr workspace 同款三分法，业界标准 |
| 写入族（write_file/edit_file） | 保持 | 整文件 vs 局部替换，条件 schema 是事故高发区 |
| 计划族（create_plan/update_todo） | 保持 | 低频大动作 vs 高频小动作分开，高频 schema 最简 |
| 记忆族（remember/list_memories/forget） | 保持 | 三个都极简，合并收益≈0 |
| 子代理族（spawn/check/message） | 保持 | 语义参数差异大，libr 同样分开 |

**沉淀原则**：同对象、同参数域的写操作可合一；读操作按需独立；参数域异构
不合并；总数增长靠 description 质量与意图路由消化，不靠硬压工具数。

### 4.4 修正后的第一批形态（5→3+2，22→27 个可见）

| 工具 | 参数 | 说明 |
|---|---|---|
| `scratch_write` | content 必填，title?，id? | add+update 合一：有 id 更新，无 id 新增（同参数域，正是该合并的形态） |
| `scratch_list` | 无 | 列出全部（≤10 条） |
| `scratch_clear` | id? | 省略清全部，给了删单条 |
| `think` | thought 必填 | 无副作用思考 |
| `run_command` | command 必填，cwd?，timeout_secs? | cmd /C、审批默认开、输出走 spillover |

收缩点：update 并入 write（同参数域）；readNote 砍掉（list 已返回全文）；
clear 兼职单删。

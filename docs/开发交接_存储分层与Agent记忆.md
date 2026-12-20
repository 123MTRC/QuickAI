# 开发交接：存储分层与 Agent 记忆

> **这份文档写给接手的 AI（可能在新设备上）。**
> 读完这一份 + 目录里提到的几份文档，就能接着往下做，不需要原始对话历史。
>
> 交接时的状态：阶段 0 / 0.5 / 1 / 2 已实现并实测通过；阶段 3 及以后**刻意没做**，
> 因为需要先在真实使用中观察阶段 1 的效果才能定设计。见文末「待办与观察项」。

---

## 一、当前存储布局（最终形态）

```
<app_data_dir>/                      固定，Tauri 决定（%APPDATA%\com.quickai.app）
  config.json                        设置（JSON，保持）
  quickai.log                        运行日志（排查问题的第一手资料）

<data_dir>/                          可配置（AppConfig.data_dir），默认 = app_data_dir
  conversations.db                   对话（SQLite）
  skills/<触发名>/SKILL.md            技能：按条目分文件
  skills/<触发名>/refs/…              技能包自带的参考文件
  prompts/<名称>.md                   提示词模板：按条目分文件
  （memory.db）                       记忆库——阶段 3 才需要，尚未创建
```

### 一条贯穿原则：源数据 与 派生物 要分开

| | 源数据（丢了不可逆） | 派生物（可重建） |
|---|---|---|
| 本项目 | `conversations.db`、`skills/`、`prompts/`、`config.json` | 全文索引（已弃用）、将来的 `memory.db`、会话摘要 |

派生物与源数据混在一起最忌讳：派生逻辑出错会弄脏源数据且不可逆。
分开之后最坏情况不过是派生物删掉重跑。

**约束**：派生物只做弱追溯（存 `source_conv_id` 便于查来源，不强引用）；
并且必须提供「清空并重建」的入口，否则"可重建"只是理论上的。

---

## 二、已完成清单（含落点）

### 存储分层

| 项 | 落点 |
|---|---|
| 对话进 SQLite，行级"未变不写" | `store.rs::save_all`（指纹缓存 `written()`） |
| 数据库文件名 `conversations.db`（原 `data.db`，含自动改名兼容） | `db.rs::db_path` / `open` |
| 技能 / 提示词按条目分文件，目录名跟随 trigger / 名称 | `library.rs` |
| 数据目录可配置 + 搬库无需重启 | `lib.rs::set_data_dir` + `db.rs::reopen` / `move_db_files` + `library.rs::move_libs` |
| 导出对话为 Markdown | `store.rs::to_markdown` + `lib.rs::export_conversations` |
| 退出前 WAL 落盘 | `db.rs::checkpoint`（在 `RunEvent::Exit` 调用） |

### 阶段 1：按需回忆（三条独立通道）

| 工具 | 作用 | 落点 |
|---|---|---|
| `search_conversations(query)` | 检索"说过什么"，返回 id + 片段 | `tools.rs` + `db.rs::search_conversations` |
| `read_conversation(id, offset)` | 取对话原文，分段 | `db.rs::conversation_text` |
| `read_conversation_steps(id, name?, turn_id?, source?, offset?)` | 取"做过什么"（工具调用记录） | `db.rs::conversation_steps` |

- 三者统一受**记忆开关**控制：`config.rs::AgentConfig.memory`（**默认 false**），
  关闭时 `lib.rs` 把它们从 specs 里剔除。
- 关闭时往 system 追加一句提示，避免模型误答"我无法回忆"。
- 当前会话**只在没清空过上下文时**才从检索里排除（清空 ≠ 删除，记录可检索回来）。

### 阶段 2：会话内压缩

- `Conversation` 增加 `summary` / `summarized_upto`，随 `ConvBody` 落库（不落库重启会丢）
- `build_prior`：早于 `summarized_upto` 的轮次跳过，改用一段摘要
- `maybe_compress`：一轮写完**之后**判断，未压缩部分 > 24 轮才压，保留最近 8 轮
- 用 `provider::chat_once`（**静默非流式**，不能复用 `stream_chat_with_tools`，那个会往界面推流）
- 已有摘要时把新内容**合并**；失败只记日志

---

## 三、关键决策与理由（实践中若要改，先看这里）

| 决策 | 理由 |
|---|---|
| 检索走 `LIKE`，不用 FTS5 | FTS5 的 `trigram` 与 `unicode61` **对中文都无效**（实测：MATCH '查询一下有关电影' 返回 0 条，LIKE 能命中）。正确做法需自建 CJK bigram 索引，但对本地规模不值当 |
| 工具调用记录**不进**全文检索 | 工具名高度重复（`generate_image` 全库一个样），混进去会淹没结果、挤占片段预算。改为独立按需通道 |
| 导出**要含**调用记录 | 导出是给人看的一次性档案，不存在"淹没检索"的问题；少了它 Agent 干过什么没痕迹 |
| 对话记录与记忆分开 | 一个是源数据（丢了不可逆），一个是派生物（可重建）。这是"源/派生分开"原则的直接应用 |
| 技能 / 提示词存文件而非数据库 | 技能天然是"目录 + SKILL.md + 参考文件"，与市面技能包同构；可手改、可 diff、可拷走 |
| 记忆开关默认关闭 | 跨会话读取属隐私敏感能力，必须用户显式开启 |
| 一期只给"读"，不给"写" | 没有让 Agent 自己写记忆的工具 |
| 清空上下文 ≠ 删除 | `clear_conversation` 只设 `context_cleared_at`，turns 一条没删；注释原文就写着"便于导出知识库" |

---

## 四、踩过的坑（**重点，别重蹈**）

### 1. 为了消编译警告删掉下游需要的东西

删 `SearchHit.id`（warning: field never read）→ 模型拿到命中却无法取全文，
于是回答"历史里没有留下全文"。**那是缺能力，不是缺记录**。

**教训**：看到 "field/function never used" 先问"这个该不该被下游看到"，
而不是"能不能删掉让警告消失"。后来 `StepRow.phase` 也报警告，这次是**把它输出到结果里**而不是删掉。

### 2. 只留 `done` 会丢入参

入参只写在 `start` 上（手动生图链路的 `done` 里 `args` 是 `null`）。
只保留 done/error → 参数全 null。正确做法是 **start/done 配对合并**
（`store::merge_steps`：入参取 start、结果取 done）。

### 3. "谁发起的" ≠ "哪条链路"

| 含义 | 字段 |
|---|---|
| 谁发起的（模型自主调用 / 手动生成） | **`turn.mode`**（chat → 模型自主；image/video → 手动） |
| 哪条链路产生的记录 | `step.source`（agent 工具级 / manual 生图链路） |

界面工具调用折叠栏用的是 `t.mode === 'chat'`。
我一开始用 `step.source`，把模型自主调用的生图误标成了"手动"。**两者必须同口径。**

### 4. `fts_ready` 用错探测方式

`c.execute("SELECT ... LIMIT 0")` —— rusqlite 的 `execute` 对"会返回列的语句"
直接报 `ExecuteReturnedResults`（哪怕 0 行），探测恒为 false，索引白建。要用 `prepare`。

### 5. 迁移时"先改名后写库"会丢数据

旧存档迁移曾先把 `conversations.json` 改名成 `.migrated` 再写库。
写库一旦失败，数据只剩 `.migrated`，下次启动库是空的。已改为**写库成功才改名**。

### 6. 插入函数时把 `#[tauri::command]` 属性挤走

把新函数插在属性和 `async fn send_message` 之间，属性挂到了新函数上，
报"含引用的 async command 必须返回 Result"。插入代码后要确认属性归属。

---

## 五、待办与观察项

### 观察项（**决定阶段 3 怎么设计，必须先做**）

在真实使用中确认两件事：

1. 模型调用检索的**时机**对不对（该查时查、不该查时别乱查）
2. 命中**准不准**（关键词选得对不对、片段长度合不合适）

这两个答案决定阶段 3（记忆库）的设计。**没有它们就上阶段 3 是闭眼做**：
常驻记忆一旦抽错，会每一轮都影响回答且极难定位（不像检索只在被调用时生效）。

### 阶段 3：记忆库（未做，等观察结果）

真正的长期记忆：跨对话的稳定结论。要点：
- 独立 `memory.db`（派生物，可重建）
- 存提炼的**事实**，不是对话摘要/备份（否则与检索重复，是最容易犯的失败模式）
- 需要：抽取、去重、重要度、可审查可删 UI、重建入口
- 常驻注入 system（**隐性**，用户看不见 → 必须配可审查界面）

### 阶段 4 / 5（远期）

- 阶段 4 语义召回（embedding + 向量）
- 阶段 5 把 `conversations.body` 拆成 `turns` 表（轮次级粒度与增量）

### 实践中需要调的参数

| 参数 | 当前值 | 位置 |
|---|---|---|
| 压缩阈值（未压缩轮数） | 24 | `lib.rs::maybe_compress::MAX_TURNS` |
| 保留最近轮数 | 8 | `maybe_compress::KEEP_RECENT` |
| 检索返回条数 | 默认 5，上限 20 | `tools.rs::search_conversations` |
| 单条片段上限 | 800 字 | `db.rs::SNIPPET_CHARS` |
| 分段读每段 | 6000 字 | `tools.rs::read_conversation::CHUNK` |
| 调用记录每页 | 默认 10，上限 30 | `tools.rs::read_conversation_steps` |
| 摘要长度 | 提示词里要求 600 字以内 | `maybe_compress` 的 prompt |

**建议补充**：压缩目前**只按轮数**触发。若对话是长文型（单轮几千字），
可能轮数没到但体积已撑爆。建议加一个字符阈值（如未压缩部分 > 16000 字），两条件满足其一即可。

### 已知小缺口

- `library::save_skills` 在技能的参考文件减少时，**不会清理已不存在的旧 refs 文件**
  （refs 目前只能由导入产生、UI 不可编辑，影响很小）
- 界面上**没有**"这段已被压缩"的标记（可选增强）
- 诊断日志保留中：`conversations: 载入 N 条`、`create_turn: 会话不存在`、`create_turn: 保存失败`

---

## 六、相关文档索引

| 文档 | 内容 |
|---|---|
| `数据存储分层与SQLite改造方案.md` | 为什么这么分层、迁移策略、实施阶段 |
| `上下文记忆调研与Agent记忆方案.md` | 主流产品做法调研、阶段规划、验收结果、踩坑记录 |
| `项目结构统一性审计清单.md` | 全项目"该统一而未统一"的清单（另一条线，未完） |
| `Skill技能模块规划.md` | 技能模块设计 |
| `DEVELOPMENT.md` | 项目开发总纲 |

---

## 七、接手后的操作建议

1. 先读本文件 + `上下文记忆调研与Agent记忆方案.md`
2. 用 `cargo check`（`assistant/src-tauri`）和 `npx tsc --noEmit`（`assistant`）确认基线；
   **已知存在 5 个既有 TS 错误**（`SidebarFloat` 未导出、未使用变量等），不是你引入的，别被吓到
3. 排查问题第一手资料：`%APPDATA%\com.quickai.app\quickai.log`
4. 改任何"未使用字段/函数"之前，先按第四节第 1 条自查
5. 阶段 3 之前，务必先完成第五节的观察项

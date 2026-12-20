# Skill（技能）模块规划

## 背景

现有 `commands.ts` 头部注释写着「这是后续 **Skill** 系统的统一入口——新增技能只需往 COMMANDS 追加项」，
但**目前 Skill 只停留在"三个切模式命令"这个雏形**：`COMMANDS` 是硬编码常量（`/chat` `/image` `/video`），
没有用户自定义、没有存储、没有管理界面。

本规划把 Skill 做成一套完整功能。

---

## 一、定位与边界

用户结论：**Skill 本质也是一段提示词，但跟系统提示词不同，因此数据上不合并；UI 上统一到侧边栏。**
设置面板本质是放「服务」的地方（API 服务 / 图床 / 插件），后续可能整体重做为侧边栏式界面。

| | 是什么 | 作用范围 | 谁触发 | 在哪管理 |
|---|---|---|---|---|
| **系统提示词** `system_prompts` | 人设 | 整个对话 | 用户配置 | 侧边栏「提示词」 |
| **Skill 技能** `skills` | 一次性指令（咒语） | 这一次输入 | 用户 `/xxx` 或点击 | 侧边栏「技能」 |
| **Tool 工具** | 能力函数 | 模型自主 | 模型 `tool_calls` | 设置页（内置/插件） |
| **服务 / 图床 / 插件** | 外部能力 | — | — | 设置面板 |

**Skill 不进设置面板。**

> 与 MCP 的关系：MCP **暂不接入**（插件已覆盖计划中的能力，且插件还能当模型服务用——MCP 不能）。
> 若将来接入，作为第三种 `ToolOrigin::Mcp(...)`，与内置/插件并列。

---

## 二、数据模型

**前端（`src/lib/api.ts`）**

```ts
export interface Skill {
  id: string
  /** 斜杠触发名，不含斜杠、小写，如 "translate" */
  trigger: string
  /** 展示名 */
  name: string
  /** 说明（/ 菜单里显示） */
  desc: string
  /** 技能正文：注入的提示词 */
  content: string
  /** 执行时切到哪个模式；不填 = 保持当前模式 */
  mode?: CmdMode
  created_at: number
  updated_at: number
}
```

**后端（`src-tauri/src/config.rs`）**

新增 `pub struct Skill`（字段对应），`AppConfig` 增加：

```rust
#[serde(default)]
pub skills: Vec<Skill>,
```

容器级已有 `#[serde(default)]`，旧 config.json 不受影响；`Default` 里补 `Vec::new()`。

配套：`api.ts` 增加 `newSkill()`（镜像 `newPromptTemplate()`）。

---

## 三、存储与保存

> **⚠️ 本节已被后续改造取代**（保留原文仅为留痕）：
> 技能**不再**进 `config.json`，改为**按条目分文件**存
> `<data_dir>/skills/<触发名>/SKILL.md`（参考文件放同目录 `refs/`），由
> `list_skills` / `save_skills` 读写。理由（技能天然是"目录 + SKILL.md + 参考文件"、
> 与市面技能包同构、可手改可拷走）与迁移说明见 `docs/数据存储分层与SQLite改造方案.md`。
>
> 原文：`AppConfig.skills` → **config.json**（与 API 服务 / 图床 / 插件配置 / 提示词库同级）。

保存方式**镜像现有 `savePrompts`**（`App.tsx:482`）：

```ts
const saveSkills = async (next: Skill[]) => {
  if (!config) return
  const updated: AppConfig = { ...config, skills: next }
  configRef.current = updated   // 同步 ref，避免后续几何保存覆盖掉
  setConfig(updated)
  try { await saveConfig(updated) } catch (e) { console.error(e) }
}
```

**不引入第二套保存逻辑，不写独立文件。**

---

## 四、侧边栏 UI

现状：侧边栏（`ConversationPanel`）是两档 tab——`App.tsx:47` 的 `sidebarTab: 'conv' | 'prompt'`（对话 / 提示词）。

**改造：加第三档「技能」**

```ts
const [sidebarTab, setSidebarTab] = useState<'conv' | 'prompt' | 'skill'>('conv')
```

技能 tab 的交互**完全复用提示词 tab**：
- 新增（新建一条并直接进入编辑态）
- 编辑（「编辑 / 保存」单按钮切换）
- 删除（带 `window.confirm`）
- 触发（对应提示词的「应用」）

### 「UI 统一」的落实：抽出「行内编辑列表项」通用组件

提示词 tab、对话标题编辑、设置页的服务/图床/插件卡片，**用的是同一套模式**（详见文末附录）。
建议把它抽成一个通用组件，提示词与技能共用；将来设置面板重做成侧边栏式时，服务/图床也能直接复用。

---

## 五、触发路径（两条）

**1. 输入框 `/xxx`**

`commands.ts` 的 `COMMANDS` 从硬编码常量改为函数：

```ts
export function allCommands(skills: Skill[]): ChatCommand[]
```

返回「内置命令 + 用户 Skill」合并列表，`/` 菜单（`getSlashToken` + 过滤）直接消费。
`@N` 引用机制**不动**。

**2. 侧边栏点击**

点击技能 → 把 `/trigger ` **填入输入框**并聚焦，让用户接着输入内容
（比直接发送更符合"咒语"用法——`/翻译` 后面要跟原文）。

---

## 六、内置命令与 Skill 的关系

**结论：`/chat` `/image` `/video` 保持内置命令，不进 `skills` 列表。**

理由：它们是**切模式**，不是提示词；混进列表会出现三个删不掉的特殊项，语义不干净。

`/` 菜单里两者一起展示：内置排前、技能排后，带来源标识。

---

## 七、分期

| 期 | 内容 | 风险 |
|---|---|---|
| **一期** | 数据模型 + 存储 + 侧边栏「技能」tab（增删改）+ `/` 菜单集成。**纯提示词型** | 无（纯文本注入） |
| **二期** | 参数占位符：`/翻译 英文` → 正文里 `{arg}` 替换 | 无 |
| **三期** | 流程型：多步、可调用工具（需后端编排） | 高，需工具白名单 |

---

## 七点五、导入入口收进「新建技能」卡（已确认方案）

### 结论（用户拍板）

- 点「＋」→ 出**空白卡**（编辑态），卡内**顶部**包含导入入口。
- **按所选内容自动解析**：zip → 解压定位 SKILL.md 根；文件夹 → 找 SKILL.md；单文件 → SKILL.md/.mdc/.md/.txt/.json。
- **导入直接创建技能**（立即写入并落盘），**不会停留在新建面板**等用户再点保存。
- **批量与否取决于导入本身**：当前导入不支持批量，就不做批量；将来支持了，入口自然跟随。
- **导入功能跟现在一致，只是换一个位置**（列表顶部的两个按钮 → 新建卡内顶部）。
- 卡片内的导入行形如：**`导入： [文件] [文件夹]`**（不再带「支持 xxx」的尾部提示）。
  仍为两个入口，原因是原生对话框一次调用不能同时选文件和文件夹（`directory` 互斥），
  只能按输入形态分开；后端解析侧则始终按路径类型自动识别（zip / 文件夹 / 单文件）。

### 一个必须处理的细节

导入是"直接创建"，而此时还有一张**新建中的空白卡**。所以导入时要**先把那张空白卡撤掉**再写入结果，否则会多出一条空技能。实现上用 `addingId` 记住"新建中"的条目。

### 关于「未修改不写入」的边界（修正了我此前的错误认知）

**「未修改不写入」只针对"已存在条目的编辑"**。新建是首次写入，没有可对比的原值，不存在"未修改"这个状态——新建之后要么保存、要么删除。**所以「＋」的创建行为保持现状，不做改动。** 保存之后才有编辑，有编辑才有是否修改的对比。

---

## 八、决策结果

1. **Skill 与系统提示词**：数据上**不合并**（人设 vs 咒语），UI 上统一到侧边栏。
2. **侧边栏点击技能**：**填入输入框**（`/trigger ` + 聚焦），不直接发送——技能后面通常还要跟内容。
3. **一期范围**：只做**纯提示词型**，参数占位符留到二期。
4. **取消按钮**：**不加**。「编辑 / 保存」共用一个按钮；未改动就点保存 = 不写入 + 退出编辑，**等效于取消**。这正是当初共用按钮的原因（少一个按钮）。

---

## 九、一期实施结果（已完成）

两端编译通过（`cargo check` / `tsc` 均无新增错误）。

| 改动 | 位置 |
|---|---|
| `Skill` 数据模型 + `newSkill()` | `api.ts` |
| ~~`AppConfig.skills: Skill[]`~~ | **已移除** —— 技能改存 `skills/` 下的独立文件；常量字段见 `library.rs`，命令为 `list_skills` / `save_skills` |
| `MediaMode` 支持序列化（`rename_all = "lowercase"`，与前端 `'chat'/'image'/'video'` 对齐） | `config.rs` |
| `saveSkills()`（镜像 `savePrompts`） | `App.tsx` |
| 侧边栏第三档 tab「技能」+ 悬浮钮右键菜单「切到技能」 | `ConversationPanel.tsx` / `FloatSidebarToggle.tsx` |
| 技能列表：新增 / 编辑·保存单按钮 / 删除 / 点击触发 | `ConversationPanel.tsx`，复用 `useInlineEdit` |
| `BUILTIN_COMMANDS` + `allCommands(skills)`；`parseInput(raw, skills)` | `commands.ts` |
| `/` 菜单与输入高亮消费合并后的命令列表；点击技能填入输入框 | `ChatView.tsx` |

**编辑语义**：技能编辑走通用 `useInlineEdit`，未改动点保存 → 不触发 `onSave` → **不产生任何写入**（等效取消）；改动过才 `saveSkills` → `config::save`（还有一层"整份未变不写"兜底）。

**内置命令**：`/chat` `/image` `/video` 保持内置（`BUILTIN_COMMANDS`），**不进 `skills` 列表**——它们是切模式不是提示词，避免列表里出现删不掉的特殊项；`/` 菜单里与用户技能一起展示，内置排前。

**待二期**：参数占位符（`{arg}`）。**待三期**：流程型（多步、可调用工具，需后端编排 + 工具白名单）。

---

## 十、技能导入（已新增，并已按真实技能包校正）

### 为什么必须走后端

项目只有 `tauri-plugin-dialog`（选路径），**没有 fs 插件**——前端拿到路径也读不了内容。
因此「选路径」在前端，「解析内容」在后端：`skill_io.rs` 的 `import_skill_files(paths)`。

### 支持的格式

| 来源 | 入口 | 解析方式 |
|---|---|---|
| **Claude Agent Skills** `SKILL.md` | 选文件，或选整个文件夹 | frontmatter 取 `name` / `description`，其余为正文 |
| **Cursor Rules** `.mdc` | 选文件 | 同上（额外键 `globs` / `alwaysApply` 忽略） |
| 纯文本 `.md` / `.txt` | 选文件 | 无 frontmatter 时，名称取文件名、全文作内容 |
| 本应用技能包 `.json` | 选文件 | 单条 `Skill` 或 `Skill[]`（备份/分享用） |

**只做最小 frontmatter 解析**（只认 `name` / `description` / `desc` 三个键，不解析嵌套 YAML）——
因此**不需要引入 YAML 依赖**，也不会因为对方写了复杂结构而失败。

**字段映射**：`trigger` ← name（清洗成小写、非法字符折叠为 `-`，保留中文）；`name` ← name 或文件名；
`desc` ← description/desc；`content` ← 正文。

### 冲突处理

后端只解析、不合并（它不知道现有技能）。冲突在前端按**触发名**去重：
- 同一批内重复 → 自动加 `-2` / `-3` 后缀；
- 与已有技能重复 → 同样自动加后缀，**不会覆盖已有技能**。

### 目录导入

文件夹 → 依次找 `SKILL.md` / `skill.md`，再退而找目录里第一个 `.md` / `.mdc` / `.txt`。
对话框一次只能选文件或文件夹，所以侧边栏给了**两个入口**：「导入文件」/「导入文件夹」。

### 参考技能包的真实结构（MiniMax `h3-prompt-writing`）

```text
MiniMax-AI.h3-prompt-writing.zip
└─ skills-MiniMax-AI.h3-prompt-writing-master-7c58f5b…/   ← GitHub 风格外层目录
   ├─ SKILL.md                    1.9KB   name / description + 正文
   ├─ agents/openai.yaml          240B    display_name / default_prompt（触发写法 $技能名）
   └─ references/
      ├─ base-en.txt             15.7KB
      └─ ref-en.txt              23.5KB
```

`SKILL.md` 正文写着「read `references/base-en.txt` …」——**技能依赖参考文件**。

据此校正了实现（用该包实测通过）：

- 支持 **zip**（新增 `zip` 依赖，纯 Rust、编译进 exe，**不影响便携性**；`cargo build` 已验证无外部运行时）；
- 自动**定位含 SKILL.md 的根目录**（跳过 GitHub 风格外层目录）；
- 参考文件收进 `Skill.refs`（保留包内相对路径），实测得到
  `references/base-en.txt` / `references/ref-en.txt`，正文 1547B。

### 内容注入（原一期遗漏，已补）

用户确认：**发送用拼接，不用系统提示词；记录保留 `/trigger`；step 里记具体过程**。

| 环节 | 做法 |
|---|---|
| **发送** | 技能正文 + 参考文件（`<reference path="…">` 包裹）+ 用户输入 → 合成**一条 user 消息** |
| **记录** | 第 1 层仍存 `/h3-prompt-writing …` 原文（一眼看出用了哪个技能），技能内容**不进记录** |
| **过程** | 记一条 step：`skill:<trigger>`，args 含 trigger/name/refs 路径，result 写"应用技能 X，附 N 个参考文件：…" |

这样既保留了"用了什么技能"的可追溯性，又不会把几十 KB 塞进对话存档。

### 已知限制

主流技能包里可能还带**脚本 / 资源文件**。本应用的 Skill 是**纯提示词**（一、二期不执行动作），
所以导入只取文本，脚本忽略——Claude 那种带 `scripts/` 的技能，导入后只会得到指令部分。
若将来做三期「流程型」，需要重新设计导入以支持附带资源。

---

## 附录：什么是「行内编辑列表项」

本项目里反复出现的一种列表交互模式，**已出现至少五次**：

| 位置 | 记录"哪一项在编辑"的状态 |
|---|---|
| 侧边栏 · 提示词模板 | `editingPid` |
| 侧边栏 · 对话标题+提示词 | `editingId` |
| 设置页 · API 服务 | `editing` |
| 设置页 · 图床 | `hostEditing` |
| 设置页 · 插件 | `pluginDraft` |

它的特征是：

1. **同一时刻只有一项处于编辑态**，用一个 `editingXxx: string | null` 记住是哪一项；
2. **编辑在列表项原地展开**（输入框长在这一行里），不是弹窗、不跳页；
3. **同一个按钮在两态间切换**——非编辑态显示「编辑」，编辑态显示「保存」，点一下切换（`toggleEditXxx`）；
4. 点「新增」时新建一条空记录并**立刻让它进入编辑态**；
5. 切到另一项编辑时，先保存当前项，避免改动丢失；
6. 面板关闭/收起时，若还有编辑态则**自动保存并退出编辑**（侧边栏已有这个 effect）。

**抽通用组件** = 把这六条行为参数化：
`列表数据` + `渲染展示态` + `渲染编辑态` + `保存回调` + `新增时的空记录工厂`。

好处：提示词与技能行为天然一致；将来设置面板重做为侧边栏式时，服务/图床/插件可直接复用同一套。

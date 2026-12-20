# 数据存储分层与 SQLite 改造方案

> 目标：把「用户内容库」从 `config.json` 里剥离出去，改用适合大数据量的存储，并允许数据目录搬离 C 盘。
>
> **实施进度**：全部完成。分工如下——
> **对话 → SQLite（`conversations.db`）**；**技能 / 提示词 → 按条目分文件**；设置留在 `config.json`。
> 文件名要说明装的是什么：这是**对话库**，所以叫 `conversations.db`，不用泛泛的 `data.db`。
> 三项均已从 `AppConfig` 剥离，数据目录可在设置里更改并自动搬走。
>
> **更正记录**：实施中一度把技能与提示词也塞进了数据库，与「按条目分文件」的原方案相反，已回退。
> SQLite 的动机是**知识库需要检索**，这只针对对话；技能 / 提示词没有检索需求，且天然是文件形态，不该进库。
> 方向确认：未来要沉淀为**知识库**（需要检索），**迟早上 SQLite**，因此现在直接按 SQLite 设计，不再先做一套按条目分文件的中间层。

---

## 一、背景：为什么不能再堆在 JSON 里

实测（`%APPDATA%\com.quickai.app\`）：

```
config.json         4.7 KB      ← 装着 28 个字段，其中包含 skills / system_prompts
conversations.json  0.2 KB
```

现在还小，但 `skills` 每条内联了 `refs[]`（参考文件全文），导入几个带 `references/` 的包就会被撑大。

**JSON 在大数据量下的固有缺陷**（现有的原子写 / `.corrupt` 备份**挡不住**）：

| 问题 | 说明 |
|---|---|
| 整份读写，无法增量 | 改一个字也要反序列化全文件 → 全量进内存 → 整体序列化 → 整份写回，成本 O(全部数据) |
| 内存峰值数倍于文件 | 10MB 文件在 `serde` 反序列化 + 序列化过程中峰值可达 20–40MB |
| 写放大 | 每次保存写全量，改 20 字节写 10MB |
| 列表页被迫读全文 | 技能列表只要 `trigger/name/desc`，却必须把 `content` + `refs[].content`（占体积 95%+）全读进来 |
| 损坏粒度 = 全库 | 一处坏，整个库不可用 |
| 无法并发/分片 | 单文件只能整体加锁 |
| 迁移成本线性增长 | 加字段要把几 MB 全部读出来重写 |

**结论**：JSON 适合「小、一次读完、改动频繁」的**设置**；不适合「条数多、体积大、要按条增删改」的**内容库**。

---

## 二、目标

1. 内容库（对话 / 技能 / 提示词）从 `config.json` 剥离，**各自独立存储**。
2. 存储形式换成可增量更新、可按需读取、损坏粒度可控的方案。
3. **数据目录可配置**，不必全挤在 C 盘。
4. 为「知识库 + 检索」预留通路（FTS5 全文索引）。

---

## 三、存储布局

```
<app_data_dir>/                  固定，由 Tauri 决定（%APPDATA%\com.quickai.app）
  config.json                    设置本体：保持 JSON（小、一次读完、改动频繁 → JSON 正合适）
  quickai.log

<data_dir>/                      可配置，默认 = app_data_dir
  conversations.db              SQLite：对话（将来沉淀为知识库，需要检索）
  skills/<触发名>/SKILL.md       技能：按条目分文件（+ 同目录 refs/ 放参考文件）
  prompts/<名称>.md              提示词模板：按条目分文件
```

### 文件命名：跟随用户看得懂的东西，id 只作稳定标识

文件既然给用户看，目录名/文件名就该**能认出来是哪个**，而不是一串时间戳。
但「身份」不能靠名字——名字会改。所以两者分开：

| | 可见的名字（可变） | 稳定的身份（不可变） |
|---|---|---|
| 技能 | 目录名 = 触发名（没填触发名时用名称；都空才退回 id） | frontmatter 的 `id` |
| 提示词 | 文件名 = 模板名（空则退回 id） | frontmatter 的 `id` |

规则与边界：

- **改名 = 一次目录/文件重命名**：改了触发名或模板名，保存时把整个目录（或文件）搬过去，
  `id` 不动，所以外部引用不断。定位靠 `scan_skill_dirs` / `scan_prompt_files`
  建立的「frontmatter `id` → 路径」映射，**不靠名字**。
- **重名兜底**：两个条目给了同一个触发名/模板名，后者目录名退回 `id`（保证不撞）。
- **非法字符**：`slug()` 保留字母数字（含中文），其余折叠成 `-` 并去掉首尾 `-`。
- **删除按 id 判定**：列表里没有的 id 才删对应目录/文件，不会因为改了名字而误删。
- **老文件兼容**：frontmatter 里没有 `id` 时退回目录名/文件主干名，手工放进去的技能包也能读。

### 为什么技能 / 提示词不进数据库

技能天然就是「一个目录 + 一份 `SKILL.md` + 若干参考文件」，与市面主流技能包
（Claude SKILL.md / Cursor .mdc / zip 包）**同构**：导入就是解压到位，导出就是打包，
用户也能直接用编辑器打开改。放进数据库要额外做一层「文件 ↔ 行」的转换，
还丢掉可手改、可 diff、可整体拷走的好处。

提示词模板同理：一条一个 `.md`，改哪条写哪条。

二者各自独立（不同目录、互不影响），且同样满足「按条增量写入 + 未变不写」——
`library.rs` 里每个文件写入前先比对内容，没动过的条目一个字节都不重写。

**SQLite 只装对话**：对话要沉淀为知识库，需要检索（FTS5）与聚合，那是数据库的领域。

### 一条贯穿原则：源数据 与 派生物 要分开

存储怎么分，判断标准不是"看起来像不像"，而是**这是源数据还是派生物**：

| | 源数据（source of truth） | 派生物（derived） |
|---|---|---|
| 谁产生 | 用户（写技能、聊对话、配服务） | 程序从源数据算出来的 |
| 丢了会怎样 | **不可逆** | **可重建** |
| 本项目 | `conversations.db`（对话）、`skills/`（技能）、`prompts/`（提示词）、`config.json`（设置） | 全文索引、将来的 `memory.db`（记忆）、`turns` 派生的摘要 |

派生物和源数据混在一个库里最忌讳：一旦派生逻辑出 bug 弄脏源数据，**不可逆**。
分开之后最坏情况不过是派生物整个删掉重跑——源数据一条不少。

**将来的记忆库按这条归为派生物**，因此独立成库：

```
<data_dir>/
  conversations.db    源：对话（+ 全文索引，索引本身也是可重建的派生）
  memory.db           派生：提炼的事实（阶段 3，未实施）
  skills/             源：技能
  prompts/            源：提示词模板
```

约束：**记忆只做弱追溯**（存 `source_conv_id` 便于查来源，不做强引用，源对话删了记忆仍在）；
并且必须提供「清空记忆并重新抽取」的入口，否则"可重建"只是理论上的。

### 为什么 `config.json` 不进数据库

它是**设置**而非内容：体积小、每次启动都要读、改动频繁、用户可能想手改。**JSON 对它是正确选择**，不动。

---

## 四、为什么现在就上 SQLite（而不是「一会话一文件」）

曾评估过「按条目分文件」（`conversations/<id>.json` + `index.json`）：能解决写放大与损坏粒度，且无需新依赖。
**但被否决**，原因就是知识库方向：

| 需求 | 按条目分文件 | SQLite |
|---|---|---|
| 单条增量更新 | ✅ | ✅ |
| 列表只读元数据 | ✅（靠 index） | ✅（`SELECT id,title,updated_at`） |
| 损坏粒度 | ✅ 单条 | ✅ 单库 + WAL 恢复 |
| **全文检索** | ❌ 要全扫所有文件 | ✅ **FTS5** |
| **按需加载正文（懒加载）** | ⚠️ 可行但需自己实现 | ✅ 按行查询天然支持 |
| **事务 / 一致性** | ❌ 无 | ✅ |
| **知识库沉淀（跨会话聚合、标签、向量）** | ❌ 无结构 | ✅ 可加表 / 加列 |
| 引入依赖 | 无 | `rusqlite`（bundled，自带 SQLite，无需系统库） |

知识库意味着**检索 + 聚合 + 增量索引**，这是数据库的领域。先做文件层再推翻，等于同一件事做两遍。

> `rusqlite` 的 `bundled` feature 从源码编译 SQLite 并**默认开启 FTS5**，不需要系统安装 SQLite，也不引入运行时依赖。

---

## 五、表结构草案（一期）— 只有对话

```sql
-- 对话：列表只查元数据，打开某会话才取 body
CREATE TABLE conversations (
  id            TEXT PRIMARY KEY,
  title         TEXT NOT NULL DEFAULT '',
  system_prompt TEXT NOT NULL DEFAULT '',
  body          TEXT NOT NULL,          -- turns 等其余结构，JSON
  created_at    INTEGER NOT NULL,
  updated_at    INTEGER NOT NULL
);
CREATE INDEX idx_conv_updated ON conversations(updated_at DESC);

-- 技能库 / 提示词库不在这里：它们是「按条目分文件」存的（见 library.rs）：
--   skills/<触发名>/SKILL.md（frontmatter 记 id/trigger/name/description/mode/时间）+ refs/
--   prompts/<名称>.md（frontmatter 记 id/name/时间）
-- 目录名/文件名可随 trigger / name 改，身份以 frontmatter 的 id 为准
-- frontmatter 里除 name / description（真实 SKILL.md 的标准键）外，
-- 其余是本应用私有键，其它工具会忽略，文件拿出去仍是合法的 SKILL.md。

-- 未来（二期）：知识库 + 全文检索
-- CREATE VIRTUAL TABLE knowledge USING fts5(title, content, ...);
```

**关于 `conversations.body` 仍是 JSON**：一期保持「单条对话」为最小写入单位——改 A 会话只重写 A 那一行，不再是全库。
单条对话本身若长到几百轮，二期再拆 `turns` 表（轮次级增量），schema 已预留。

---

## 六、数据目录可配置

- `AppConfig.data_dir: Option<String>`：`None` = 用 `app_data_dir()`（现状），`Some(path)` = 用户指定。
- `config.json` **永远留在 `app_data_dir`**，不受 `data_dir` 影响（它是设置，不是内容）。
- 设置面板提供：当前路径显示 + 「更改…」（文件夹选择）+ 「恢复默认」。
- **切换目录 = 搬数据**：把 `conversations.db`（及 `-wal`/`-shm`）与 `skills/`、`prompts/` 一起移动到新位置；目标已存在同名库时提示，不覆盖。
- **旧名兼容**：早期版本叫 `data.db`，`db::open` 见到就地改名为 `conversations.db`（连 `-wal`/`-shm`），用户数据不丢。
- 目录不可写 / 不存在时回退默认目录并在日志留痕，绝不因配置错误导致启动失败。

---

## 七、迁移策略（保证不丢数据）

| 来源 | 动作 |
|---|---|
| 旧 `conversations.json` | 启动时若存在 → 逐条写入 `conversations` 表 → 成功后改名为 `conversations.json.migrated`（**不删除**，留底） |
| 旧 `config.json` 的 `skills` | 落成 `skills/<id>/SKILL.md` + `refs/` → 之后 `AppConfig.skills` 移除，不再写回 |
| 旧 `config.json` 的 `system_prompts` | 落成 `prompts/<id>.md` → `AppConfig.system_prompts` 移除 |

原则：**只加不删、留底可回滚**；任何一步失败都不破坏原文件。

---

## 八、实施阶段

1. 加 `rusqlite`（bundled）依赖，验证可编译
2. 新建 `db.rs`：连接管理（按 `data_dir`）、schema 建表与版本、迁移入口
3. `AppConfig.data_dir` + 设置面板（路径显示 / 更改 / 恢复默认 / 移动数据）
4. 对话进 `conversations.db`：`store` 改为 DB 读写，`lib.rs` 十余处 `save_all(全量 snapshot)` 收敛为行级「只写改动的那条」
5. 技能按条目分文件：`skills/<id>/SKILL.md` + `refs/`，`AppConfig.skills` 移除
6. 提示词按条目分文件：`prompts/<id>.md`，`AppConfig.system_prompts` 移除
7. 一次性迁移（旧 `conversations.json` + 旧 config 里的两个库）+ 启动验证 + 日志核对

---

## 九、风险与对策

| 风险 | 对策 |
|---|---|
| `rusqlite` bundled 首次编译慢、需联网拉 crate | 先单独验证编译通过再推进 |
| 对话改动面大（`lib.rs` 十余处调用） | 先抽出 `with_conv(id, f)` 之类的统一入口，再逐处替换，保持内存模型不变以降低风险 |
| WAL 文件与主库分离 | 移动目录时 `-wal` / `-shm` 一起处理；关闭时正常 checkpoint |
| 迁移中途失败 | 全程「先写新、后改名留底」，失败时旧文件完好 |
| 用户把数据目录指到网络盘 / U 盘 | 打开失败时回退默认目录 + 日志 + 前端提示，不阻塞启动 |
